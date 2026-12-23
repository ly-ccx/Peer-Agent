use super::*;
use crate::{NativeProjectHost, SessionSupervisor};
use tempfile::TempDir;

struct Fixture {
    host: NativeProjectHost,
    home: TempDir,
    workspace: TempDir,
    service: MatterService,
    scope: String,
    lease_epoch: String,
    parent: String,
    matter: String,
    run: String,
}

impl Fixture {
    fn new() -> Self {
        let home = tempfile::tempdir().unwrap();
        let workspace = tempfile::tempdir().unwrap();
        let host = NativeProjectHost::new(home.path(), "supersession", Some(1)).unwrap();
        let (entry, profile) = host.bind_workspace(workspace.path(), None).unwrap();
        let scope = entry.workspace_id;
        host.ensure_lease(&scope).unwrap();
        let lease_epoch = host.lease_epoch(&scope).expect("fixture host lease epoch");
        let parent = profile.agent_conversation_id.unwrap();
        let service = MatterService::new(home.path());
        let opened = service
            .dispatch_supervised(
                host.supervisor(),
                &LiveDispatch {
                    scope: &scope,
                    workspace: workspace.path(),
                    conversation_id: &parent,
                    anchors: &["input".to_owned()],
                    holds_lease: true,
                },
                &json!({"operationId":"dispatch", "title":"Check the specification",
                "goal":"Verify the assigned work", "doneMeans":"Verification complete",
                "deliveryContract":"research_report","specBody":"The specification is available here.", "isolation":"none"}),
            )
            .unwrap();
        Self {
            host,
            home,
            workspace,
            service,
            scope,
            lease_epoch,
            parent,
            matter: opened["matterId"].as_str().unwrap().to_owned(),
            run: opened["runId"].as_str().unwrap().to_owned(),
        }
    }

    /// Fail-closed heartbeat for long multi-`git` synchronous tests that do not run
    /// the daemon's 5s background heartbeat loop. Only renews an active writer lease
    /// still owned by this host's original lease generation; never acquires an unheld
    /// lease, steals another writer's row, or unpauses a paused workspace.
    fn try_refresh_lease(&self) -> std::result::Result<(), crate::ProjectError> {
        if !self
            .host
            .holds_lease_generation(&self.scope, &self.lease_epoch)
        {
            return Err(crate::ProjectError::code("LEASE_REQUIRED"));
        }
        let k = peer_store::matter::v10::MatterKernelV10::open_live(self.home.path())
            .map_err(|_| crate::ProjectError::code("MATTER_STORE_UNAVAILABLE"))?;
        let state = k
            .workspace_writer_state(&self.scope)
            .map_err(|_| crate::ProjectError::code("MATTER_STORE_UNAVAILABLE"))?
            .ok_or_else(|| crate::ProjectError::code("LEASE_REQUIRED"))?;
        if state.mode != peer_store::matter::v10::WorkspaceMode::Active
            || state.owner != self.host.host_id()
        {
            return Err(crate::ProjectError::code("LEASE_REQUIRED"));
        }
        drop(k);
        self.host
            .heartbeat_logical_input(&self.scope, &self.lease_epoch)
    }

    fn refresh_lease(&self) {
        self.try_refresh_lease().unwrap();
    }

    fn supervisor(&self) -> &SessionSupervisor {
        self.host.supervisor()
    }

    fn plan(&self, run: &str) -> Value {
        self.supervisor()
            .find_plan_by_session(&self.scope, run)
            .unwrap()
    }

    fn pump(&self) {
        self.service
            .pump(self.supervisor(), &self.scope, &self.parent)
            .unwrap();
    }

    fn question(&self, operation: &str) -> Value {
        self.service
            .matter_post(
                &self.scope,
                &json!({
                    "matterId":self.matter, "operationId":operation,
                    "kind":"question", "body":"Which expected behavior should this Run cover?",
                }),
                "worker",
            )
            .unwrap()
    }

    fn kernel(
        &self,
    ) -> (
        peer_store::matter::v10::MatterKernelV10,
        peer_store::matter::v10::Fence<'_>,
        String,
    ) {
        let mut k = peer_store::matter::v10::MatterKernelV10::open_live(self.home.path()).unwrap();
        let bot = self
            .host
            .profiles()
            .read(&self.scope)
            .unwrap()
            .registration_id
            .unwrap();
        let logical = k.logical_for_bot(&self.scope, &bot).unwrap().unwrap();
        let f = crate::vnext::actions::acquire_fence(
            &self.host,
            &mut k,
            crate::vnext::projection::Main {
                workspace: &self.scope,
                bot: &bot,
                logical: &logical,
            },
            None,
        )
        .unwrap();
        (
            k,
            peer_store::matter::v10::Fence {
                workspace: &self.scope,
                owner: self.host.host_id(),
                generation: f.generation,
                now: f.now,
            },
            bot,
        )
    }
    fn consume(&self, run: &str, seq: i64, text: &str) {
        let (mut k, fence, bot) = self.kernel();
        let key = json!([run, 0, seq]).to_string();
        let op = peer_store::matter::v10::Operation { fence, key: &key };
        let receipt = k.consume_worker_answer(op, &bot, &key).unwrap();
        assert_eq!(k.consume_worker_answer(op, &bot, &key).unwrap(), receipt);
        let plan = self.plan(run);
        assert_eq!(plan["delegationOrigin"]["phase"], "queued");
        assert_eq!(plan["delegationOrigin"]["followUpPrompt"], text);
        assert_eq!(
            plan["delegationOrigin"]["executionGeneration"],
            serde_json::from_str::<Value>(&receipt).unwrap()["executionGeneration"]
        );
    }
    fn waiting(&self, run: &str) {
        let lease = self
            .service
            .store
            .acquire_worker_run_lease(&self.scope, &self.matter, run, 0, now_ms())
            .unwrap();
        let plan = self.plan(run);
        self.service
            .store
            .write(&self.scope, |tx| {
                let mut checkpoint = tx
                    .worker_checkpoint(plan["planId"].as_str().unwrap())?
                    .unwrap();
                let call = tx.open_worker_question(&self.matter, run, 0)?.unwrap();
                checkpoint.resume["matterWaitEventId"] = json!(call);
                checkpoint.progress["phase"] = json!("waiting_agent");
                checkpoint.progress["runner"] =
                    json!({"status":"blocked","blockedReason":"waiting_parent_agent"});
                tx.park_worker_question(run, lease.fencing_token, &checkpoint, &call, &json!({}))
            })
            .unwrap();
        assert_eq!(self.detail()["runs"][0]["hostStatus"], "waiting_agent");
        assert_eq!(self.document()["waiting"]["source"]["ref"], run);
    }
    fn fail(&self, run: &str) {
        assert!(
            self.supervisor()
                .fail_session(&self.scope, run, "fixture_failed", "Source stopped", true)
                .unwrap()
        );
        self.pump();
        assert_eq!(self.detail()["runs"][0]["hostStatus"], "failed");
    }

    fn handoff(&self) -> Value {
        self.service.handoff_supervised(
            self.supervisor(),
            &LiveDispatch {
                scope: &self.scope, workspace: self.workspace.path(), conversation_id: &self.parent,
                anchors: &["input".to_owned()], holds_lease: true,
            },
            &json!({"matterId":self.matter, "operationId":"handoff", "brief":"Continue the work."}),
        ).unwrap()
    }

    fn document(&self) -> Value {
        self.service
            .store
            .read(&self.scope, |read| read.unwrap().get(&self.matter))
            .unwrap()
    }

    fn detail(&self) -> Value {
        self.service
            .get(&self.scope, &self.matter, &DetailPage::default())
            .unwrap()
    }

    fn open(&self) -> Vec<Value> {
        self.service
            .store
            .read(&self.scope, |read| {
                read.unwrap().open_collaboration_events(&self.matter)
            })
            .unwrap()
    }

    fn assert_lifecycle(&self, state: &str, waiting_on: Value) {
        let read = self
            .service
            .matter_read(&self.scope, &json!({"matterId":self.matter}))
            .unwrap();
        for matter in [read, self.detail()["matter"].clone()] {
            assert_eq!(matter["lifecycleState"], state, "{matter}");
            assert_eq!(matter["waitingOn"], waiting_on, "{matter}");
        }
    }

    fn transcript(&self, run: &str) -> Vec<u8> {
        std::fs::read(
            self.home
                .path()
                .join("conversations")
                .join(format!("{run}.jsonl")),
        )
        .unwrap()
    }
}

#[test]
fn bound_log_ignores_unavailable_shared_chain_and_uses_parked_mailbox() {
    let f = Fixture::new();
    f.question("journal-bound");
    f.waiting(&f.run);
    let runtime = f.home.path().join("project-runtime").join(&f.scope);
    let marker = runtime.join(peer_store::CoordinationStore::ERASURE_INTENT);
    std::fs::write(&marker, b"independent journal unavailable").unwrap();
    for session in [false, true] {
        let page = crate::coordination_log(
            f.home.path(),
            &peer_protocol::CoordinationLogQuery {
                workspace_id: f.scope.clone(),
                session_id: session.then(|| f.run.clone()),
                matter_id: (!session).then(|| f.matter.clone()),
                limit: Some(1),
                before_cursor: None,
                follow_up_epoch: None,
            },
        )
        .unwrap();
        assert_eq!(page.high_watermark, "1");
        assert_eq!(
            page.items[0].kind,
            peer_protocol::CoordinationExchangeKind::Question
        );
        assert_eq!(page.items[0].matter_id.as_ref(), Some(&f.matter));
    }
    assert_eq!(
        std::fs::read(&marker).unwrap(),
        b"independent journal unavailable"
    );
}

#[test]
fn handoff_clears_worker_wait_without_a_reply() {
    let fixture = Fixture::new();
    let question = fixture.question("source-question");
    fixture.waiting(&fixture.run);
    fixture.assert_lifecycle("waiting_input", json!("parent_bot"));
    assert_eq!(fixture.open()[0]["eventId"], question["eventId"]);

    let next = fixture.handoff();
    assert_ne!(next["runId"], fixture.run);
    assert_eq!(next["lifecycleState"], "working");
    assert!(next["waitingOn"].is_null());
    assert!(fixture.open().is_empty());
    assert!(fixture.document()["waiting"].is_null());
    fixture.assert_lifecycle("working", Value::Null);
}

#[test]
fn fresh_dispatch_clears_the_failed_run_question() {
    let fixture = Fixture::new();
    let question = fixture.question("source-question");
    fixture.fail(&fixture.run);
    assert_eq!(fixture.open()[0]["eventId"], question["eventId"]);
    fixture.assert_lifecycle("waiting_input", json!("parent_bot"));

    let result = fresh_dispatch(&fixture);
    let run = &result["run"]["sessionId"];
    assert_ne!(run, &json!(fixture.run));
    assert_eq!(fixture.detail()["runs"][0]["sessionId"], *run);
    assert!(fixture.open().is_empty());
    fixture.assert_lifecycle("working", Value::Null);
    let events = fixture
        .service
        .collaboration_events(&fixture.scope, &fixture.matter, 0, 100)
        .unwrap();
    assert!(events["events"].as_array().unwrap().iter().any(|event| {
        event["kind"] == "run_started"
            && event["runId"] == *run
            && event["seq"].as_i64() > question["seq"].as_i64()
    }));
}

#[test]
fn stale_reply_and_revision_are_audit_only() {
    let fixture = Fixture::new();
    let question = fixture.question("source-question");
    fixture.fail(&fixture.run);
    let next = fixture.handoff();
    let run = next["runId"].as_str().unwrap();
    fixture
        .service
        .store
        .acquire_worker_run_lease(&fixture.scope, &fixture.matter, run, 0, now_ms())
        .unwrap();
    let mut plan = fixture.plan(run);
    plan["status"] = json!("executing");
    plan["delegationOrigin"]["phase"] = json!("running");
    plan["runner"]["status"] = json!("running");
    fixture.supervisor().save_plan_json(&plan).unwrap();
    fixture.pump();
    let before = fixture.transcript(run);
    let plan_before = fixture.plan(run);
    assert_eq!(fixture.detail()["runs"][0]["hostStatus"], "running");

    for (kind, target) in [
        ("reply", question["seq"].to_string()),
        (
            "revision_request",
            question["eventId"].as_str().unwrap().to_owned(),
        ),
    ] {
        let args = json!({"matterId":fixture.matter,"operationId":kind,"kind":kind,
            "replyTo":target,"body":"This instruction addresses the previous Run only."});
        let post = || {
            fixture
                .service
                .post_supervised(fixture.supervisor(), &fixture.scope, true, &args)
                .unwrap()
        };
        let receipt = post();
        assert_eq!(receipt["staleRunReply"], true);
        assert_eq!(receipt["resumed"], false);
        let replay = post();
        assert_eq!(replay["eventId"], receipt["eventId"]);
        assert_eq!(replay["deduped"], true);
        let event = fixture
            .service
            .find_event(
                &fixture.scope,
                &fixture.matter,
                receipt["eventId"].as_str().unwrap(),
            )
            .unwrap()
            .unwrap();
        assert_eq!(event.run_id.as_deref(), Some(fixture.run.as_str()));
        assert_eq!(json!(event.reply_to_event_id), question["eventId"]);
        let payload: Value = serde_json::from_str(&event.payload_json).unwrap();
        assert_eq!(payload["resume"], false);
        assert_eq!(payload["staleRunReply"], true);
    }
    assert_eq!(fixture.transcript(run), before);
    assert_eq!(fixture.plan(run), plan_before);
    fixture.assert_lifecycle("working", Value::Null);
}

#[test]
fn reply_to_waiting_replacement_still_queues_input_in_the_same_run() {
    let fixture = Fixture::new();
    let next = fixture.handoff();
    let run = next["runId"].as_str().unwrap();
    let question = fixture.question("replacement-question");
    fixture.waiting(run);
    fixture.assert_lifecycle("waiting_input", json!("parent_bot"));

    let reply = fixture
        .service
        .post_supervised(
            fixture.supervisor(),
            &fixture.scope,
            true,
            &json!({
                "matterId":fixture.matter, "operationId":"current-reply", "kind":"reply",
                "replyTo":question["eventId"], "body":"Cover the empty input."
            }),
        )
        .unwrap();
    assert!(reply["staleRunReply"].is_null());
    assert!(fixture.open().is_empty());
    fixture.consume(run, 2, "Cover the empty input.");
    let question = fixture.question("implicit-question");
    fixture.waiting(run);
    let reply = fixture
        .service
        .post_supervised(
            fixture.supervisor(),
            &fixture.scope,
            true,
            &json!({
                "matterId":fixture.matter, "operationId":"implicit-reply", "kind":"reply",
                "body":"Keep the existing defaults."
            }),
        )
        .unwrap();
    let stored = fixture
        .service
        .find_event(
            &fixture.scope,
            &fixture.matter,
            reply["eventId"].as_str().unwrap(),
        )
        .unwrap()
        .unwrap();
    assert_eq!(json!(stored.reply_to_event_id), question["eventId"]);
    fixture.consume(run, 4, "Keep the existing defaults.");
    assert!(fixture.open().is_empty());
}

#[test]
fn failed_run_question_and_matter_owner_wait_have_independent_lifetimes() {
    let fixture = Fixture::new();
    let question = fixture.question("failed-question");
    fixture.fail(&fixture.run);
    fixture.assert_lifecycle("waiting_input", json!("parent_bot"));
    assert_eq!(fixture.open()[0]["eventId"], question["eventId"]);

    let owner = fixture
        .service
        .matter_post(
            &fixture.scope,
            &json!({
                "matterId":fixture.matter, "operationId":"owner-decision", "kind":"needs_you",
                "body":"Approve the changed scope?"
            }),
            "parent_bot",
        )
        .unwrap();
    fixture
        .service
        .with_doc(&fixture.scope, &fixture.matter, |_, doc| {
            doc["needsYouDecision"] =
                json!({"requestId":"owner-gate","question":"Approve the changed scope?"});
            set_state(
                doc,
                Status::Waiting,
                Some(&Waiting {
                    reason: "Approve the changed scope?".to_owned(),
                    source: WakeSource {
                        kind: WakeKind::UserDecision,
                        r#ref: "owner-gate".to_owned(),
                    },
                }),
            )
        })
        .unwrap();
    fixture.handoff();
    fixture.pump();
    assert_eq!(
        fixture.document()["waiting"]["source"]["kind"],
        "user_decision"
    );
    assert_eq!(fixture.open().len(), 1);
    assert_eq!(fixture.open()[0]["eventId"], owner["eventId"]);
    fixture.assert_lifecycle("waiting_input", json!("owner"));
}

#[test]
fn historical_sqlite_handoff_clears_stale_worker_wait_on_read() {
    let fixture = Fixture::new();
    let db = rusqlite::Connection::open(
        fixture
            .home
            .path()
            .join(peer_store::matter::MATTER_DATABASE),
    )
    .unwrap();
    for (seq, event, kind, run, blocking) in [
        (
            2,
            "historical-question",
            "question",
            fixture.run.as_str(),
            true,
        ),
        (
            3,
            "historical-revision",
            "revision_request",
            fixture.run.as_str(),
            true,
        ),
        (
            4,
            "same-run-epoch",
            "run_started",
            fixture.run.as_str(),
            false,
        ),
    ] {
        db.execute(
            "INSERT INTO matter_events (matter_id,seq,event_id,kind,run_id,blocking,author_role,author_id,body,created_at)
             VALUES (?1,?2,?3,?4,?5,?6,'host','host','Historical event','2026-12-11T06:12:00.000Z')",
            rusqlite::params![fixture.matter, seq, event, kind, run, blocking],
        ).unwrap();
    }
    fixture.assert_lifecycle("waiting_input", json!("parent_bot"));
    assert_eq!(fixture.open().len(), 2);

    fixture
        .service
        .with_doc(&fixture.scope, &fixture.matter, |tx, doc| {
            set_state(
                doc,
                Status::Waiting,
                Some(&Waiting {
                    reason: "Legacy worker wait".to_owned(),
                    source: WakeSource {
                        kind: WakeKind::WorkerCoordination,
                        r#ref: fixture.run.clone(),
                    },
                }),
            )?;
            doc["activeRunId"] = json!("replacement");
            let mut run = run_document("write", "running", "running", "replacement", "replacement");
            run["startedAt"] = json!("2026-12-11T06:13:00.000Z");
            tx.link_run(&fixture.matter, "replacement", 0, &run)?;
            Ok(())
        })
        .unwrap();
    assert!(
        fixture.open().is_empty(),
        "legacy Run facts also prove supersession"
    );
    db.execute(
        "INSERT INTO matter_events (matter_id,seq,event_id,kind,run_id,author_role,author_id,body,created_at)
         VALUES (?1,5,'historical-handoff','handoff_run','replacement','host','host','Historical handoff','2026-12-11T06:13:00.000Z')",
        [&fixture.matter],
    ).unwrap();

    assert!(fixture.open().is_empty());
    fixture.assert_lifecycle("working", Value::Null);
    assert_eq!(fixture.document()["status"], "waiting");
    assert_eq!(
        fixture
            .service
            .store
            .list_matter_events(&fixture.scope, &fixture.matter, 0, 20)
            .unwrap()
            .len(),
        5
    );
}

fn seed_resumable_worker_checkpoint(fixture: &Fixture, run: &str) {
    use peer_protocol::{ConversationStopObservation, NativeProcessRecorder};
    use peer_store::NewConversationExecution;

    let at = "2026-12-11T00:00:00.000Z";
    let store = fixture.host.conversations();
    let mut plan = fixture.plan(run);
    let worker_id = run.to_owned();
    let history = store.read_committed(&worker_id, None, 1024 * 1024).unwrap();
    let owner = NativeProcessRecorder {
        boot_id: "test-boot".into(),
        pid: std::process::id(),
        pid_start: "test-start".into(),
        host_id: "test-host".into(),
        acquired_at: at.into(),
    };
    let (mut token, _) = store
        .claim_worker_tool_execution(
            &history,
            &NewConversationExecution {
                stream_id: "worker-stream",
                engine: "peer-native",
                owner: &owner,
                attribution: &json!({
                    "id":"worker-stream", "streamId":"worker-stream", "at":at,
                    "modelProviderId":"test::test", "model":"test", "role":"work_session","workspaceId":fixture.scope,
                    "runId":plan["planId"], "attemptId":"attempt-0",
                    "runtimeKind":"peer", "runtimeInstanceId":"peer-builtin", "source":"peer_provider",
                }),
                selected_model: None,
                at,
            },
            &fixture.scope, plan["delegationOrigin"]["parentConversationId"].as_str().unwrap(),
        )
        .unwrap();
    store.stop_conversation_admission(&mut token, at).unwrap();
    store
        .finish_conversation_execution(
            &mut token,
            &ConversationStopObservation {
                owner,
                observed_at: at.into(),
                runner_idle: true,
                admission_closed: true,
                handles_ended: true,
            },
            at,
        )
        .unwrap();
    let usage = store.commit_conversation_usage(&token).unwrap();
    store
        .acknowledge_conversation_usage(&mut token, usage, at)
        .unwrap();

    plan["delegationOrigin"]["workerConversationId"] = json!(worker_id);
    plan["delegationOrigin"]["matterWaitEventId"] = Value::Null;
    fixture.supervisor().save_plan_json(&plan).unwrap();
}

fn finish_execution(fixture: &Fixture, unknown: bool) {
    use peer_store::matter::v10 as db;
    let lease = fixture
        .service
        .store
        .acquire_worker_run_lease(&fixture.scope, &fixture.matter, &fixture.run, 0, now_ms())
        .unwrap();
    let (mut k, fence, _) = fixture.kernel();
    let op = |key| db::Operation { key, fence };
    let r = db::Run {
        matter: &fixture.matter,
        run: &lease.run_id,
        epoch: 0,
        version: 2,
    };
    if unknown {
        k.retain_unknown_execution(op("stop-unknown"), r).unwrap();
        return;
    }
    let result = k
        .settle_run(
            op("settle"),
            r,
            db::Evidence {
                report_digest: "report-digest",
                commit: None,
                evidence_refs: vec!["report".into()],
                outcome: "completed",
                lease_token: lease.fencing_token,
            },
        )
        .unwrap();
    let r = db::Run { version: 3, ..r };
    k.record_verification(
        op("verify"),
        r,
        &result,
        1,
        "passed",
        &json!({"report":"report-digest"}),
    )
    .unwrap();
    let claim = k
        .claim_finalization(op("finalize"), r, &result, 2, fence.now + 10000)
        .unwrap();
    let [seq, generation, version]: [i64; 3] = serde_json::from_str(&claim).unwrap();
    k.commit_finalization(
        op("close"),
        r,
        &result,
        3,
        db::Lease {
            owner: fence.owner,
            seq,
            generation,
            version,
        },
        &db::Conclusion {
            status: "no_reply",
            summary: None,
            error: None,
            action: None,
        },
    )
    .unwrap();
}

fn run_lease_state(home: &Path, matter_id: &str, run_id: &str, epoch: u64) -> Option<String> {
    let db = rusqlite::Connection::open(home.join(peer_store::matter::MATTER_DATABASE)).unwrap();
    db.query_row(
        "SELECT state FROM matter_run_leases WHERE matter_id=?1 AND run_id=?2 AND follow_up_epoch=?3",
        rusqlite::params![matter_id, run_id, epoch],
        |row| row.get(0),
    )
    .ok()
}

#[test]
fn handoff_supervised_settles_parked_or_unstarted_runs_and_admits_promotion() {
    for mode in ["queued", "waiting"] {
        let fixture = Fixture::new();
        if mode == "waiting" {
            fixture.question("prior-question");
            fixture.waiting(&fixture.run);
        }
        let handed = fixture.handoff();
        let next_run = handed["runId"].as_str().unwrap().to_owned();
        assert_ne!(next_run, fixture.run, "{mode}");

        // Without calling pump(), all prior epochs of the old run must already be settled in SQLite.
        let expected_prior_epochs: &[u64] = &[0];
        fixture
            .service
            .read(&fixture.scope, |read| {
                let read = read.unwrap();
                for &epoch in expected_prior_epochs {
                    let prior = read.run(&fixture.matter, &fixture.run, epoch)?;
                    assert_eq!(prior["state"], "settled", "{mode} epoch={epoch}: {prior}");
                    assert_eq!(
                        prior["hostStatus"], "cancelled",
                        "{mode} epoch={epoch}: {prior}"
                    );
                    assert!(
                        prior["endedAt"].is_string(),
                        "{mode} epoch={epoch}: {prior}"
                    );
                }
                let live = read.runs(&fixture.matter, 0, 100, true)?;
                assert_eq!(live.len(), 1, "{mode}: {live:?}");
                assert_eq!(live[0]["sessionId"], next_run, "{mode}: {live:?}");
                Ok(())
            })
            .unwrap();
        assert_eq!(
            run_lease_state(fixture.home.path(), &fixture.matter, &fixture.run, 0).as_deref(),
            (mode == "waiting").then_some("released"),
            "{mode}"
        );

        let k = peer_store::matter::v10::MatterKernelV10::open_live(fixture.home.path()).unwrap();
        let prior = k
            .read_task_turn_context(&fixture.scope, &fixture.matter, &fixture.run, 0, None, 16)
            .unwrap();
        if mode == "waiting" {
            let result = prior.result.unwrap();
            assert_eq!(result.execution_outcome, "cancelled");
            assert_eq!(result.verification_status, "skipped");
            assert_eq!(result.finalization_status, "superseded");
        } else {
            assert!(prior.result.is_none());
        }
        let next_plan = fixture.plan(&next_run);
        assert!(
            fixture
                .service
                .execution_admitted(&fixture.scope, &next_plan),
            "{mode}: replacement run must pass execution_admitted immediately after handoff"
        );
        let promoted = fixture
            .supervisor()
            .promote_queued(&fixture.scope, true)
            .unwrap();
        assert_eq!(promoted.start, vec![next_run.clone()], "{mode}");
        assert_eq!(
            fixture.plan(&next_run)["delegationOrigin"]["phase"],
            "running",
            "{mode}"
        );
    }
}

#[test]
fn handoff_supervised_rejects_unproven_running_stop_and_retains_original_slot() {
    let f = Fixture::new();
    f.service
        .store
        .acquire_worker_run_lease(&f.scope, &f.matter, &f.run, 0, now_ms())
        .unwrap();
    let result = f.service.handoff_supervised(
        f.supervisor(),
        &f.retry_turn(),
        &json!({
            "matterId":f.matter,"operationId":"refuse","brief":"Do not run a second worker."
        }),
    );
    assert!(
        matches!(result,Err(MatterError::RuntimeRejected(ref e)) if e.code=="HANDOFF_BLOCKED_UNKNOWN_OUTCOME"),
        "{result:?}"
    );
    assert_eq!(f.document()["activeRunId"], f.run);
    assert_eq!(f.detail()["runs"][0]["state"], "unknown");
    assert_eq!(f.detail()["runs"].as_array().unwrap().len(), 1);
    assert_eq!(
        run_lease_state(f.home.path(), &f.matter, &f.run, 0).as_deref(),
        Some("active")
    );
}

#[test]
fn handoff_supervised_rejects_unknown_sqlite_run_without_cancelling() {
    for mode in ["sqlite_unknown", "meta_unknown"] {
        let fixture = Fixture::new();
        fixture.host.ensure_lease(&fixture.scope).unwrap();
        if mode == "sqlite_unknown" {
            use peer_store::matter::v10::{Operation, Run};
            let (mut k, fence, _) = fixture.kernel();
            let a = k
                .resolve_run_authority(&fixture.scope, &fixture.run, 0, 1)
                .unwrap()
                .unwrap();
            k.retain_unknown_execution(
                Operation {
                    fence,
                    key: "unknown",
                },
                Run {
                    matter: &fixture.matter,
                    run: &a.run.run_id,
                    epoch: 0,
                    version: a.run.version,
                },
            )
            .unwrap();
        } else {
            let mut meta = fixture.service.meta(&fixture.matter, &fixture.run);
            meta["unknownOutcome"] = json!(true);
            MatterFiles::new(fixture.home.path())
                .write_run_meta(&fixture.matter, &fixture.run, &meta.to_string())
                .unwrap();
        }

        let refused = fixture.service.handoff_supervised(
            fixture.supervisor(),
            &LiveDispatch {
                scope: &fixture.scope,
                workspace: fixture.workspace.path(),
                conversation_id: &fixture.parent,
                anchors: &["input".to_owned()],
                holds_lease: true,
            },
            &json!({
                "matterId": fixture.matter,
                "operationId": format!("handoff-{mode}"),
                "brief": "Must not cancel unknown run."
            }),
        );
        assert!(
            matches!(
                refused,
                Err(MatterError::Rejected("HANDOFF_BLOCKED_UNKNOWN_OUTCOME"))
            ),
            "{mode}: {refused:?}"
        );
        assert_ne!(fixture.plan(&fixture.run)["status"], "cancelled", "{mode}");
        if mode == "sqlite_unknown" {
            let row = fixture
                .service
                .read(&fixture.scope, |read| {
                    Ok(read.unwrap().run(&fixture.matter, &fixture.run, 0)?)
                })
                .unwrap();
            assert_eq!(row["state"], "unknown", "{row}");
        }
    }
}

#[test]
fn deliver_run_message_requires_settlement_then_admits_successor() {
    // 1. revision_request without matterWaitEventId advancing epoch 0 -> 1 in place.
    {
        let fixture = Fixture::new();
        seed_resumable_worker_checkpoint(&fixture, &fixture.run);
        finish_execution(&fixture, false);

        let receipt = fixture
            .service
            .post_supervised(
                fixture.supervisor(),
                &fixture.scope,
                true,
                &json!({
                    "matterId": fixture.matter,
                    "operationId": "rev-advance-epoch",
                    "kind": "revision_request",
                    "body": "Fix the edge case and re-verify.",
                    "mustFix": ["Handle empty input"],
                }),
            )
            .unwrap();
        assert_eq!(receipt["ok"], true, "{receipt}");

        let updated = fixture.plan(&fixture.run);
        assert_eq!(updated["delegationOrigin"]["followUpEpoch"], 1);
        assert_ne!(updated["checkpointRun"], fixture.run);
        assert_eq!(fixture.document()["activeRunId"], updated["checkpointRun"]);
        assert_eq!(updated["delegationOrigin"]["phase"], "queued");

        fixture
            .service
            .read(&fixture.scope, |read| {
                let read = read.unwrap();
                let prior = read.run(&fixture.matter, &fixture.run, 0)?;
                assert_eq!(prior["state"], "settled", "{prior}");
                assert_eq!(prior["executionOutcome"], "completed", "{prior}");
                assert!(prior["endedAt"].is_string(), "{prior}");
                let next = read.run(&fixture.matter, &fixture.run, 1)?;
                assert_eq!(next["state"], "queued", "{next}");
                let live = read.runs(&fixture.matter, 0, 100, true)?;
                assert_eq!(live.len(), 1, "{live:?}");
                assert_eq!(live[0]["followUpEpoch"], 1, "{live:?}");
                Ok(())
            })
            .unwrap();
        assert_eq!(
            run_lease_state(fixture.home.path(), &fixture.matter, &fixture.run, 0).as_deref(),
            Some("released")
        );
        assert!(fixture.service.execution_admitted(&fixture.scope, &updated));
        let promoted = fixture
            .supervisor()
            .promote_queued(&fixture.scope, true)
            .unwrap();
        assert_eq!(promoted.start, vec![fixture.run.clone()]);
        assert_eq!(
            fixture.plan(&fixture.run)["delegationOrigin"]["phase"],
            "running"
        );
    }

    // 2. reply without matterWaitEventId advancing epoch 0 -> 1 on a finished run.
    {
        let fixture = Fixture::new();
        let question = fixture.question("question-before-complete");
        seed_resumable_worker_checkpoint(&fixture, &fixture.run);
        finish_execution(&fixture, false);

        let receipt = fixture
            .service
            .post_supervised(
                fixture.supervisor(),
                &fixture.scope,
                true,
                &json!({
                    "matterId": fixture.matter,
                    "operationId": "reply-advance-epoch",
                    "kind": "reply",
                    "replyTo": question["eventId"],
                    "body": "Use strict validation for the empty input.",
                }),
            )
            .unwrap();
        assert_eq!(receipt["ok"], true, "{receipt}");

        let updated = fixture.plan(&fixture.run);
        assert_eq!(updated["delegationOrigin"]["followUpEpoch"], 1);
        assert_ne!(updated["checkpointRun"], fixture.run);
        assert_eq!(fixture.document()["activeRunId"], updated["checkpointRun"]);
        assert_eq!(updated["delegationOrigin"]["phase"], "queued");
        fixture
            .service
            .read(&fixture.scope, |read| {
                let read = read.unwrap();
                let prior = read.run(&fixture.matter, &fixture.run, 0)?;
                assert_eq!(prior["state"], "settled", "{prior}");
                assert!(prior["endedAt"].is_string(), "{prior}");
                let live = read.runs(&fixture.matter, 0, 100, true)?;
                assert_eq!(live.len(), 1, "{live:?}");
                assert_eq!(live[0]["followUpEpoch"], 1, "{live:?}");
                Ok(())
            })
            .unwrap();
        assert_eq!(
            run_lease_state(fixture.home.path(), &fixture.matter, &fixture.run, 0).as_deref(),
            Some("released")
        );
        assert!(fixture.service.execution_admitted(&fixture.scope, &updated));
        let promoted = fixture
            .supervisor()
            .promote_queued(&fixture.scope, true)
            .unwrap();
        assert_eq!(promoted.start, vec![fixture.run.clone()]);
    }

    // 3. revision_request without checkpoint falls back to started_fresh (next_session != run_id).
    {
        let fixture = Fixture::new();
        finish_execution(&fixture, false);

        let receipt = fixture
            .service
            .post_supervised(
                fixture.supervisor(),
                &fixture.scope,
                true,
                &json!({
                    "matterId": fixture.matter,
                    "operationId": "rev-started-fresh",
                    "kind": "revision_request",
                    "body": "Start a fresh follow-up session.",
                }),
            )
            .unwrap();
        assert_eq!(receipt["ok"], true, "{receipt}");

        let next_run = fixture.document()["activeRunId"]
            .as_str()
            .unwrap()
            .to_owned();
        assert_ne!(next_run, fixture.run);
        fixture
            .service
            .read(&fixture.scope, |read| {
                let read = read.unwrap();
                let prior = read.run(&fixture.matter, &fixture.run, 0)?;
                assert_eq!(prior["state"], "settled", "{prior}");
                assert!(prior["endedAt"].is_string(), "{prior}");
                let live = read.runs(&fixture.matter, 0, 100, true)?;
                assert_eq!(live.len(), 1, "{live:?}");
                assert_eq!(live[0]["sessionId"], next_run, "{live:?}");
                Ok(())
            })
            .unwrap();
        assert_eq!(
            run_lease_state(fixture.home.path(), &fixture.matter, &fixture.run, 0).as_deref(),
            Some("released")
        );
        let next_plan = fixture.plan(&next_run);
        assert!(
            fixture
                .service
                .execution_admitted(&fixture.scope, &next_plan)
        );
        let promoted = fixture
            .supervisor()
            .promote_queued(&fixture.scope, true)
            .unwrap();
        assert_eq!(promoted.start, vec![next_run.clone()]);
    }

    // 4. unknown prior epoch must stay rejected with RUN_CLOSED and never lose unknown state.
    {
        let fixture = Fixture::new();
        seed_resumable_worker_checkpoint(&fixture, &fixture.run);
        finish_execution(&fixture, true);

        let refused = fixture.service.post_supervised(
            fixture.supervisor(),
            &fixture.scope,
            true,
            &json!({
                "matterId": fixture.matter,
                "operationId": "rev-unknown",
                "kind": "revision_request",
                "body": "Must refuse unknown run.",
            }),
        );
        assert!(
            matches!(refused, Err(MatterError::Rejected("RUN_CLOSED"))),
            "{refused:?}"
        );
        let prior = fixture
            .service
            .read(&fixture.scope, |read| {
                Ok(read.unwrap().run(&fixture.matter, &fixture.run, 0)?)
            })
            .unwrap();
        assert_eq!(prior["state"], "unknown", "{prior}");
        assert_eq!(
            fixture.plan(&fixture.run)["delegationOrigin"]["followUpEpoch"]
                .as_u64()
                .unwrap_or(0),
            0
        );
    }
}

#[test]
fn same_anchor_replays_and_research_handoff_keeps_read_only() {
    let f = Fixture::new();
    let turn = LiveDispatch {
        scope: &f.scope,
        workspace: f.workspace.path(),
        conversation_id: &f.parent,
        anchors: &["input".into()],
        holds_lease: true,
    };
    let request = |op: &str, mode: &str| json!({"operationId":op,"title":"Review","goal":"Inspect the task","doneMeans":"Review complete","deliveryContract":"research_report","specBody":"Inspect the task.","isolation":mode});
    let dispatch = |op: &str, mode: &str| {
        f.service
            .dispatch_supervised(f.supervisor(), &turn, &request(op, mode))
            .unwrap()
    };
    let duplicate = dispatch("54", "none");
    assert_eq!(duplicate["runId"], f.run);
    assert_eq!(duplicate["deduped"], true);
    let research = dispatch("51", "read_only");
    assert_eq!(dispatch("52", "read_only")["runId"], research["runId"]);
    let next=f.service.handoff_supervised(f.supervisor(),&turn,&json!({"matterId":research["matterId"],"operationId":"55","brief":"Continue the read only investigation."})).unwrap();
    let run = next["runId"].as_str().unwrap();
    assert_eq!(f.plan(run)["delegationOrigin"]["readOnly"], true);
    assert_eq!(
        f.service.meta(research["matterId"].as_str().unwrap(), run)["executionMode"],
        "read_only_research"
    );
}

#[test]
fn restart_single_successor_at_every_boundary() {
    for phase in [
        "requested",
        "prepared",
        "stopping_old",
        "stopped",
        "spawned",
        "activated",
    ] {
        let f = Fixture::new();
        f.host.ensure_lease(&f.scope).unwrap();
        let args =
            json!({"matterId":f.matter,"operationId":"restart","brief":"Resume the assignment."});
        let turn = LiveDispatch {
            scope: &f.scope,
            workspace: f.workspace.path(),
            conversation_id: &f.parent,
            anchors: &["input".to_owned()],
            holds_lease: true,
        };
        successor::INTERRUPT.set(phase);
        let first = f.service.handoff_supervised(f.supervisor(), &turn, &args);
        assert!(
            matches!(first, Err(MatterError::Rejected("simulated_restart"))),
            "{phase}: {first:?}"
        );
        let pending = f.document()["pendingHandoff"].clone();
        assert_eq!(
            pending["phase"],
            match phase {
                "stopped" | "spawned" => "stopping_old",
                p => p,
            }
        );
        if matches!(phase, "requested" | "prepared" | "stopping_old") {
            assert_ne!(f.plan(&f.run)["status"], "cancelled");
            assert_eq!(f.document()["activeRunId"], f.run);
        }
        let mut other = args.clone();
        other["operationId"] = json!("competing-operation");
        assert!(
            f.service
                .handoff_supervised(f.supervisor(), &turn, &other)
                .is_err()
        );
        let service = MatterService::new(f.home.path());
        let sup = SessionSupervisor::new(f.home.path(), Some(1));
        {
            let _busy = f.service.successor_guard(&f.scope, &f.matter).unwrap();
            assert!(matches!(
                service.handoff_supervised(&sup, &turn, &args),
                Err(MatterError::Rejected("handoff_pending"))
            ));
            assert!(service.resume_handoffs(&sup, &f.scope).unwrap().is_empty());
        }
        let recovered = service.resume_handoffs(&sup, &f.scope).unwrap();
        assert_eq!(
            recovered.len(),
            1,
            "{phase}: {:?}",
            service.handoff_supervised(&sup, &turn, &args)
        );
        let next = recovered[0]["runId"].as_str().unwrap();
        assert_ne!(next, f.run);
        assert_eq!(f.document()["activeRunId"], next);
        assert!(f.document()["pendingHandoff"].is_null());
        assert!(service.resume_handoffs(&sup, &f.scope).unwrap().is_empty());
        let replay = service.handoff_supervised(&sup, &turn, &args).unwrap();
        assert_eq!(replay["runId"], next);
        assert_eq!(replay["deduped"], true);
        let runs = service
            .store
            .read(&f.scope, |r| r.unwrap().runs(&f.matter, 0, 100, true))
            .unwrap();
        assert_eq!(runs.len(), 1, "{phase}: {runs:?}");
        assert_eq!(runs[0]["sessionId"], next);
        assert_eq!(sup.list_sessions(&f.scope).len(), 2);
        assert!(!service.execution_admitted(&f.scope, &f.plan(&f.run)));
        assert_eq!(service.meta(&f.matter, &f.run)["closed"], true);
    }
}

#[test]
fn restart_unknown_preserves_claim_and_reservation() {
    let f = Fixture::new();
    f.host.ensure_lease(&f.scope).unwrap();
    let turn = LiveDispatch {
        scope: &f.scope,
        workspace: f.workspace.path(),
        conversation_id: &f.parent,
        anchors: &[],
        holds_lease: true,
    };
    let args = json!({"matterId":f.matter,"operationId":"restart-unknown","brief":"Continue."});
    f.service
        .store
        .acquire_run_lease(&f.scope, &f.matter, &f.run, now_ms())
        .unwrap();
    successor::INTERRUPT.set("stopping_old");
    assert!(matches!(
        f.service.handoff_supervised(f.supervisor(), &turn, &args),
        Err(MatterError::Rejected("simulated_restart"))
    ));
    let lease = run_lease_state(f.home.path(), &f.matter, &f.run, 0);
    assert!(lease.is_some());
    let (mut k, fence, _) = f.kernel();
    let a = k
        .resolve_run_authority(&f.scope, &f.run, 0, 1)
        .unwrap()
        .unwrap();
    k.retain_unknown_execution(
        peer_store::matter::v10::Operation {
            fence,
            key: "uncertain-stop",
        },
        peer_store::matter::v10::Run {
            matter: &f.matter,
            run: &a.run.run_id,
            epoch: 0,
            version: a.run.version,
        },
    )
    .unwrap();
    let service = MatterService::new(f.home.path());
    assert!(
        service
            .resume_handoffs(f.supervisor(), &f.scope)
            .unwrap()
            .is_empty()
    );
    assert_eq!(run_lease_state(f.home.path(), &f.matter, &f.run, 0), lease);
    assert_eq!(f.document()["pendingHandoff"]["phase"], "stopping_old");
    assert_eq!(f.document()["activeRunId"], f.run);
    assert_eq!(f.supervisor().list_sessions(&f.scope).len(), 1);
}

#[test]
fn upgrade_requires_owner_fresh_diff_and_new_root() {
    let f = Fixture::new();
    let root = f.workspace.path();
    for args in [
        vec!["init", "-q"],
        vec![
            "-c",
            "user.email=test@example.org",
            "-c",
            "user.name=Test",
            "commit",
            "-q",
            "--allow-empty",
            "-m",
            "initial",
        ],
    ] {
        assert!(
            Command::new("git")
                .current_dir(root)
                .args(args)
                .status()
                .unwrap()
                .success()
        );
    }
    f.refresh_lease();
    let turn = LiveDispatch {
        scope: &f.scope,
        workspace: root,
        conversation_id: &f.parent,
        anchors: &["owner".to_owned()],
        holds_lease: true,
    };
    let opened=f.service.dispatch_supervised(f.supervisor(),&turn,&json!({"operationId":"research","title":"Inspect","goal":"Read the project","doneMeans":"Report","specBody":"Review the code.","isolation":"read_only"})).unwrap();
    let old = opened["runId"].as_str().unwrap();
    let contract = |run: &str| {
        f.service
            .store
            .read(&f.scope, |r| r.unwrap().execution_contract(run))
            .unwrap()
            .unwrap()
    };
    let original = contract(old);
    let mut args = json!({"operationId":"authorize-write","matterId":opened["matterId"],"brief":"Apply the approved edit.","upgrade_request":{"executionMode":"write","isolation":"worktree","targetRepo":"."}});
    assert!(
        f.service
            .handoff_supervised(f.supervisor(), &turn, &args)
            .is_err()
    );
    let other = NativeProjectHost::new(f.home.path(), "non-owner", Some(1)).unwrap();
    assert!(matches!(
        f.service.upgrade_request(&other, &f.scope, &args),
        Err(MatterError::Rejected("owner_lease_required"))
    ));
    f.host.ensure_lease(&f.scope).unwrap();
    let preview = f.service.upgrade_request(&f.host, &f.scope, &args).unwrap();
    assert_eq!(preview["from"]["read_only"], true);
    assert_eq!(preview["to"]["read_only"], false);
    args["approvalDigest"] = preview["approvalDigest"].clone();
    let mut tampered = args.clone();
    tampered["brief"] = json!("Change a different item.");
    assert!(
        f.service
            .upgrade_request(&f.host, &f.scope, &tampered)
            .is_err()
    );
    assert_ne!(f.plan(old)["status"], "cancelled");
    f.refresh_lease();
    let approved = f.service.upgrade_request(&f.host, &f.scope, &args).unwrap();
    let next = approved["runId"].as_str().unwrap();
    assert_eq!(contract(old), original);
    assert_eq!(contract(next), preview["to"]);
    assert_ne!(contract(next)["grant_origin"], original["grant_origin"]);
    let meta = f.service.meta(opened["matterId"].as_str().unwrap(), next);
    assert_eq!(meta["previousRunId"], old);
    assert!(meta["parentContractDigest"].is_null());
    assert_eq!(f.plan(next)["delegationOrigin"]["readOnly"], false);
}

#[test]
fn ambiguous_upgrade_leaves_old_lease_meta_and_plan_untouched() {
    let f = Fixture::new();
    f.host.ensure_lease(&f.scope).unwrap();
    let turn = LiveDispatch {
        scope: &f.scope,
        workspace: f.workspace.path(),
        conversation_id: &f.parent,
        anchors: &["research".into()],
        holds_lease: true,
    };
    let opened=f.service.dispatch_supervised(f.supervisor(),&turn,&json!({"operationId":"unbound","title":"Research","goal":"Inspect","doneMeans":"Report","specBody":"Research without modifications.","isolation":"read_only"})).unwrap();
    let old = opened["runId"].as_str().unwrap();
    let id = opened["matterId"].as_str().unwrap();
    f.service
        .store
        .acquire_run_lease(&f.scope, id, old, now_ms())
        .unwrap();
    let before = (
        f.plan(old),
        f.service.meta(id, old),
        run_lease_state(f.home.path(), id, old, 0),
    );
    for repo in ["alpha", "beta"] {
        let dir = f.workspace.path().join(repo);
        std::fs::create_dir(&dir).unwrap();
        for args in [
            vec!["init", "-q"],
            vec![
                "-c",
                "user.name=Test",
                "-c",
                "user.email=test@example.org",
                "commit",
                "--allow-empty",
                "-q",
                "-m",
                "base",
            ],
        ] {
            assert!(
                Command::new("git")
                    .current_dir(&dir)
                    .args(args)
                    .status()
                    .unwrap()
                    .success()
            );
        }
    }
    f.refresh_lease();
    let args = json!({"operationId":"ambiguous","matterId":id,"brief":"Apply approved edits.","upgrade_request":{"executionMode":"write","isolation":"worktree"}});
    let Err(MatterError::RuntimeRejected(err)) =
        f.service.upgrade_request(&f.host, &f.scope, &args)
    else {
        panic!("expected ambiguous target")
    };
    assert_eq!(err.code, "TARGET_REPO_REQUIRED");
    let detail: Value = serde_json::from_str(&err.detail).unwrap();
    assert_eq!(detail["reasonCode"], "needs-target");
    assert_eq!(detail["candidateRepos"], json!(["alpha", "beta"]));
    assert_eq!(
        before,
        (
            f.plan(old),
            f.service.meta(id, old),
            run_lease_state(f.home.path(), id, old, 0)
        )
    );
}

#[test]
fn thread_handoff_uses_registered_logical_parent_after_legacy_tail() {
    let f = Fixture::new();
    let turn = LiveDispatch {
        scope: &f.scope,
        workspace: f.workspace.path(),
        conversation_id: &f.matter,
        anchors: &[],
        holds_lease: true,
    };
    let handoff = || {
        f.service.handoff_supervised(
            f.supervisor(),
            &turn,
            &json!({"matterId":f.matter,"operationId":"from-thread","brief":"Continue the work."}),
        )
    };
    let tail = crate::supervisor::parent_coordination::fixture_direct_tail(
        f.home.path(),
        &f.scope,
        &f.parent,
    );
    let next = handoff().unwrap();
    let plan = f.plan(next["runId"].as_str().unwrap());
    crate::supervisor::parent_coordination::assert_matter_target(&plan, &f.matter);
    let parent = &plan["delegationOrigin"]["parentConversationId"];
    assert_ne!(parent, tail);
    assert_eq!(
        *parent,
        f.supervisor()
            .matter_parent(&f.scope, &f.matter, &f.parent)
            .unwrap()
    );
    assert!(plan["delegationOrigin"]["matterThreadConversationId"].is_null());
}

#[test]
fn thread_handoff_refuses_invalid_parent_before_stopping() {
    let f = Fixture::new();
    let plan = f.plan(&f.run);
    let doc = f.document();
    let report = peer_store::MatterFiles::new(f.home.path())
        .write_run_report(&f.matter, &f.run, 1, "Original report")
        .unwrap();
    let path = crate::BotProfileStore::new(f.home.path()).profile_file(&f.scope);
    let original = std::fs::read(&path).unwrap();
    let mut profile: Value = serde_json::from_slice(&original).unwrap();
    profile["registrationId"] = json!(uuid::Uuid::new_v4().to_string());
    std::fs::write(&path, serde_json::to_vec(&profile).unwrap()).unwrap();
    let turn = LiveDispatch {
        scope: &f.scope,
        workspace: f.workspace.path(),
        conversation_id: &f.matter,
        anchors: &[],
        holds_lease: true,
    };
    let result = f.service.handoff_supervised(
        f.supervisor(),
        &turn,
        &json!({"matterId":f.matter,"operationId":"invalid-parent","brief":"Continue the work."}),
    );
    assert!(
        matches!(result,Err(MatterError::RuntimeRejected(e)) if e.code=="coordination_binding_invalid")
    );
    assert!(f.supervisor().list_workspace_plans(&f.scope).is_empty());
    std::fs::write(&path, original).unwrap();
    assert_eq!(f.document(), doc);
    assert_eq!(f.plan(&f.run), plan);
    assert_eq!(f.supervisor().list_workspace_plans(&f.scope).len(), 1);
    assert_eq!(
        peer_store::MatterFiles::new(f.home.path())
            .read_artifact_slice(&f.matter, &report.relative_path, 0, report.bytes)
            .unwrap()
            .bytes,
        b"Original report"
    );
}

impl Fixture {
    fn retry_turn(&self) -> LiveDispatch<'_> {
        LiveDispatch {
            scope: &self.scope,
            workspace: self.workspace.path(),
            conversation_id: &self.parent,
            anchors: &[],
            holds_lease: true,
        }
    }
    fn revise(&self, op: &str, role: &str) -> Value {
        MatterService::new(self.home.path()).matter_post(&self.scope,&json!({"operationId":op,"matterId":self.matter,"kind":"revision_request","body":"Check the remaining issue."}),role).unwrap()
    }
    fn publish_diff(&self, version: i64, files: u64) {
        let written = MatterFiles::new(self.home.path())
            .write_run_diff(
                &self.matter,
                &self.run,
                &json!({"diffStatus":"ready","filesChanged":files,"insertions":files}).to_string(),
            )
            .unwrap();
        self.service
            .register(
                &self.scope,
                &self.matter,
                "diff",
                &self.run,
                version,
                &written,
            )
            .unwrap();
    }
}

#[test]
fn idle_mixed_retries_escalate_once_and_owner_answer_resets() {
    let f = Fixture::new();
    finish_execution(&f, false);
    f.publish_diff(1, 0);
    assert_eq!(f.revise("revision-1", "parent_bot")["ok"], true);
    let next = f.handoff();
    assert!(next["runId"].is_string());
    assert_eq!(f.revise("revision-2", "parent_bot")["ok"], true);
    let count = || f.supervisor().workspace_matter_plans(&f.scope).len();
    let before = count();
    f.service
        .store
        .write(&f.scope, |tx| -> Result<()> {
            let doc = tx.get(&f.matter)?;
            for status in ["result_ready", "other"] {
                let op = Operation {
                    scope: &f.scope,
                    id: status,
                    actor: Actor::Host,
                    memory_refs: &[],
                };
                let activity = op.record(tx, &doc, "status_changed", "", json!({}))?;
                tx.notify_task(
                    &f.matter,
                    &activity.activity_id,
                    &json!({"status":status,"resultRevision":"candidate"}),
                )?;
            }
            Ok(())
        })
        .unwrap();
    let due = || {
        use peer_store::matter::v10::*;
        MatterKernelV10::open_live(f.home.path())
            .unwrap()
            .peek_next_due_work(
                i64::MAX,
                &DueScheduleFilter {
                    sources: Some(vec![DueKind::Mail]),
                    task_turns_only: true,
                    ..Default::default()
                },
            )
            .unwrap()
            .ready_items
    };
    // A notice that merely looks like a candidate cannot authorize a model turn.
    assert!(due().is_empty());
    let handoff = || {
        f.service.handoff_supervised(f.supervisor(),&f.retry_turn(),&json!({"operationId":"handoff-4","matterId":f.matter,"brief":"Continue reviewing."})).unwrap()
    };
    let receipt = handoff();
    assert_eq!(receipt["circuitBreakerTripped"], true);
    assert_eq!(receipt["autoEscalatedToOwner"], true);
    assert_eq!(receipt["autonomousStreak"], 3);
    assert_eq!(receipt["noProgressStreak"], 3);
    assert_eq!(handoff()["deduped"], true);
    assert_eq!(
        f.revise("blocked-revision", "parent_bot")["eventId"],
        receipt["eventId"]
    );
    assert_eq!(count(), before);
    assert!(due().is_empty());
    let k = peer_store::matter::v10::MatterKernelV10::open_live(f.home.path()).unwrap();
    let bot = f
        .host
        .profiles()
        .read(&f.scope)
        .unwrap()
        .registration_id
        .unwrap();
    let l = k.logical_for_bot(&f.scope, &bot).unwrap().unwrap();
    let snapshot = k
        .read_bot_projection_snapshot(&f.scope, &bot, &l, None, 100)
        .unwrap();
    assert!(
        snapshot
            .mailbox
            .iter()
            .any(|m| m.kind == "notice" && m.payload_json.contains("other"))
            || snapshot
                .timeline
                .iter()
                .any(|m| m.payload_json.contains("other"))
    );
    let doc = f.document();
    assert_eq!(doc["activeRunId"], next["runId"]);
    assert_eq!(doc["needsYou"], true);
    assert_eq!(doc["status"], "waiting");
    assert_eq!(
        doc["needsYouDecision"]["options"].as_array().unwrap().len(),
        2
    );
    assert_eq!(f.open().len(), 1);
    assert_eq!(f.open()[0]["kind"], "needs_you");
    f.assert_lifecycle("waiting_input", json!("owner"));
    f.service
        .answer_decision(
            &f.scope,
            "owner-answer",
            &f.matter,
            None,
            Answer {
                request_id: doc["needsYouDecision"]["requestId"]
                    .as_str()
                    .unwrap()
                    .into(),
                decision_revision: Some(1),
                option_id: Some("continue".into()),
                text: None,
            },
        )
        .unwrap();
    assert_eq!(f.document()["needsYou"], false);
    assert!(f.revise("after-answer", "parent_bot")["circuitBreakerTripped"].is_null());
    assert_eq!(handoff()["deduped"], true);
}

#[test]
fn repeated_diff_is_idle_but_owner_revision_is_never_blocked() {
    let f = Fixture::new();
    for i in 1..=4 {
        f.publish_diff(i, 1);
        let receipt = f.revise(&format!("revision-{i}"), "parent_bot");
        assert_eq!(receipt["circuitBreakerTripped"] == true, i == 4);
    }
    let db =
        rusqlite::Connection::open(f.home.path().join("project-runtime/matters.sqlite")).unwrap();
    let seed = || {
        db.execute(
            "UPDATE matters SET retry_idle=3,retry_total=6 WHERE matter_id=?",
            [&f.matter],
        )
        .unwrap()
    };
    let budget = || {
        db.query_row(
            "SELECT retry_idle,retry_total FROM matters WHERE matter_id=?",
            [&f.matter],
            |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?)),
        )
        .unwrap()
    };
    assert_eq!(seed(), 1);
    assert!(f.revise("owner-revision", "owner")["circuitBreakerTripped"].is_null());
    assert_eq!(budget(), (0, 0));
    seed();
    assert_eq!(f.revise("owner-revision", "owner")["deduped"], true);
    assert_eq!(budget(), (3, 6));
    assert_eq!(f.document()["needsYou"], false);
    assert!(f.open().is_empty());
    assert!(f.revise("new-revision", "parent_bot")["circuitBreakerTripped"].is_null());
}

#[test]
fn six_changing_diffs_hit_absolute_limit_without_counting_replays() {
    let f = Fixture::new();
    for i in 1..=6 {
        let op = format!("revision-{i}");
        let receipt = f.revise(&op, "parent_bot");
        assert!(receipt["circuitBreakerTripped"].is_null());
        assert_eq!(f.revise(&op, "parent_bot")["deduped"], true);
        f.publish_diff(i, i as u64);
    }
    let receipt = f.revise("seventh", "parent_bot");
    assert_eq!(receipt["autonomousStreak"], 6);
    assert_eq!(receipt["noProgressStreak"], 0);
    assert_eq!(receipt["circuitBreakerTripped"], true);
    assert_eq!(f.revise("seventh", "parent_bot")["deduped"], true);
    assert_eq!(f.open().len(), 1);
}

#[test]
fn delegated_upgrade_uses_live_policy_and_creates_an_isolated_root() {
    use peer_protocol::LocalAccessLevel::*;
    for (level, parent, requested, expected) in [
        (RestrictedLocal, "conditional_fix", None, "conditional_fix"),
        (AskBeforeLocal, "conditional_fix", None, "conditional_fix"),
        (SessionLocal, "conditional_fix", None, "conditional_fix"),
        (FullLocal, "conditional_fix", None, "conditional_fix"),
        (FullLocal, "research_report", None, "code_patch"),
        (
            SessionLocal,
            "research_report",
            Some("conditional_fix"),
            "conditional_fix",
        ),
        (
            FullLocal,
            "research_report",
            Some("code_patch"),
            "code_patch",
        ),
        (
            SessionLocal,
            "conditional_fix",
            Some("code_patch"),
            "code_patch",
        ),
    ] {
        let f = Fixture::new();
        for args in [
            vec!["init", "-q"],
            vec![
                "-c",
                "user.name=Test",
                "-c",
                "user.email=test@example.org",
                "commit",
                "--allow-empty",
                "-qm",
                "base",
            ],
        ] {
            assert!(
                Command::new("git")
                    .current_dir(f.workspace.path())
                    .args(args)
                    .status()
                    .unwrap()
                    .success()
            );
        }
        f.refresh_lease();
        let turn = f.retry_turn();
        let opened=f.service.dispatch_supervised(f.supervisor(),&turn,&json!({"deliveryContract":parent,"operationId":"research","title":"Inspect","goal":"Read the project","doneMeans":"Report","specBody":"Review the code.","isolation":"read_only"})).unwrap();
        let old = opened["runId"].as_str().unwrap();
        let policy = crate::verifier::delegated_access(f.home.path(), &f.scope).unwrap();
        peer_store::PolicyStore::new(f.home.path())
            .update_existing(&f.scope, policy.snapshot().unwrap().1, level, &now())
            .unwrap();
        let mut args = json!({"operationId":"write-upgrade","matterId":opened["matterId"],"brief":"Apply the edit.","upgradeToWrite":{"targetRepo":"."}});
        if let Some(target) = requested {
            args["deliveryContract"] = json!(target);
        }
        let call = |args: &Value| f.service.handoff_supervised(f.supervisor(), &turn, args);
        let mut invalid = args.clone();
        invalid["narrow"] = json!({});
        assert!(matches!(
            call(&invalid),
            Err(MatterError::Rejected("invalid_upgrade"))
        ));
        invalid = args.clone();
        invalid["upgradeToWrite"]["grantOrigin"] = json!("forged");
        assert!(matches!(
            call(&invalid),
            Err(MatterError::Rejected("invalid_upgrade"))
        ));
        if matches!(level, RestrictedLocal | AskBeforeLocal) {
            let expected_code = if level == RestrictedLocal {
                "write_not_authorized"
            } else {
                "independent_approval_required"
            };
            assert!(matches!(
                call(&args),
                Err(MatterError::Rejected(code)) if code == expected_code
            ));
            assert_ne!(f.plan(old)["status"], "cancelled");
            continue;
        }
        let mut downgrade = args.clone();
        downgrade["deliveryContract"] = json!("research_report");
        assert!(matches!(
            call(&downgrade),
            Err(MatterError::Rejected("delivery_contract_frozen"))
        ));
        assert_ne!(f.plan(old)["status"], "cancelled");
        f.refresh_lease();
        let result = call(&args).unwrap();
        let new = result["runId"].as_str().unwrap();
        let contract = f
            .service
            .store
            .read(&f.scope, |r| r.unwrap().execution_contract(new))
            .unwrap()
            .unwrap();
        assert_eq!(contract["deliveryContract"], expected);
        assert_eq!(contract["execution_mode"], "write");
        assert_eq!(contract["read_only"], false);
        assert_eq!(contract["isolation"], "worktree");
        assert!(
            contract["grant_origin"]
                .as_str()
                .unwrap()
                .starts_with("upgrade:")
        );
        let plan = f.plan(new);
        let path = Path::new(plan["deliveryBinding"]["worktreePath"].as_str().unwrap());
        assert_ne!(
            path.canonicalize().unwrap(),
            f.workspace.path().canonicalize().unwrap()
        );
        assert!(path.join(".git").is_file());
        let replay = call(&args).unwrap();
        assert_eq!(replay["deduped"], true);
        assert_eq!(replay["runId"], new);
        for lower in ["research_report", "conditional_fix"] {
            if lower == expected {
                continue;
            }
            let change = json!({"operationId":"downgrade","matterId":opened["matterId"],"brief":"Continue","deliveryContract":lower});
            assert!(matches!(
                call(&change),
                Err(MatterError::Rejected("delivery_contract_frozen"))
            ));
            assert_ne!(f.plan(new)["status"], "cancelled");
        }
        let mut again = args.clone();
        again["operationId"] = json!("again");
        assert!(matches!(
            call(&again),
            Err(MatterError::Rejected("invalid_upgrade"))
        ));
    }
}

#[test]
fn live_delivery_replay_conflict_and_illegal_patch_precede_effects() {
    let f = Fixture::new();
    let turn = f.retry_turn();
    let mut request = json!({"operationId":"delivery-op","title":"Check","goal":"Inspect","specBody":"Read source","doneMeans":"Report","isolation":"none","deliveryContract":"code_patch"});
    assert!(matches!(
        f.service
            .dispatch_supervised(f.supervisor(), &turn, &request),
        Err(MatterError::Rejected(
            "delivery_requires_authorized_worktree"
        ))
    ));
    request["deliveryContract"] = json!("conditional_fix");
    request["workspaceMode"] = json!("read_only");
    let opened = f
        .service
        .dispatch_supervised(f.supervisor(), &turn, &request)
        .unwrap();
    request["deliveryContract"] = json!("research_report");
    assert!(matches!(
        f.service
            .dispatch_supervised(f.supervisor(), &turn, &request),
        Err(MatterError::Store(MatterStoreError::OperationConflict))
    ));
    let handoff = json!({"matterId":opened["matterId"],"operationId":"no-downgrade","brief":"Continue","deliveryContract":"research_report"});
    assert!(matches!(
        f.service
            .handoff_supervised(f.supervisor(), &turn, &handoff),
        Err(MatterError::Rejected("delivery_contract_frozen"))
    ));
    assert_ne!(
        f.plan(opened["runId"].as_str().unwrap())["status"],
        "cancelled"
    );
}

fn fresh_dispatch(fixture: &Fixture) -> Value {
    let op = Operation {
        scope: &fixture.scope,
        id: "fresh-dispatch",
        actor: Actor::Host,
        memory_refs: &[],
    };
    let mut turn = crate::provider::TurnExecutionState {
        holds_lease: true,
        workspace_id: fixture.scope.clone(),
        workspace_path: fixture.workspace.path().to_owned(),
        conversation_id: fixture.parent.clone(),
        current_input_anchors: vec!["redispatch-input".to_owned()],
        ..Default::default()
    };
    let result = fixture.service.dispatch_run(
        fixture.supervisor(), &mut turn, &op, &fixture.matter,
        current_versions(&fixture.document()),
        parse(json!({"executionMode":"write", "instruction":"Verify the replacement.","deliveryContract":"conditional_fix", "isolation":"none"})).unwrap(),
    ).unwrap();
    result.receipt
}

#[test]
fn reconcile_runs_keeps_prior_settlement_across_auto_gc_while_successor_waits() {
    use peer_store::matter::v10::MaintenanceWriter;
    let f = Fixture::new();
    f.question("prior");
    f.waiting(&f.run);
    let second = f.handoff()["runId"].as_str().unwrap().to_owned();
    f.fail(&second);
    let third = fresh_dispatch(&f)["run"]["sessionId"]
        .as_str()
        .unwrap()
        .to_owned();
    f.question("latest");
    f.waiting(&third);
    let read = |id: &str| {
        f.service
            .store
            .read(&f.scope, |r| r.unwrap().run(&f.matter, id, 0))
            .unwrap()
    };
    let before = f.detail();
    let prior = read(&f.run);
    let (k, _, _) = f.kernel();
    let ctx = k
        .read_task_turn_context(&f.scope, &f.matter, &f.run, 0, None, 0)
        .unwrap();
    let resources = ctx.resources.unwrap();
    let mut data: Value = serde_json::from_str(&resources.resource_json).unwrap();
    data["worktreeLifecycle"]["worktreeCleanup"] = json!({"reason":"auto_gc","status":"cleaned"});
    MaintenanceWriter::open_live(f.home.path())
        .unwrap()
        .update_run_resource(
            &f.run,
            resources.resource_revision,
            "cleaned",
            "auto_gc",
            &data,
        )
        .unwrap();
    for _ in 0..2 {
        f.pump();
        let after = f.detail();
        assert_eq!(after["activities"], before["activities"]);
        assert_eq!(after["matter"]["revision"], before["matter"]["revision"]);
        assert_eq!(after["matter"]["activeRunId"], third);
        let cleaned = read(&f.run);
        assert!(prior["resultId"].is_string());
        for k in ["endedAt", "resultId", "resultRevision", "hostStatus"] {
            assert_eq!(prior[k], cleaned[k]);
        }
        assert_eq!(cleaned["liveIsolationLost"], true);
        assert_eq!(
            cleaned["deliveryBinding"]["worktreeCleanup"]["reason"],
            "auto_gc"
        );
        assert_eq!(read(&second)["hostStatus"], "failed");
        assert_eq!(read(&third)["hostStatus"], "waiting_agent");
    }
}

#[test]
fn reconcile_runs_updates_worker_events_quietly_without_status_changed_spam() {
    use peer_protocol::runtime_harness::WorkerEvent;
    let f = Fixture::new();
    let store = &f.service.store;
    let lease = store
        .acquire_worker_run_lease(&f.scope, &f.matter, &f.run, 0, now_ms())
        .unwrap();
    let before = f.detail();
    let seq = || {
        f.kernel()
            .0
            .workspace_writer_state(&f.scope)
            .unwrap()
            .unwrap()
            .projection_seq
    };
    let start = seq();
    let emit = |token, event: WorkerEvent<'_>| {
        store.write(&f.scope, |tx| tx.worker_progress(&f.run, 0, token, &event))
    };
    assert!(
        emit(
            lease.fencing_token + 1,
            WorkerEvent::Text { preview: "stale" }
        )
        .is_err()
    );
    assert_eq!(seq(), start);
    emit(
        lease.fencing_token,
        WorkerEvent::Text {
            preview: "Inspecting reconcile_runs",
        },
    )
    .unwrap();
    for (idx, (name, state)) in [("run_command", "running"), ("edit_file", "completed")]
        .into_iter()
        .enumerate()
    {
        emit(
            lease.fencing_token,
            WorkerEvent::Tool {
                step_id: "step",
                name,
                state,
            },
        )
        .unwrap();
        let detail = f.detail();
        let events = detail["runs"][0]["workerEvents"].as_array().unwrap();
        assert_eq!(events.len(), idx + 2);
        assert_eq!(events[0]["preview"], "Inspecting reconcile_runs");
        assert_eq!(events[idx + 1]["name"], name);
        assert_eq!(events[idx + 1]["state"], state);
        assert_eq!(before["matter"]["revision"], detail["matter"]["revision"]);
        assert_eq!(before["activities"], detail["activities"]);
        let current = seq();
        assert_eq!(current, start + idx as i64 + 2);
        assert_eq!(current, seq());
    }
}

#[test]
fn reconcile_runs_records_previous_state_and_host_status_on_real_transition() {
    let f = Fixture::new();
    let store = &f.service.store;
    let initial = f.detail()["activities"].as_array().unwrap().len();
    store
        .acquire_worker_run_lease(&f.scope, &f.matter, &f.run, 0, now_ms())
        .unwrap();
    let plan = f.plan(&f.run);
    let plan_id = plan["planId"].as_str().unwrap();
    let first = f.detail();
    assert!(first["runs"][0].get("previousState").is_none());
    assert!(first["runs"][0].get("from").is_none());
    for phase in ["running", "verifying", "verifying"] {
        store
            .write(&f.scope, |tx| {
                let mut c = tx.worker_checkpoint(plan_id)?.unwrap();
                c.progress["phase"] = json!(phase);
                tx.checkpoint_worker(&f.run, &c)
            })
            .unwrap();
    }
    let detail = f.detail();
    assert_eq!(detail["runs"][0]["hostStatus"], "verifying");
    let mut events = detail["activities"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|v| v["kind"] == "status_changed" && v["payload"]["previousState"].is_string())
        .collect::<Vec<_>>();
    events.sort_by_key(|e| e["seq"].as_u64());
    assert_eq!(detail["activities"].as_array().unwrap().len(), initial + 2);
    assert_eq!(events.len(), 2);
    for (event, (from, to)) in events
        .iter()
        .zip([("queued", "running"), ("running", "verifying")])
    {
        let payload = &event["payload"];
        for k in ["previousState", "previousHostStatus", "from"] {
            assert_eq!(payload[k], from)
        }
        assert_eq!(payload["state"], "running");
        assert_eq!(payload["to"], to);
        assert_eq!(payload["hostStatus"], to);
    }
}

#[test]
fn migrated_legacy_settled_run_without_contract_or_plan_resumes_with_v10_contract_and_preserves_fences()
 {
    use peer_protocol::LocalAccessLevel;
    use rusqlite::params;
    use sha2::{Digest, Sha256};
    use std::process::Command;

    let init_git = |root: &Path| {
        for args in [
            &["init", "-q"][..],
            &["config", "user.email", "test@example.com"],
            &["config", "user.name", "Test"],
            &["commit", "--allow-empty", "-qm", "base"],
        ] {
            assert!(
                Command::new("git")
                    .current_dir(root)
                    .args(args)
                    .status()
                    .unwrap()
                    .success()
            );
        }
    };

    // Helper: create a fresh Matter and insert an exact `runs.sql`-migrated pre-ADR-161
    // historical run (`contract_json = '{}'`, `contract_digest = sha256('{}')`, `active_run_id = NULL`,
    // `status = 'in_progress'`, no goal-plan file, no `runs/<old>/meta.json`, optional spec artifact).
    let setup_migrated_legacy = |mode: &str,
                                 state: &str,
                                 with_spec: bool|
     -> (Fixture, String, String) {
        let f = Fixture::new();
        init_git(f.workspace.path());
        f.refresh_lease();
        let brief: Brief = serde_json::from_value(json!({
            "title": "Migrated Legacy Matter #58",
            "goal": "Resume migrated v9 task without losing governance.",
            "doneMeans": "Deliver verified result on a new v10 run."
        }))
        .unwrap();
        let created = f
            .service
            .create_user(&f.scope, "create-legacy-58", brief)
            .unwrap();
        let matter_id = created.receipt["matterId"].as_str().unwrap().to_owned();
        let legacy_session = "legacy-v9-session-58".to_owned();
        let legacy_run_id = format!(
            "{:x}",
            Sha256::digest(format!("legacy:{matter_id}:{legacy_session}").as_bytes())
        );
        let empty_digest = format!("{:x}", Sha256::digest(b"{}"));
        let started_at = now_ms() - 60_000;
        let ended_at: Option<i64> = (state == "settled").then(|| now_ms() - 30_000);
        let isolation = if mode == "write" { "worktree" } else { "none" };
        let delivery = if mode == "write" {
            "code_patch"
        } else {
            "research_report"
        };
        let db_path = f.home.path().join("project-runtime/matters.sqlite");
        let conn = rusqlite::Connection::open(&db_path).unwrap();
        conn.execute(
            "INSERT INTO matter_session_owners(scope,session_id,matter_id) VALUES(?1,?2,?3)",
            params![f.scope, legacy_session, matter_id],
        )
        .unwrap();
        conn.execute(
                "INSERT INTO matter_runs(run_id,scope,matter_id,brief_revision,session_id,epoch,attempt_no,execution_mode,isolation,delivery_contract,contract_json,contract_digest,state,started_at,ended_at)
                 VALUES(?1,?2,?3,1,?4,0,1,?5,?6,?7,'{}',?8,?9,?10,?11)",
                params![
                    legacy_run_id,
                    f.scope,
                    matter_id,
                    legacy_session,
                    mode,
                    isolation,
                    delivery,
                    empty_digest,
                    state,
                    started_at,
                    ended_at
                ],
            )
            .unwrap();
        conn.execute(
                "UPDATE matters
                 SET status='in_progress', active_run_id=NULL,
                     brief_json=json_set(brief_json, '$.status', 'in_progress', '$.activeRunId', null)
                 WHERE scope=?1 AND matter_id=?2",
                params![f.scope, matter_id],
            )
            .unwrap();
        drop(conn);
        if with_spec {
            let doc = f
                .service
                .store
                .read(&f.scope, |r| r.unwrap().get(&matter_id))
                .unwrap();
            let written = crate::matter::spec_files::publish_spec(
                f.home.path(),
                &f.scope,
                &doc,
                "Legacy spec body.",
            )
            .unwrap();
            f.service
                .register(&f.scope, &matter_id, "spec", "matter", 1, &written)
                .unwrap();
        }
        (f, matter_id, legacy_session)
    };

    // Case 1 (Positive - write #58): migrated settled write run without contract_json, plan,
    // meta.json, or spec artifact resumes into a real governed v10 worktree write run with an
    // immutable v10 ExecutionContract; subsequent deliveryContract downgrade stays blocked.
    {
        let (f, matter_id, legacy_session) = setup_migrated_legacy("write", "settled", false);
        let turn = f.retry_turn();
        let handoff = json!({
            "matterId": matter_id,
            "operationId": "resume-legacy-58-write",
            "brief": "Resume migrated #58 with a fresh governed v10 worktree write run."
        });
        let resumed = f
            .service
            .handoff_supervised(f.supervisor(), &turn, &handoff)
            .expect("migrated settled write run should resume cleanly");
        assert_eq!(resumed["ok"], true);
        let next_run = resumed["runId"].as_str().unwrap().to_owned();
        assert_ne!(next_run, legacy_session);

        let contract = f
            .service
            .store
            .read(&f.scope, |r| r.unwrap().execution_contract(&next_run))
            .unwrap()
            .expect("resumed run must persist a valid v10 ExecutionContract");
        assert_eq!(contract["execution_mode"], "write");
        assert_eq!(contract["read_only"], false);
        assert_eq!(contract["isolation"], "worktree");
        assert_eq!(contract["deliveryContract"], "code_patch");
        assert!(contract["target_repo"].is_string());
        assert!(contract["base_ref"].is_string());
        assert!(
            contract["grant_origin"]
                .as_str()
                .unwrap()
                .starts_with("dispatch:")
        );

        // Replay returns deduped receipt.
        f.refresh_lease();
        let replay = f
            .service
            .handoff_supervised(f.supervisor(), &turn, &handoff)
            .unwrap();
        assert_eq!(replay["deduped"], true);
        assert_eq!(replay["runId"], next_run);

        // Negative 2: once a real v10 ExecutionContract exists, downgrading deliveryContract is blocked.
        let downgrade = f.service.handoff_supervised(
            f.supervisor(),
            &turn,
            &json!({
                "matterId": matter_id,
                "operationId": "downgrade-after-resume",
                "brief": "Attempt to weaken frozen code_patch contract.",
                "deliveryContract": "research_report"
            }),
        );
        assert!(
            matches!(
                downgrade,
                Err(MatterError::Rejected("delivery_contract_frozen"))
            ),
            "expected delivery_contract_frozen, got {downgrade:?}"
        );
    }

    // Case 2 (Positive - read_only + Negative 3 - low-permission approval fence):
    // Migrated settled read_only run stays read_only by default, rejects upgradeToWrite under
    // RestrictedLocal / AskBeforeLocal, and allows plain read-only resume.
    {
        let (f, matter_id, _) = setup_migrated_legacy("read_only", "settled", true);
        let turn = f.retry_turn();

        // Low-permission fence: AskBeforeLocal & RestrictedLocal must reject upgradeToWrite.
        for (level, expected_code) in [
            (LocalAccessLevel::RestrictedLocal, "write_not_authorized"),
            (
                LocalAccessLevel::AskBeforeLocal,
                "independent_approval_required",
            ),
        ] {
            let policy = crate::verifier::delegated_access(f.home.path(), &f.scope).unwrap();
            peer_store::PolicyStore::new(f.home.path())
                .update_existing(&f.scope, policy.snapshot().unwrap().1, level, &now())
                .unwrap();
            let denied = f.service.handoff_supervised(
                f.supervisor(),
                &turn,
                &json!({
                    "matterId": matter_id,
                    "operationId": format!("upgrade-denied-{level:?}"),
                    "brief": "Try upgrading legacy read-only run under low permission.",
                    "upgradeToWrite": {"targetRepo": "."}
                }),
            );
            assert!(
                matches!(
                    denied,
                    Err(MatterError::Rejected(code)) if code == expected_code
                ),
                "expected {expected_code} under {level:?}, got {denied:?}"
            );
        }

        // Plain resume without upgradeToWrite preserves read_only_research / research_report.
        f.refresh_lease();
        let resumed_ro = f
            .service
            .handoff_supervised(
                f.supervisor(),
                &turn,
                &json!({
                    "matterId": matter_id,
                    "operationId": "resume-legacy-readonly",
                    "brief": "Continue read-only investigation on migrated matter."
                }),
            )
            .expect("migrated settled read_only run should resume in read_only mode");
        let ro_run = resumed_ro["runId"].as_str().unwrap();
        let ro_contract = f
            .service
            .store
            .read(&f.scope, |r| r.unwrap().execution_contract(ro_run))
            .unwrap()
            .unwrap();
        assert_eq!(ro_contract["read_only"], true);
        assert_eq!(ro_contract["execution_mode"], "read_only_research");
        assert_eq!(ro_contract["deliveryContract"], "research_report");
    }

    // Case 3 (Negative 3b): RestrictedLocal rejects resuming a migrated write run as write.
    {
        let (f, matter_id, _) = setup_migrated_legacy("write", "settled", true);
        let policy = crate::verifier::delegated_access(f.home.path(), &f.scope).unwrap();
        peer_store::PolicyStore::new(f.home.path())
            .update_existing(
                &f.scope,
                policy.snapshot().unwrap().1,
                LocalAccessLevel::RestrictedLocal,
                &now(),
            )
            .unwrap();
        let refused = f.service.handoff_supervised(
            f.supervisor(),
            &f.retry_turn(),
            &json!({
                "matterId": matter_id,
                "operationId": "resume-write-restricted",
                "brief": "Must not resume write run under RestrictedLocal."
            }),
        );
        assert!(
            matches!(refused, Err(MatterError::Rejected("write_not_authorized"))),
            "expected write_not_authorized, got {refused:?}"
        );
    }

    // Case 4 (Negative 1): Unknown outcome (`effect_unknown`) on a migrated run with missing
    // contract_json and missing plan MUST still be rejected with HANDOFF_BLOCKED_UNKNOWN_OUTCOME.
    {
        let (f, matter_id, _) = setup_migrated_legacy("write", "effect_unknown", true);
        let refused = f.service.handoff_supervised(
            f.supervisor(),
            &f.retry_turn(),
            &json!({
                "matterId": matter_id,
                "operationId": "resume-legacy-unknown",
                "brief": "Must never bypass unknown outcome fence."
            }),
        );
        assert!(
            matches!(
                refused,
                Err(MatterError::Rejected("HANDOFF_BLOCKED_UNKNOWN_OUTCOME"))
            ),
            "expected HANDOFF_BLOCKED_UNKNOWN_OUTCOME, got {refused:?}"
        );
    }
}

#[test]
fn t3_handoff_preserves_worktree_lineage_when_main_head_advances_and_rejects_dirty() {
    use std::{path::PathBuf, process::Command};
    let git = |dir: &Path, args: &[&str]| {
        let out = Command::new("git")
            .current_dir(dir)
            .args(args)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "git {:?} failed: {}",
            args,
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).trim().to_owned()
    };

    let f = Fixture::new();
    let policy = crate::verifier::delegated_access(f.home.path(), &f.scope).unwrap();
    peer_store::PolicyStore::new(f.home.path())
        .update_existing(
            &f.scope,
            policy.snapshot().unwrap().1,
            peer_protocol::LocalAccessLevel::FullLocal,
            &now(),
        )
        .unwrap();

    // 1. Initialize real Git repo with base commit C_old.
    git(f.workspace.path(), &["init", "-q"]);
    std::fs::write(f.workspace.path().join("base.txt"), "base-v1\n").unwrap();
    git(f.workspace.path(), &["add", "base.txt"]);
    git(
        f.workspace.path(),
        &[
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.org",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "-qm",
            "base commit",
        ],
    );
    let c_old = git(f.workspace.path(), &["rev-parse", "HEAD"]);

    // 2. Dispatch worktree write Run 1 (freezes ExecutionContract.base_ref = C_old).
    f.refresh_lease();
    let turn = f.retry_turn();
    let opened = f
        .service
        .dispatch_supervised(
            f.supervisor(),
            &turn,
            &json!({
                "operationId": "t3-dispatch-worktree",
                "title": "T3 Worktree Handoff",
                "goal": "Preserve prior worktree commits across main HEAD advance",
                "doneMeans": "Worker commit survives handoff",
                "deliveryContract": "code_patch",
                "isolation": "worktree",
                "targetRepo": ".",
                "specBody": "Write worker_work.txt in isolated worktree."
            }),
        )
        .unwrap();
    let matter_id = opened["matterId"].as_str().unwrap().to_owned();
    let run1 = opened["runId"].as_str().unwrap().to_owned();
    let plan1 = f.plan(&run1);
    let wt1 = PathBuf::from(
        plan1["deliveryBinding"]["worktreePath"]
            .as_str()
            .expect("worktree prepared"),
    );
    assert_eq!(plan1["deliveryBinding"]["baselineCommit"], c_old);

    // 3. Worker commits worker_work.txt in Run 1's worktree (C_1).
    std::fs::write(wt1.join("worker_work.txt"), "preserved-from-run-1\n").unwrap();
    git(&wt1, &["add", "worker_work.txt"]);
    git(
        &wt1,
        &[
            "-c",
            "user.name=Worker",
            "-c",
            "user.email=worker@example.org",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "-qm",
            "run 1 progress",
        ],
    );
    let c_tip = git(&wt1, &["rev-parse", "HEAD"]);
    assert_ne!(c_tip, c_old);

    // 4. Advance main repo HEAD with a new commit C_new while task is waiting.
    std::fs::write(
        f.workspace.path().join("main_advanced.txt"),
        "new-main-commit\n",
    )
    .unwrap();
    git(f.workspace.path(), &["add", "main_advanced.txt"]);
    git(
        f.workspace.path(),
        &[
            "-c",
            "user.name=Owner",
            "-c",
            "user.email=owner@example.org",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "-qm",
            "main advanced during decision wait",
        ],
    );
    let c_new = git(f.workspace.path(), &["rev-parse", "HEAD"]);
    assert_ne!(c_new, c_old);

    // 5. Negative T6: uncommitted dirty file in Run 1 worktree MUST be rejected (never silently lost),
    // and MUST NOT leave pendingHandoff wedged in handoff_conflict for the next retry.
    f.refresh_lease();
    std::fs::write(wt1.join("uncommitted.txt"), "dirty-unsaved-edit\n").unwrap();
    let dirty_err = f.service.handoff_supervised(
        f.supervisor(),
        &turn,
        &json!({
            "matterId": matter_id,
            "operationId": "t3-handoff-dirty",
            "brief": "Must refuse dirty uncommitted worktree."
        }),
    );
    assert!(
        matches!(
            dirty_err,
            Err(MatterError::Rejected("HANDOFF_BLOCKED_WORKTREE_UNSETTLED"))
        ),
        "expected HANDOFF_BLOCKED_WORKTREE_UNSETTLED, got {dirty_err:?}"
    );
    std::fs::remove_file(wt1.join("uncommitted.txt")).unwrap();

    // 6. Clean handoff with a brand-new operationId MUST succeed despite main HEAD advancing to C_new!
    f.refresh_lease();
    let handed = f
        .service
        .handoff_supervised(
            f.supervisor(),
            &turn,
            &json!({
                "matterId": matter_id,
                "operationId": "t3-handoff-clean",
                "brief": "Continue on top of prior worktree progress after main HEAD advanced."
            }),
        )
        .expect("handoff must succeed without base_changed or handoff_conflict");
    let run2 = handed["runId"].as_str().unwrap();
    assert_ne!(run2, run1);

    let plan2 = f.plan(run2);
    let binding2 = &plan2["deliveryBinding"];
    let wt2 = PathBuf::from(binding2["worktreePath"].as_str().expect("run 2 worktree"));
    // Prior worktree committed file is preserved intact in Run 2's worktree!
    assert_eq!(
        std::fs::read_to_string(wt2.join("worker_work.txt"))
            .unwrap()
            .replace("\r\n", "\n"),
        "preserved-from-run-1\n"
    );
    assert_eq!(git(&wt2, &["rev-parse", "HEAD"]), c_tip);
    // Strict ADR 161 D4 compliance: frozen contract base_ref == binding.baselineCommit == C_old.
    let contract2 = f
        .service
        .store
        .read(&f.scope, |r| r.unwrap().execution_contract(run2))
        .unwrap()
        .unwrap();
    assert_eq!(contract2["base_ref"], c_old);
    assert_eq!(binding2["baselineCommit"], c_old);
    assert_eq!(binding2["baseSha"], c_old);
    // Verification gate & full diff include Run 1's committed file relative to C_old!
    assert_eq!(
        crate::worktree::candidate_gate_head(binding2).as_deref(),
        Ok(c_tip.as_str())
    );
    let rev2 = crate::worktree::candidate_worktree_revision(binding2).unwrap();
    let diff2 = crate::worktree::matter_worktree_diff(binding2, &rev2).unwrap();
    assert!(diff2.contains("worker_work.txt"), "{diff2}");

    // 7. Read-only / in-place handoff also succeeds after main HEAD advances (no base_changed).
    f.refresh_lease();
    let ro_opened = f
        .service
        .dispatch_supervised(
            f.supervisor(),
            &turn,
            &json!({
                "operationId": "t3-ro-dispatch",
                "title": "T3 Read-Only Research",
                "goal": "Read peer-knowledge after permission grant",
                "doneMeans": "Report returned",
                "deliveryContract": "research_report",
                "isolation": "read_only",
                "specBody": "Inspect docs."
            }),
        )
        .unwrap();
    let ro_matter = ro_opened["matterId"].as_str().unwrap().to_owned();
    std::fs::write(f.workspace.path().join("main_advanced_2.txt"), "v2\n").unwrap();
    git(f.workspace.path(), &["add", "main_advanced_2.txt"]);
    git(
        f.workspace.path(),
        &[
            "-c",
            "user.name=Owner",
            "-c",
            "user.email=owner@example.org",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "-qm",
            "main advanced again",
        ],
    );
    f.refresh_lease();
    let ro_handoff = f
        .service
        .handoff_supervised(
            f.supervisor(),
            &turn,
            &json!({
                "matterId": ro_matter,
                "operationId": "t3-ro-handoff",
                "brief": "Continue research after main HEAD advanced."
            }),
        )
        .expect("read-only handoff must not fail with base_changed");
    assert_ne!(ro_handoff["runId"], ro_opened["runId"]);

    // 8. Negative T6: illegal privilege escalation without approval is still rejected.
    f.refresh_lease();
    let policy_snap = crate::verifier::delegated_access(f.home.path(), &f.scope).unwrap();
    peer_store::PolicyStore::new(f.home.path())
        .update_existing(
            &f.scope,
            policy_snap.snapshot().unwrap().1,
            peer_protocol::LocalAccessLevel::AskBeforeLocal,
            &now(),
        )
        .unwrap();
    let escal_err = f.service.handoff_supervised(
        f.supervisor(),
        &turn,
        &json!({
            "matterId": ro_matter,
            "operationId": "t3-illegal-escalation",
            "brief": "Escalate to write without owner approval.",
            "upgradeToWrite": {"targetRepo": "."}
        }),
    );
    assert!(
        matches!(
            escal_err,
            Err(MatterError::Rejected("independent_approval_required"))
        ),
        "expected independent_approval_required, got {escal_err:?}"
    );
}

#[test]
fn fixture_refresh_lease_renews_own_expired_lease_and_never_bypasses_fences() {
    let open_db = |f: &Fixture| {
        rusqlite::Connection::open(f.home.path().join(peer_store::matter::MATTER_DATABASE)).unwrap()
    };

    // 1. Reproduce the exact Windows CI failure (`workspace_writer.lease_until` expiring
    //    on our own held lease after >15s of `git` subprocesses):
    //    - Raw `dispatch_supervised` and `handoff_supervised` MUST fail closed with
    //      `MatterError::Store(MatterStoreError::Unavailable)` (from `v10::Error::Fenced`).
    //    - `Fixture::try_refresh_lease` MUST renew our own held lease, after which both
    //      `dispatch_supervised` and `handoff_supervised` succeed cleanly.
    {
        let f = Fixture::new();
        let turn = f.retry_turn();
        let db = open_db(&f);
        db.execute(
            "UPDATE workspace_writer SET lease_until = 1 WHERE workspace_id = ?",
            [&f.scope],
        )
        .unwrap();
        drop(db);

        let raw_dispatch = f.service.dispatch_supervised(
            f.supervisor(),
            &turn,
            &json!({
                "operationId": "fenced-dispatch",
                "title": "Fenced Dispatch",
                "goal": "Confirm expired lease fails closed",
                "doneMeans": "Fence blocks write",
                "deliveryContract": "research_report",
                "isolation": "read_only",
                "specBody": "Expired writer lease must fence."
            }),
        );
        assert!(
            matches!(
                raw_dispatch,
                Err(MatterError::Store(MatterStoreError::Unavailable))
            ),
            "expired own lease must fail closed on dispatch_supervised: {raw_dispatch:?}"
        );

        let raw_handoff = f.service.handoff_supervised(
            f.supervisor(),
            &turn,
            &json!({
                "matterId": f.matter,
                "operationId": "fenced-handoff",
                "brief": "Expired writer lease must fence."
            }),
        );
        assert!(
            matches!(
                raw_handoff,
                Err(MatterError::Store(MatterStoreError::Unavailable))
            ),
            "expired own lease must fail closed on handoff_supervised: {raw_handoff:?}"
        );

        f.try_refresh_lease()
            .expect("refreshing own still-held lease must succeed");

        let ok_dispatch = f
            .service
            .dispatch_supervised(
                f.supervisor(),
                &turn,
                &json!({
                    "operationId": "refreshed-dispatch",
                    "title": "Refreshed Dispatch",
                    "goal": "Confirm refreshed lease succeeds",
                    "doneMeans": "Dispatch succeeds",
                    "deliveryContract": "research_report",
                    "isolation": "read_only",
                    "specBody": "Refreshed writer lease succeeds."
                }),
            )
            .expect("dispatch_supervised must succeed after refreshing own lease");
        let ok_handoff = f
            .service
            .handoff_supervised(
                f.supervisor(),
                &turn,
                &json!({
                    "matterId": ok_dispatch["matterId"],
                    "operationId": "refreshed-handoff",
                    "brief": "Refreshed writer lease allows handoff."
                }),
            )
            .expect("handoff_supervised must succeed after refreshing own lease");
        assert_ne!(ok_handoff["runId"], ok_dispatch["runId"]);
    }

    // 2. Competing active writer (`owner = 'other-host'`, `lease_until > now`):
    //    `try_refresh_lease` MUST fail closed (`LEASE_REQUIRED`) and preserve the fence.
    {
        let f = Fixture::new();
        let far_future = now_ms() + 60_000;
        let db = open_db(&f);
        db.execute(
            "UPDATE workspace_writer SET owner = 'other-host', lease_until = ?1 WHERE workspace_id = ?2",
            rusqlite::params![far_future, &f.scope],
        )
        .unwrap();
        drop(db);

        let err = f.try_refresh_lease().unwrap_err();
        assert_eq!(err.code, "LEASE_REQUIRED");
        let k = peer_store::matter::v10::MatterKernelV10::open_live(f.home.path()).unwrap();
        assert_eq!(
            k.workspace_writer_state(&f.scope).unwrap().unwrap().owner,
            "other-host"
        );
        let fenced = f.service.handoff_supervised(
            f.supervisor(),
            &f.retry_turn(),
            &json!({
                "matterId": f.matter,
                "operationId": "other-owner-active-handoff",
                "brief": "Must remain fenced."
            }),
        );
        assert!(
            matches!(
                fenced,
                Err(MatterError::Store(MatterStoreError::Unavailable))
            ),
            "competing active writer must stay fenced: {fenced:?}"
        );
    }

    // 3. Competing expired writer (`owner = 'other-host'`, `lease_until = 1`):
    //    `try_refresh_lease` MUST still fail closed and never steal another owner's row.
    {
        let f = Fixture::new();
        let db = open_db(&f);
        db.execute(
            "UPDATE workspace_writer SET owner = 'other-host', lease_until = 1 WHERE workspace_id = ?",
            [&f.scope],
        )
        .unwrap();
        drop(db);

        let err = f.try_refresh_lease().unwrap_err();
        assert_eq!(err.code, "LEASE_REQUIRED");
        let k = peer_store::matter::v10::MatterKernelV10::open_live(f.home.path()).unwrap();
        assert_eq!(
            k.workspace_writer_state(&f.scope).unwrap().unwrap().owner,
            "other-host"
        );
    }

    // 4. Paused workspace (`mode = 'paused'`):
    //    `try_refresh_lease` MUST fail closed and never bypass paused mode.
    {
        let f = Fixture::new();
        let db = open_db(&f);
        db.execute(
            "UPDATE workspace_writer SET mode = 'paused' WHERE workspace_id = ?",
            [&f.scope],
        )
        .unwrap();
        drop(db);

        let err = f.try_refresh_lease().unwrap_err();
        assert_eq!(err.code, "LEASE_REQUIRED");
        let k = peer_store::matter::v10::MatterKernelV10::open_live(f.home.path()).unwrap();
        assert_eq!(
            k.workspace_writer_state(&f.scope).unwrap().unwrap().mode,
            peer_store::matter::v10::WorkspaceMode::Paused
        );
    }

    // 5. Released / unheld host lease:
    //    `try_refresh_lease` MUST fail closed without silently re-acquiring the lease.
    {
        let f = Fixture::new();
        f.host.release_lease(&f.scope).unwrap();
        assert!(!f.host.holds_lease(&f.scope));

        let err = f.try_refresh_lease().unwrap_err();
        assert_eq!(err.code, "LEASE_REQUIRED");
        assert!(
            !f.host.holds_lease(&f.scope),
            "try_refresh_lease must never silently re-acquire a released lease"
        );
    }
}

#[test]
fn presentation_reflects_resuming_and_blocked_gate_continuation() {
    use crate::vnext::projection::{MatterPresentationInput, build_matter_presentation};
    use peer_protocol::projection::{
        MatterPresentationPhase as Phase, MatterPresentationTone as Tone,
        PresentationActionKind as Kind,
    };

    let resuming = build_matter_presentation(&MatterPresentationInput {
        matter_id: "m-61".into(),
        number: 61,
        matter_status: "waiting".into(),
        run_state: Some("waiting".into()),
        gate_continuation_state: Some("pending".into()),
        ..Default::default()
    });
    assert_eq!(resuming.phase, Phase::Running);
    assert_eq!(resuming.tone, Tone::Active);
    assert_eq!(resuming.badge_label.zh, "推进中");

    let resuming_answer = build_matter_presentation(&MatterPresentationInput {
        matter_id: "m-61".into(),
        number: 61,
        matter_status: "waiting".into(),
        run_state: Some("waiting".into()),
        resuming_after_decision: true,
        ..Default::default()
    });
    assert_eq!(resuming_answer.phase, Phase::Running);
    assert_eq!(resuming_answer.tone, Tone::Active);
    assert_eq!(resuming_answer.badge_label.zh, "推进中");

    let blocked = build_matter_presentation(&MatterPresentationInput {
        matter_id: "m-61".into(),
        number: 61,
        matter_status: "waiting".into(),
        run_state: Some("waiting".into()),
        gate_continuation_state: Some("unknown".into()),
        ..Default::default()
    });
    assert_eq!(blocked.phase, Phase::Failed);
    assert_eq!(blocked.tone, Tone::Danger);
    assert_eq!(blocked.badge_label.zh, "续跑受阻");
    assert!(blocked.actions.iter().any(|a| a.kind == Kind::RerunMatter));
    assert!(blocked.actions.iter().any(|a| a.kind == Kind::CloseMatter));
}

#[test]
fn report_content_progress_still_stops_after_six() {
    let f = Fixture::new();
    for i in 1..=6 {
        assert!(f.revise(&format!("report-{i}"), "parent_bot")["circuitBreakerTripped"].is_null());
        let w = MatterFiles::new(f.home.path())
            .write_run_report(&f.matter, &f.run, i, &format!("verified directory {i}"))
            .unwrap();
        f.service
            .register(&f.scope, &f.matter, "report", &f.run, i as i64, &w)
            .unwrap();
    }
    let end = f.revise("limit", "parent_bot");
    assert_eq!(end["noProgressStreak"], 0);
    assert_eq!(end["autonomousStreak"], 6);
}

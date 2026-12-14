use super::*;
use crate::{NativeProjectHost, SessionSupervisor};
use peer_store::ConversationStore;
use tempfile::TempDir;

struct Fixture {
    host: NativeProjectHost,
    home: TempDir,
    workspace: TempDir,
    service: MatterService,
    scope: String,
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
                "specBody":"The specification is available here.", "isolation":"none"}),
            )
            .unwrap();
        Self {
            host,
            home,
            workspace,
            service,
            scope,
            parent,
            matter: opened["matterId"].as_str().unwrap().to_owned(),
            run: opened["runId"].as_str().unwrap().to_owned(),
        }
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

    fn waiting(&self, run: &str) {
        let mut plan = self.plan(run);
        plan["delegationOrigin"]["phase"] = json!("waiting_agent");
        plan["runner"]["status"] = json!("blocked");
        plan["runner"]["blockedReason"] = json!("waiting_parent_agent");
        self.supervisor().save_plan_json(&plan).unwrap();
        self.pump();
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

    let op = Operation {
        scope: &fixture.scope,
        id: "fresh-dispatch",
        actor: Actor::Host,
        memory_refs: &[],
    };
    let mut turn = crate::provider::TurnExecutionState {
        workspace_id: fixture.scope.clone(),
        workspace_path: fixture.workspace.path().to_owned(),
        conversation_id: fixture.parent.clone(),
        current_input_anchors: vec!["redispatch-input".to_owned()],
        ..Default::default()
    };
    let result = fixture.service.dispatch_run(
        fixture.supervisor(), &mut turn, &op, &fixture.matter,
        current_versions(&fixture.document()),
        parse(json!({"executionMode":"write", "instruction":"Verify the replacement.", "isolation":"none"})).unwrap(),
    ).unwrap();
    let run = &result.receipt["run"]["sessionId"];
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
    let plan = fixture.plan(run);
    assert_eq!(plan["delegationOrigin"]["phase"], "queued");
    assert_eq!(plan["delegationOrigin"]["pendingSteerSeq"], 1);
    let messages = ConversationStore::new(fixture.home.path())
        .read_committed(run, None, 64 * 1024)
        .unwrap()
        .history
        .messages;
    assert_eq!(
        messages
            .iter()
            .filter(|message| message["kind"] == "user_correction"
                && message["content"]
                    .as_str()
                    .unwrap()
                    .contains("Cover the empty input."))
            .count(),
        1
    );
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
    assert_eq!(fixture.plan(run)["delegationOrigin"]["pendingSteerSeq"], 2);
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
    use peer_store::{NewConversation, NewConversationExecution};

    let at = "2026-12-11T00:00:00.000Z";
    let store = fixture.host.conversations();
    let mut plan = fixture.plan(run);
    let worker = store
        .create(
            &NewConversation {
                title: "Resumable worker",
                workspace_path: plan["targetWorkspacePath"]
                    .as_str()
                    .or_else(|| plan["originWorkspacePath"].as_str()),
                mode: "chat",
                created_at: at,
            },
            None,
        )
        .unwrap();
    let worker_id = worker["id"].as_str().unwrap().to_owned();
    let history = store.read_committed(&worker_id, None, 1024 * 1024).unwrap();
    let owner = NativeProcessRecorder {
        boot_id: "test-boot".into(),
        pid: std::process::id(),
        pid_start: "test-start".into(),
        host_id: "test-host".into(),
        acquired_at: at.into(),
    };
    let (mut token, _) = store
        .claim_conversation_execution(
            &history,
            &NewConversationExecution {
                stream_id: "worker-stream",
                engine: "peer-native",
                owner: &owner,
                attribution: &json!({
                    "id":"worker-stream", "streamId":"worker-stream", "at":at,
                    "modelProviderId":"test::test", "model":"test", "role":"chat",
                    "runId":plan["planId"], "attemptId":"attempt-0",
                    "runtimeKind":"peer", "runtimeInstanceId":"peer-builtin", "source":"peer_provider",
                }),
                selected_model: None,
                at,
            },
            None,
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
    plan["status"] = json!("completed");
    plan["delegationOrigin"]["phase"] = json!("result_ready");
    plan["runner"]["status"] = json!("completed");
    plan["runner"]["blockedReason"] = Value::Null;
    fixture.supervisor().save_plan_json(&plan).unwrap();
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
fn handoff_supervised_settles_unsettled_prior_runs_and_admits_promotion() {
    for mode in ["queued", "running", "waiting", "multi_epoch_unsettled"] {
        let fixture = Fixture::new();
        fixture.host.ensure_lease(&fixture.scope).unwrap();
        // Acquire the epoch-0 worker lease while epoch 0 is queued (before transitioning to waiting
        // or linking a later epoch), matching the real runtime admission lifecycle.
        let lease_epoch = 0;
        fixture
            .service
            .store
            .acquire_worker_run_lease(
                &fixture.scope,
                &fixture.matter,
                &fixture.run,
                lease_epoch,
                now_ms(),
            )
            .unwrap();
        match mode {
            "queued" => {}
            "running" => {
                let mut plan = fixture.plan(&fixture.run);
                plan["status"] = json!("executing");
                plan["delegationOrigin"]["phase"] = json!("running");
                plan["runner"]["status"] = json!("running");
                fixture.supervisor().save_plan_json(&plan).unwrap();
                fixture
                    .service
                    .with_doc(&fixture.scope, &fixture.matter, |tx, _| {
                        let mut prior = tx.run(&fixture.matter, &fixture.run, 0)?;
                        prior["state"] = json!("running");
                        prior["hostStatus"] = json!("running");
                        tx.link_run(&fixture.matter, &fixture.run, 0, &prior)?;
                        Ok(())
                    })
                    .unwrap();
            }
            "waiting" => {
                let _ = fixture.question("waiting-before-handoff");
                fixture.waiting(&fixture.run);
            }
            "multi_epoch_unsettled" => {
                // Reproduce the Matter #17 state: epoch 0 remained unsettled while epoch 1 was queued.
                fixture
                    .service
                    .with_doc(&fixture.scope, &fixture.matter, |tx, _| {
                        let mut epoch0 = tx.run(&fixture.matter, &fixture.run, 0)?;
                        epoch0["state"] = json!("running");
                        epoch0["hostStatus"] = json!("running");
                        tx.link_run(&fixture.matter, &fixture.run, 0, &epoch0)?;
                        let mut epoch1 = epoch0.clone();
                        epoch1["followUpEpoch"] = json!(1);
                        epoch1["state"] = json!("queued");
                        epoch1["hostStatus"] = json!("queued");
                        tx.link_run(&fixture.matter, &fixture.run, 1, &epoch1)?;
                        Ok(())
                    })
                    .unwrap();
                let mut plan = fixture.plan(&fixture.run);
                plan["delegationOrigin"]["followUpEpoch"] = json!(1);
                plan["delegationOrigin"]["phase"] = json!("queued");
                fixture.supervisor().save_plan_json(&plan).unwrap();
            }
            _ => unreachable!(),
        }
        assert_eq!(
            run_lease_state(
                fixture.home.path(),
                &fixture.matter,
                &fixture.run,
                lease_epoch
            )
            .as_deref(),
            Some("active"),
            "{mode}"
        );

        let handed = fixture.handoff();
        let next_run = handed["runId"].as_str().unwrap().to_owned();
        assert_ne!(next_run, fixture.run, "{mode}");

        // Without calling pump(), all prior epochs of the old run must already be settled in SQLite.
        let expected_prior_epochs: &[u64] = if mode == "multi_epoch_unsettled" {
            &[0, 1]
        } else {
            &[0]
        };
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
            run_lease_state(
                fixture.home.path(),
                &fixture.matter,
                &fixture.run,
                lease_epoch
            )
            .as_deref(),
            Some("released"),
            "{mode}"
        );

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
fn handoff_supervised_rejects_unknown_sqlite_run_without_cancelling() {
    for mode in ["sqlite_unknown", "meta_unknown"] {
        let fixture = Fixture::new();
        fixture.host.ensure_lease(&fixture.scope).unwrap();
        if mode == "sqlite_unknown" {
            fixture
                .service
                .with_doc(&fixture.scope, &fixture.matter, |tx, _| {
                    let mut prior = tx.run(&fixture.matter, &fixture.run, 0)?;
                    prior["state"] = json!("unknown");
                    prior["hostStatus"] = json!("interrupted");
                    tx.link_run(&fixture.matter, &fixture.run, 0, &prior)?;
                    Ok(())
                })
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
fn deliver_run_message_without_wait_event_settles_prior_epoch_and_admits_promotion() {
    // 1. revision_request without matterWaitEventId advancing epoch 0 -> 1 in place.
    {
        let fixture = Fixture::new();
        fixture.host.ensure_lease(&fixture.scope).unwrap();
        seed_resumable_worker_checkpoint(&fixture, &fixture.run);
        fixture
            .service
            .store
            .acquire_worker_run_lease(&fixture.scope, &fixture.matter, &fixture.run, 0, now_ms())
            .unwrap();
        assert!(fixture.plan(&fixture.run)["delegationOrigin"]["matterWaitEventId"].is_null());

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
        assert_eq!(updated["delegationOrigin"]["phase"], "queued");

        fixture
            .service
            .read(&fixture.scope, |read| {
                let read = read.unwrap();
                let prior = read.run(&fixture.matter, &fixture.run, 0)?;
                assert_eq!(prior["state"], "settled", "{prior}");
                assert_eq!(prior["hostStatus"], "result_ready", "{prior}");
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
        fixture.host.ensure_lease(&fixture.scope).unwrap();
        let question = fixture.question("question-before-complete");
        seed_resumable_worker_checkpoint(&fixture, &fixture.run);
        fixture
            .service
            .with_doc(&fixture.scope, &fixture.matter, |tx, _| {
                let mut prior = tx.run(&fixture.matter, &fixture.run, 0)?;
                prior["state"] = json!("running");
                prior["hostStatus"] = json!("result_ready");
                tx.link_run(&fixture.matter, &fixture.run, 0, &prior)?;
                Ok(())
            })
            .unwrap();
        fixture
            .service
            .store
            .acquire_worker_run_lease(&fixture.scope, &fixture.matter, &fixture.run, 0, now_ms())
            .unwrap();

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
        fixture.host.ensure_lease(&fixture.scope).unwrap();
        let mut plan = fixture.plan(&fixture.run);
        plan["status"] = json!("completed");
        plan["delegationOrigin"]["phase"] = json!("result_ready");
        plan["runner"]["status"] = json!("completed");
        fixture.supervisor().save_plan_json(&plan).unwrap();
        fixture
            .service
            .store
            .acquire_worker_run_lease(&fixture.scope, &fixture.matter, &fixture.run, 0, now_ms())
            .unwrap();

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
        fixture.host.ensure_lease(&fixture.scope).unwrap();
        seed_resumable_worker_checkpoint(&fixture, &fixture.run);
        fixture
            .service
            .with_doc(&fixture.scope, &fixture.matter, |tx, _| {
                let mut prior = tx.run(&fixture.matter, &fixture.run, 0)?;
                prior["state"] = json!("unknown");
                prior["hostStatus"] = json!("interrupted");
                tx.link_run(&fixture.matter, &fixture.run, 0, &prior)?;
                Ok(())
            })
            .unwrap();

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
    let request = |op: &str, mode: &str| json!({"operationId":op,"title":"Review","goal":"Inspect the task","doneMeans":"Review complete","specBody":"Inspect the task.","isolation":mode});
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

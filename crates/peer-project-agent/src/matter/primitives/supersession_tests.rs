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

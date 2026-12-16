use super::*;
use crate::{
    NativeProjectHost,
    matter::{LiveDispatch, MatterService},
};
use peer_store::matter::{MatterStore, MatterStoreResult, MatterVersions};

pub(crate) struct Fixture {
    pub(crate) host: NativeProjectHost,
    home: tempfile::TempDir,
    _workspace: tempfile::TempDir,
    pub(crate) scope: String,
    pub(crate) id: String,
    plan: Value,
}

impl Fixture {
    pub(crate) fn new() -> Self {
        let home = tempfile::tempdir().unwrap();
        let workspace = tempfile::tempdir().unwrap();
        let host = NativeProjectHost::new(home.path(), "test", Some(1)).unwrap();
        let (entry, profile) = host.bind_workspace(workspace.path(), None).unwrap();
        let scope = entry.workspace_id;
        host.ensure_lease(&scope).unwrap();
        let result=MatterService::new(home.path()).dispatch_supervised(host.supervisor(),&LiveDispatch{
            scope:&scope,workspace:workspace.path(),conversation_id:profile.agent_conversation_id.as_deref().unwrap(),anchors:&["input".into()],holds_lease:true
        },&json!({"operationId":"dispatch","title":"Check","goal":"Verify work","doneMeans":"Verified","deliveryContract":"research_report","specBody":"Check work","isolation":"none"})).unwrap();
        let id = result["matterId"].as_str().unwrap().to_owned();
        let mut plan = host
            .supervisor()
            .find_plan_by_session(&scope, result["runId"].as_str().unwrap())
            .unwrap();
        plan["delegationOrigin"]["workerConversationId"] = json!("worker");
        plan["delegationOrigin"]["phase"] = json!("running");
        plan["runner"] = json!({"status":"blocked","blockedReason":"waiting_parent_agent"});
        plan["status"] = json!("executing");
        host.supervisor().save_plan_json(&plan).unwrap();
        Self {
            host,
            home,
            _workspace: workspace,
            scope,
            id,
            plan,
        }
    }

    fn commit(&self, command: Command) -> Value {
        let mut tx = transaction(binding(&self.plan, None).unwrap(), command);
        tx.now_ms = 100;
        self.host
            .coordination()
            .commit_parent_coordination(tx)
            .unwrap()
    }
    pub(crate) fn ask(&self) -> Value {
        self.commit(Command::Question {
            call_id: "ask".into(),
            legacy_request_id: None,
            checkpoint_ref: "checkpoint".into(),
            payload: validate_parent_question(json!({"question":"Which path?"})).unwrap(),
            max_rounds: 6,
            answer_observed_without_progress: false,
        })
    }
    fn due(&self, at: i64) -> bool {
        self.host
            .supervisor()
            .has_due_coordination_wakes(&self.scope, at)
    }
    fn prepare(&self, at: i64) -> Vec<Value> {
        self.host
            .supervisor()
            .prepare_coordination_wakes(&self.scope, at)
            .unwrap()
    }
    fn meta(&self) -> Option<Value> {
        self.host
            .conversations()
            .read_metadata(&self.id)
            .unwrap()
            .metadata
    }
}

#[test]
fn missing_thread_retries_local_index_failure_without_consuming_a_question() {
    let f = Fixture::new();
    f.ask();
    assert!(!f.due(99));
    assert!(f.due(100));
    assert!(f.meta().is_none());
    let journal =
        || f.host.coordination().read_state(&f.scope).unwrap()["parentCoordination"].clone();
    let original = journal();
    let lock = f.home.path().join("conversations/index.jsonl.lock");
    fs::write(&lock, "unavailable").unwrap();
    assert!(f.prepare(100).is_empty());
    fs::remove_file(lock).unwrap();
    assert!(!f.due(15_099));
    assert!(f.meta().is_none());
    assert_eq!(journal(), original);
    assert!(f.due(15_100));
    std::thread::scope(|scope| {
        let first = scope.spawn(|| f.prepare(15_100));
        let second = f.prepare(15_100);
        assert_eq!(second.len(), 1);
        assert_eq!(first.join().unwrap(), second);
    });
    assert_eq!(f.meta().unwrap()["role"], "matter_thread");
    assert_eq!(journal(), original);
}

#[test]
fn missing_thread_requires_current_authorized_plan_and_matching_target() {
    for (key, value) in [
        ("followUpEpoch", json!(1)),
        ("goalRevision", json!(1)),
        ("executionGeneration", json!("old")),
        ("cancellation", json!({})),
        ("supersededBy", json!("new")),
        ("parentConversationId", json!("foreign")),
        ("matterThreadConversationId", json!("arbitrary")),
    ] {
        let mut f = Fixture::new();
        if matches!(key, "matterThreadConversationId" | "parentConversationId") {
            f.plan["delegationOrigin"][key] = value.clone();
            f.host.supervisor().save_plan_json(&f.plan).unwrap();
        }
        f.ask();
        f.plan["delegationOrigin"][key] = value;
        f.host.supervisor().save_plan_json(&f.plan).unwrap();
        assert!(!f.due(100), "{key}");
        assert!(f.prepare(100).is_empty());
        assert!(f.meta().is_none());
        assert!(
            f.host
                .conversations()
                .read_metadata("arbitrary")
                .unwrap()
                .metadata
                .is_none()
        );
    }
}

#[test]
fn existing_thread_rejects_foreign_role_workspace_and_parent() {
    let f = Fixture::new();
    f.ask();
    assert_eq!(f.prepare(100).len(), 1);
    let original = f.meta().unwrap();
    for (key, value) in [
        ("role", "work_session"),
        ("parentConversationId", "foreign"),
        ("workspaceId", "foreign"),
    ] {
        f.host
            .conversations()
            .fixture_edit_metadata(&f.id, |row| {
                *row = original.clone();
                row[key] = json!(value);
            })
            .unwrap();
        assert!(!f.due(100), "{key}");
        assert!(f.prepare(100).is_empty());
        assert_eq!(f.meta().unwrap()[key], value);
    }
}

#[test]
fn cancellation_or_answer_after_probe_prevents_creation() {
    for action in [
        "cancel",
        "settle",
        "answer",
        "lease",
        "handoff",
        "foreign_worker",
    ] {
        let f = Fixture::new();
        let question = f.ask();
        assert!(f.due(100));
        match action {
            "answer" => {
                f.commit(Command::Answer {
                    request_id: question["requestId"].as_str().unwrap().into(),
                    expected_revision: 1,
                    receipt_id: None,
                    chosen_option_id: None,
                    text: "Use readme".into(),
                    attachments: vec![],
                });
            }
            "lease" => {
                f.host.release_lease(&f.scope).unwrap();
            }
            _ => MatterStore::new(f.home.path())
                .write(&f.scope, |tx| -> MatterStoreResult<()> {
                    let mut doc = tx.get(&f.id)?;
                    if matches!(action, "cancel" | "handoff") {
                        let version = MatterVersions {
                            revision: doc["revision"].as_u64().unwrap(),
                            brief_revision: None,
                        };
                        if action == "cancel" {
                            doc["status"] = json!("cancelled");
                        } else {
                            doc["pendingHandoff"] = json!({"phase":"stopping_old"});
                        }
                        tx.replace(&f.id, version, &doc)?;
                    } else {
                        let session = doc["activeRunId"].as_str().unwrap();
                        let mut run = tx.run(&f.id, session, 0)?;
                        if action == "foreign_worker" {
                            run["workerConversationId"] = json!("other");
                        } else {
                            run["state"] = json!("settled");
                        }
                        tx.link_run(&f.id, session, 0, &run)?;
                    }
                    Ok(())
                })
                .unwrap(),
        }
        assert!(!f.due(100), "{action}");
        assert!(f.prepare(100).is_empty());
        assert!(f.meta().is_none());
    }
}

#[test]
fn notice_can_prepare_a_thread_but_an_observed_sequence_cannot() {
    let f = Fixture::new();
    f.commit(Command::Notice {
        call_id: "note".into(),
        payload: serde_json::from_value(json!({"kind":"progress","summary":"Ready"})).unwrap(),
    });
    assert!(f.due(100));
    let events = f.prepare(100);
    assert_eq!(events[0]["kind"], "worker_notice");
    assert_eq!(events[0]["targetConversationId"], f.id);
    f.commit(Command::Observe {
        id: events[0]["coordinationWakeId"].as_str().unwrap().into(),
        observed_seq: "1".into(),
        acknowledge: false,
    });
    assert!(!f.due(100));
    assert!(!unobserved(&json!({"seq":"39","observedSeq":"40"})));
}

#[test]
fn replacement_run_invalidates_the_original_question() {
    let f = Fixture::new();
    f.ask();
    assert!(f.due(100));
    crate::test_model::seed_active_run(f.home.path(), &f.scope, &f.id, "next-session", "next-plan");
    assert!(!f.due(100));
    assert!(f.prepare(100).is_empty());
    assert!(f.meta().is_none());
}

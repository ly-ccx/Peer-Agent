use super::*;
use crate::SessionSupervisor;
use peer_protocol::memory::{MemoryRef, MemoryRevision, MemoryScopeKey};

fn brief() -> Brief {
    parse(
        json!({"title":"Preserve project settings","goal":"Fix restart persistence",
        "doneMeans":[{"id":"old","text":"Old files remain readable"}]}),
    )
    .unwrap()
}

fn versions(revision: u64, brief: u64) -> MatterVersions {
    MatterVersions {
        revision,
        brief_revision: Some(brief),
    }
}

#[test]
fn matter_waits_answers_replays_and_requires_exact_waiver_authority() {
    let home = tempfile::tempdir().unwrap();
    let service = MatterService::new(home.path());
    let supervisor = SessionSupervisor::new(home.path(), None);
    let scope = "matter-test";
    let created = service.create_user(scope, "create", brief()).unwrap();
    let id = created.receipt["matterId"].as_str().unwrap();
    assert!(matches!(
        service.update_user(
            &supervisor,
            scope,
            "missing-wake",
            id,
            versions(1, 1),
            parse(json!({"status":"waiting"})).unwrap()
        ),
        Err(MatterError::Rejected("WAKE_SOURCE_REQUIRED"))
    ));
    let mut weaker = json!(brief());
    weaker["doneMeans"][0]["status"] = "waived".into();
    weaker["doneMeans"][0]["waiverReceiptRef"] = "fake".into();
    assert!(matches!(
        service.update_user(
            &supervisor,
            scope,
            "weaken",
            id,
            versions(1, 1),
            parse(json!({"brief":weaker})).unwrap()
        ),
        Err(MatterError::Rejected("USER_RECEIPT_REQUIRED"))
    ));
    let ask = service.update_user(&supervisor,scope,"ask",id,versions(1,1),
        parse(json!({"decision":{"context":"There are two migration paths",
            "question":"Do you approve omitting old compatibility?", "options":[{"id":"deny","label":"Preserve compatibility"},
                {"id":"approve","label":"Omit compatibility"}],
            "approveDoneMeans":[{"id":"old","text":"Old files remain readable","status":"waived"}]}})).unwrap()).unwrap();
    assert_eq!(ask.receipt["status"], "waiting");
    let before = service.get(scope, id, &DetailPage::default()).unwrap();
    let request = before["matter"]["needsYouDecision"]["requestId"]
        .as_str()
        .unwrap();
    let answer = || parse(json!({"requestId":request,"optionId":"approve"})).unwrap();
    let answered = service
        .answer_decision(scope, "answer", id, versions(2, 1), answer())
        .unwrap();
    assert_eq!(answered.receipt["status"], "pending");
    assert!(
        service
            .answer_decision(scope, "answer", id, versions(2, 1), answer())
            .unwrap()
            .replay
    );
    let replay = service.wake_events(scope).unwrap();
    assert_eq!(replay.len(), 1);
    assert_eq!(replay[0]["targetConversationId"], id);
    assert_eq!(
        service.get(scope, id, &DetailPage::default()).unwrap()["matter"]["needsYou"],
        false
    );
    weaker["doneMeans"][0]["waiverReceiptRef"] = answered.receipt["answerReceiptId"].clone();
    let accepted = service
        .update_user(
            &supervisor,
            scope,
            "waived",
            id,
            versions(3, 1),
            parse(json!({"brief":weaker,"userReceiptRef":answered.receipt["answerReceiptId"]}))
                .unwrap(),
        )
        .unwrap();
    assert_eq!(accepted.receipt["briefRevision"], 2);
    let delivery = || {
        parse(json!({"status":"delivered","delivery":{"summary":"User waived the only criterion"}}))
            .unwrap()
    };
    let delivered = service
        .update_user(
            &supervisor,
            scope,
            "deliver",
            id,
            versions(4, 2),
            delivery(),
        )
        .unwrap();
    assert_eq!(delivered.receipt["status"], "delivered");
    assert!(
        service
            .update_user(
                &supervisor,
                scope,
                "deliver",
                id,
                versions(4, 2),
                delivery()
            )
            .unwrap()
            .replay
    );
    let intents = service.outbox(scope).unwrap();
    assert_eq!(
        intents
            .iter()
            .filter(|intent| intent.kind == "emit_delivery_light_card")
            .count(),
        1
    );
    assert_eq!(
        intents
            .iter()
            .filter(|intent| intent.kind == "memory_delivery_candidate")
            .count(),
        0
    );
    let reopened = service
        .reopen(scope, "reopen", id, versions(5, 2), "Review a follow-up")
        .unwrap();
    assert_eq!(reopened.receipt["status"], "pending");
    let detail = service.get(scope, id, &DetailPage::default()).unwrap();
    assert_eq!(
        detail["matter"]["deliveryHistory"][0]["summary"],
        "User waived the only criterion"
    );
    let cancelled = service
        .cancel(scope, "cancel", id, versions(6, 2), "User stopped")
        .unwrap();
    assert_eq!(cancelled.receipt["status"], "cancelled");
}

#[test]
fn matter_read_export_and_recovery_fence_revoked_and_erased_memory() {
    let home = tempfile::tempdir().unwrap();
    let service = MatterService::new(home.path());
    let db = crate::memory::migration::open_memory_governance(home.path()).unwrap();
    let scope = "matter-memory";
    let reference = MemoryRef {
        scope_key: MemoryScopeKey::project(scope).unwrap(),
        id: "topic-remembered".into(),
        revision: MemoryRevision::from_bytes(b"private"),
    };
    let source = "input-source";
    let op = Operation {
        scope,
        id: "create",
        actor: Actor::MainBot(source),
        memory_refs: std::slice::from_ref(&reference),
    };
    let mut brief = brief();
    brief.title = "Matter marker qx90z".into();
    let created = service.create_with_operation(&op, brief.clone()).unwrap();
    let id = created.receipt["matterId"].as_str().unwrap();
    let before = service.export_matter_markdown(scope, id).unwrap();
    assert!(before.contains(&brief.title));
    assert!(!home.path().join("export.md").exists());
    assert!(!before.contains(source));
    db.revoke(
        &reference,
        peer_protocol::memory::MemoryErrorCode::Revoked,
        "revoke",
        &|| false,
    )
    .unwrap();
    assert!(matches!(
        service.list(scope, &ListPage::default()),
        Err(MatterError::Rejected("MEMORY_REFERENCE_UNAVAILABLE"))
    ));
    assert!(service.get(scope, id, &DetailPage::default()).is_err());
    assert!(service.export_matter_markdown(scope, id).is_err());
    db.mark_purged(&reference.scope_key, &reference.id, &|| false)
        .unwrap();
    let receipt = service
        .erase_memory(&reference.scope_key, &reference.id)
        .unwrap();
    assert_eq!(receipt.domain, "matter");
    assert!(receipt.covered);
    service.resume_memory_erasure().unwrap();
    assert!(
        !service
            .export_matter_markdown(scope, id)
            .unwrap()
            .contains(&brief.title)
    );
    assert!(
        !service
            .list(scope, &ListPage::default())
            .unwrap()
            .to_string()
            .contains(&brief.title)
    );
    assert!(service.thread_history(scope, id, None, 10).is_err());
    let replay = Operation {
        id: "resurrect",
        ..op
    };
    assert!(service.create_with_operation(&replay, brief).is_err());
}

#[test]
fn matter_model_tools_cannot_switch_a_frozen_target_by_reading() {
    let home = tempfile::tempdir().unwrap();
    let service = MatterService::new(home.path());
    let supervisor = SessionSupervisor::new(home.path(), None);
    let scope = "matter-tools";
    let a = service.create_user(scope, "a", brief()).unwrap();
    let b = service.create_user(scope, "b", brief()).unwrap();
    let a_id = a.receipt["matterId"].as_str().unwrap();
    let b_id = b.receipt["matterId"].as_str().unwrap();
    let mut model_state = crate::provider::TurnExecutionState {
        workspace_id: scope.into(),
        matter: tools::TurnMatterAuthorization {
            source: Some("input-1".into()),
            target: Some((a_id.into(), 1)),
            ..Default::default()
        },
        ..Default::default()
    };
    let read = service
        .execute_tool(
            &supervisor,
            &mut model_state,
            "local.matter.read_matter",
            "read",
            &json!({"matterId":b_id}),
        )
        .unwrap();
    assert_eq!(read["matter"]["title"], "Preserve project settings");
    assert!(matches!(
        service.execute_tool(
            &supervisor,
            &mut model_state,
            "local.matter.comment_matter",
            "comment",
            &json!({"matterId":b_id,"revision":1,"body":"should not be written"})
        ),
        Err(MatterError::Rejected("MATTER_TARGET_FROZEN"))
    ));
    assert_eq!(
        service.get(scope, b_id, &DetailPage::default()).unwrap()["matter"]["revision"],
        1
    );
}

#[test]
fn matter_cancellation_waits_for_run_settlement() {
    let home = tempfile::tempdir().unwrap();
    let service = MatterService::new(home.path());
    let scope = "cancellation";
    let created = service.create_user(scope, "create", brief()).unwrap();
    let id = created.receipt["matterId"].as_str().unwrap();
    let mut run = json!({
        "sessionId":"run-id","followUpEpoch":0,"executionMode":"write","role":"worker",
        "state":"running","briefRevision":1,
    });
    service
        .store
        .write(scope, |tx| tx.link_run(id, "run-id", 0, &run))
        .unwrap();
    let cancelled = service
        .cancel(scope, "stop", id, versions(1, 1), "Stop requested")
        .unwrap();
    assert_ne!(cancelled.receipt["status"], "cancelled");
    assert_eq!(
        service.get(scope, id, &DetailPage::default()).unwrap()["matter"]["cancelSettling"],
        true
    );
    assert!(service.finish_cancellation(scope, id).unwrap().is_none());
    run["state"] = "settled".into();
    let pending_stop = service.outbox(scope).unwrap().pop().unwrap();
    assert_eq!(pending_stop.kind, "stop_run");
    service
        .store
        .write(scope, |tx| tx.link_run(id, "run-id", 0, &run))
        .unwrap();
    assert!(service.finish_cancellation(scope, id).unwrap().is_none());
    service.settle(scope, &pending_stop).unwrap();
    let final_state = service.finish_cancellation(scope, id).unwrap().unwrap();
    assert_eq!(final_state["status"], "cancelled");
    assert_eq!(
        service.get(scope, id, &DetailPage::default()).unwrap()["runs"][0]["sessionId"],
        "run-id"
    );
}

#[test]
fn project_worker_runtime_projection_excludes_all_matter_writes() {
    use peer_runtime::providers::{ProviderRegistry, RuntimeMode};
    use std::sync::{Arc, Mutex};
    let home = tempfile::tempdir().unwrap();
    let supervisor = Arc::new(SessionSupervisor::new(home.path(), None));
    let mut provider = ProviderRegistry::for_project_agent();
    provider.register(Box::new(crate::provider::ProjectCapabilityProvider::new(
        home.path(),
        supervisor,
        Arc::new(Mutex::new(crate::provider::TurnExecutionState::default())),
    )));
    let worker = provider.project_for_mode(RuntimeMode::Chat, None).unwrap();
    let bot = provider
        .project_for_mode(RuntimeMode::ProjectAgent, None)
        .unwrap();
    for name in [
        "create_matter",
        "update_matter",
        "comment_matter",
        "dispatch_matter_run",
    ] {
        assert!(worker.capability(name).is_none());
        assert!(
            provider
                .prepare(&worker, name, json!({}), home.path(), home.path())
                .is_err()
        );
        assert!(bot.capability(name).is_some());
    }
}

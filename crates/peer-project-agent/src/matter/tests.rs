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

#[tokio::test]
async fn incomplete_matter_run_wakes_replay_after_restart_without_a_false_receipt() {
    use crate::test_model::{mock_model, sse_text, start_mock_server};
    use crate::{NativeProjectHost, TurnEndKind};
    use peer_runtime::CancellationToken;
    use std::time::Duration;
    use tokio::net::TcpListener;

    for (kind, interrupted) in [
        ("matter_run_accepted", false),
        ("matter_run_gate_settled", false),
        ("matter_run_accepted", true),
    ] {
        let home = tempfile::tempdir().unwrap();
        let checkout = tempfile::tempdir().unwrap();
        let service = MatterService::new(home.path());
        let host = NativeProjectHost::new(home.path(), "before-restart", Some(1)).unwrap();
        let (entry, _) = host.bind_workspace(checkout.path(), None).unwrap();
        host.ensure_lease(&entry.workspace_id).unwrap();
        let scope = &entry.workspace_id;
        let created = service.create_user(scope, "create", brief()).unwrap();
        let matter = created.receipt["matterId"].as_str().unwrap();
        let activity = created.receipt["activityId"].as_str().unwrap();
        service
            .store
            .write(scope, |tx| {
                tx.enqueue(
                    matter,
                    activity,
                    "wake_matter_thread",
                    &json!({"wakeKind": kind}),
                )
            })
            .unwrap();
        let events = service.wake_events(scope).unwrap();
        assert_eq!(events.len(), 1);
        let event_id = &events[0]["eventId"];
        let receipts = |host: &NativeProjectHost| {
            host.conversations()
                .fold_committed(matter, Vec::new, |receipts, row, _| {
                    receipts.extend(row["meta"].get("matterWakeEventIds").cloned());
                    Ok(())
                })
                .unwrap()
                .0
        };
        let cancel = CancellationToken::new();
        let report = if interrupted {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let endpoint = format!("http://{}/chat/completions", listener.local_addr().unwrap());
            let model = mock_model(&endpoint);
            let (report, _socket) = tokio::join!(
                host.tick_foreground(scope, &model, json!({}), &cancel),
                async {
                    let (socket, _) =
                        tokio::time::timeout(Duration::from_secs(5), listener.accept())
                            .await
                            .unwrap()
                            .unwrap();
                    cancel.cancel();
                    socket
                },
            );
            report
        } else {
            let server = start_mock_server(vec![Box::new(|_| sse_text(""))]);
            host.tick_foreground(scope, &mock_model(&server.endpoint), json!({}), &cancel)
                .await
        };
        let turn = report.unwrap().last_turn.unwrap();
        assert!(receipts(&host).is_empty(), "{kind}: {:?}", turn.end);
        if interrupted {
            assert_eq!(service.wake_events(scope).unwrap(), events);
        } else {
            // Failed matter wakes enter 15s backoff instead of spinning immediately,
            // while remaining pending (no false receipt) until due again.
            assert!(service.wake_events(scope).unwrap().is_empty());
            let now_ms = crate::parse_iso_ms(&crate::now_iso()).unwrap_or(0);
            let due_later = service.wake_events_at(scope, now_ms + 20_000).unwrap();
            assert_eq!(due_later.len(), 1);
            assert_eq!(due_later[0]["eventId"], *event_id);
            assert_eq!(due_later[0]["payload"]["wakeRetry"]["attempts"], 1);
            assert_eq!(due_later[0]["payload"]["wakeRetry"]["status"], "backoff");
        }
        assert!(turn.has_pending_matter_wake());
        assert_eq!(
            turn.end,
            if interrupted {
                TurnEndKind::UserStopped
            } else {
                TurnEndKind::Failed {
                    code: "model_empty_response".into(),
                }
            }
        );
        host.release_all_leases();
        drop(host);

        if !interrupted {
            // Fast-forward past the 15s backoff window so the restarted host can replay immediately.
            let db_path = home.path().join(peer_store::matter::MATTER_DATABASE);
            let conn = rusqlite::Connection::open(&db_path).unwrap();
            let raw: String = conn
                .query_row(
                    "SELECT payload_json FROM matter_outbox WHERE kind='wake_matter_thread' AND state='pending'",
                    [],
                    |row| row.get(0),
                )
                .unwrap();
            let mut payload: Value = serde_json::from_str(&raw).unwrap();
            payload["wakeRetry"]["nextAttemptMs"] = json!(1);
            conn.execute(
                "UPDATE matter_outbox SET payload_json=?1 WHERE kind='wake_matter_thread' AND state='pending'",
                rusqlite::params![payload.to_string()],
            )
            .unwrap();
        }

        let restarted = NativeProjectHost::new(home.path(), "after-restart", Some(1)).unwrap();
        let server = start_mock_server(vec![Box::new(move |request| {
            assert!(request["messages"].to_string().contains(kind));
            sse_text("NO_REPLY")
        })]);
        let turn = restarted
            .tick_foreground(
                scope,
                &mock_model(&server.endpoint),
                json!({}),
                &CancellationToken::new(),
            )
            .await
            .unwrap()
            .last_turn
            .unwrap();
        assert!(matches!(turn.end, TurnEndKind::QuietSettled { .. }));
        assert!(service.wake_events(scope).unwrap().is_empty());
        assert_eq!(receipts(&restarted), [json!([event_id])]);
    }
}

#[test]
fn matter_waits_answers_replays_and_requires_exact_waiver_authority() {
    let home = tempfile::tempdir().unwrap();
    let service = MatterService::fixture(home.path(), "matter-test");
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
fn verified_delivery_submits_only_the_governed_channel_b_candidate() {
    use peer_store::{
        HostToolEvidence,
        memory_governance::{CandidateChannel, CandidateState},
    };

    let home = tempfile::tempdir().unwrap();
    let service = MatterService::fixture(home.path(), "matter-candidate");
    let supervisor = SessionSupervisor::new(home.path(), None);
    let scope = "matter-candidate";
    let created = service.create_user(scope, "create", brief()).unwrap();
    let id = created.receipt["matterId"].as_str().unwrap();
    service
        .comment_user(scope, "comment", id, "Unverified working note")
        .unwrap();
    assert!(service.outbox(scope).unwrap().is_empty());
    let at = now();
    let evidence = (HostToolEvidence {
        conversation_id: "worker-delivery",
        plan_id: Some("matter-verified-plan"),
        stream_id: None,
        tool_name: "check",
        capability_id: "local.shell.exec",
        tool_call_id: "verification",
        grant: &json!({"toolCallId":"verification","grantId":"grant",
                    "granted":true,"duration":"once","decidedAt":at}),
        result: &json!({"toolCallId":"verification","status":"success","completedAt":at,
                    "outputPreview":{},"evidence":{"toolCallId":"verification",
                    "evidenceId":"matter-evidence","summary":"Compatibility verified",
                    "artifactRefs":["artifact:test-report"]}}),
    })
    .project(home.path(), None)
    .unwrap();
    let evidence_ref = evidence[0]["evidenceRef"].as_str().unwrap();
    supervisor
        .save_plan_json(&json!({
            "planId":"matter-verified-plan","conversationId":"worker-delivery","title":"Verify",
            "goal":"Check persistence","status":"completed","updatedAt":at,"createdAt":at,
            "delegationOrigin":{"workspaceId":scope,"sessionId":"run-id","phase":"completed",
                "independentVerifier":"passed","followUpEpoch":1},
            "tasks":[{"taskId":"compatibility","status":"completed","evidenceRefs":[evidence_ref]}],
            "successCriteria":[{"id":"old","kind":"model_review","description":"Old files remain readable"}],
            "verificationReport":{"passed":true,"evidenceRefs":[evidence_ref]},
            "criterionResults":[{"criterionId":"old","hostToolProvenance":evidence}],
            "resultAcceptance":{"acceptedBy":"policy","acceptedAt":at},
        }))
        .unwrap();
    let mut run = json!({"sessionId":"run-id","followUpEpoch":1,"executionMode":"write",
        "role":"worker","state":"running","briefRevision":1});
    service
        .store
        .write(scope, |tx| tx.link_run(id, "run-id", 1, &run))
        .unwrap();
    let delivery = || {
        parse(
            json!({"status":"delivered","delivery":{"summary":"Compatibility verified",
            "sessionId":"run-id","followUpEpoch":1}}),
        )
        .unwrap()
    };
    assert!(matches!(
        service.update_user(
            &supervisor,
            scope,
            "deliver",
            id,
            versions(2, 1),
            delivery()
        ),
        Err(MatterError::ClosingBlocked(blockers))
            if matches!(blockers.as_slice(), [MatterClosingBlocker::ActiveRun { session_id, .. }]
                if session_id == "run-id")
    ));
    run["state"] = "settled".into();
    service
        .store
        .write(scope, |tx| tx.link_run(id, "run-id", 1, &run))
        .unwrap();
    let apply = || {
        service.update_user(
            &supervisor,
            scope,
            "deliver",
            id,
            versions(2, 1),
            delivery(),
        )
    };
    let delivered = apply().unwrap();
    assert_eq!(delivered.receipt["status"], "delivered");
    assert!(apply().unwrap().replay);
    let intents = service.outbox(scope).unwrap();
    assert_eq!(intents.len(), 2);
    let candidate = intents
        .iter()
        .find(|intent| intent.kind == "memory_delivery_candidate")
        .unwrap();
    assert!(service.store_candidate(scope, candidate).unwrap());
    assert!(service.store_candidate(scope, candidate).unwrap());
    let governance = crate::memory::migration::open_memory_governance(home.path()).unwrap();
    let candidate = governance
        .candidate(
            &MemoryScopeKey::project(scope).unwrap(),
            &format!("matter-{}", candidate.activity_id),
        )
        .unwrap()
        .unwrap();
    assert_eq!(candidate.channel, CandidateChannel::Verification);
    assert_eq!(candidate.state, CandidateState::Queued);
    assert_eq!(
        candidate.payload.unwrap(),
        json!({"sourceKind":"matter_delivery","policyEpoch":crate::memory::policy::effective_memory_policy(home.path(),scope).policy_epoch,"matterId":id,
            "activityId":delivered.receipt["activityId"],"trust":"verified",
            "summary":"Compatibility verified","evidenceRefs":[evidence_ref],
            "sessionId":"run-id","followUpEpoch":1,"briefRevision":1,"targetVersion":at})
    );

    let pending = crate::memory::MemoryCurator::new(home.path())
        .episodes()
        .next_unextracted(scope)
        .unwrap();
    assert!(pending.project_only);
    assert_eq!(pending.evidence_refs, vec![evidence_ref]);
    assert!(
        pending.evidence_texts.is_empty(),
        "an index-only reference cannot supply a quotation"
    );

    service
        .reopen(scope, "reopen", id, versions(3, 1), "Verify again")
        .unwrap();
    let reopened = service.get(scope, id, &DetailPage::default()).unwrap();
    let opened_at = reopened["matter"]["reopenedAt"].as_str().unwrap();
    assert!(matches!(
        service.update_user(
            &supervisor,
            scope,
            "old-delivery",
            id,
            versions(4, 1),
            delivery()
        ),
        Err(MatterError::Rejected("DELIVERY_EVIDENCE_STALE"))
    ));

    let mut plan = supervisor.find_plan_by_session(scope, "run-id").unwrap();
    plan["createdAt"] = json!("2026-01-01T00:00:00.000Z");
    plan["updatedAt"] = json!(now());
    plan["delegationOrigin"]["followUpEpoch"] = json!(2);
    plan["delegationOrigin"]["followUpHistory"] = json!([{"epoch":1,"archivedAt":opened_at}]);
    supervisor.save_plan_json(&plan).unwrap();
    let mut next = execution::run_fact(&plan, &supervisor.summarize(&plan), "write", 1);
    assert_eq!(next["startedAt"], opened_at);
    // An existing projected Run can still hold the plan-lifetime timestamp.
    next["startedAt"] = plan["createdAt"].clone();
    service
        .store
        .write(scope, |tx| tx.link_run(id, "run-id", 2, &next))
        .unwrap();
    let delivered = service.update_user(&supervisor, scope, "new-delivery", id, versions(4, 1),
        parse(json!({"status":"delivered","delivery":{"summary":"Compatibility checked again", "sessionId":"run-id","followUpEpoch":2}})).unwrap()
    ).unwrap();
    assert_eq!(delivered.receipt["status"], "delivered");
}

#[test]
fn legacy_session_is_claimed_explicitly_and_retains_one_owner() {
    let home = tempfile::tempdir().unwrap();
    let service = MatterService::fixture(home.path(), "legacy-matter");
    let supervisor = SessionSupervisor::new(home.path(), None);
    let scope = "legacy-matter";
    let at = now();
    let original = json!({
        "planId":"historic-plan","conversationId":"historic-worker","title":"Historic work",
        "goal":"Preserve the original receipt","status":"completed","updatedAt":at,"createdAt":at,
        "delegationOrigin":{"workspaceId":scope,"sessionId":"historic-run","phase":"completed",
            "followUpEpoch":2,"anchorMessageId":"historic-message"},
        "resultAcceptance":{"acceptedBy":"user","acceptedAt":at},
    });
    supervisor.save_plan_json(&original).unwrap();
    let preserved = supervisor.read_plan("historic-plan").unwrap();
    assert_eq!(
        service.list(scope, &ListPage::default()).unwrap()["activeCount"],
        0
    );
    let claim = || ClaimSession {
        session_id: "historic-run".into(),
        matter_id: None,
        brief: Some(brief()),
        revision: None,
    };
    let claimed = service
        .claim_legacy_session(&supervisor, scope, "claim", claim())
        .unwrap();
    assert_eq!(claimed.receipt["number"], 1);
    assert!(
        service
            .claim_legacy_session(&supervisor, scope, "claim", claim())
            .unwrap()
            .replay
    );
    assert!(matches!(
        service.claim_legacy_session(&supervisor, scope, "duplicate", claim()),
        Err(MatterError::Store(MatterStoreError::SessionOwned))
    ));
    let id = claimed.receipt["matterId"].as_str().unwrap();
    let read = service.get(scope, id, &DetailPage::default()).unwrap();
    assert_eq!(read["runs"][0]["followUpEpoch"], 2);
    assert_eq!(read["runs"][0]["git"]["repo"], Value::Null);
    assert_eq!(
        read["activities"][1]["payload"]["originalSource"],
        "historic-message"
    );
    assert_eq!(supervisor.read_plan("historic-plan").unwrap(), preserved);
}

#[test]
fn matter_read_export_and_recovery_fence_revoked_and_erased_memory() {
    let home = tempfile::tempdir().unwrap();
    let service = MatterService::fixture(home.path(), "matter-memory");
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
    let service = MatterService::fixture(home.path(), "matter-tools");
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
        "cancel_empty_draft_matter",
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

fn bot_turn(scope: &str) -> crate::provider::TurnExecutionState {
    crate::provider::TurnExecutionState {
        workspace_id: scope.into(),
        conversation_id: "conversation-1".into(),
        turn_id: "turn-1".into(),
        matter: tools::TurnMatterAuthorization {
            source: Some("input-1".into()),
            can_create: true,
            ..Default::default()
        },
        ..Default::default()
    }
}

fn create_brief_args(title: &str, goal: &str) -> Value {
    json!({"brief":{"title":title,"goal":goal,"doneMeans":[{"id":"old","text":"Old files remain readable"}]}})
}

#[test]
fn main_bot_reuses_an_active_matter_with_the_same_title_and_goal() {
    let home = tempfile::tempdir().unwrap();
    let service = MatterService::fixture(home.path(), "matter-dedup");
    let supervisor = SessionSupervisor::new(home.path(), None);
    let scope = "matter-dedup";
    let mut state = bot_turn(scope);
    let first = service
        .execute_tool(
            &supervisor,
            &mut state,
            "local.matter.create_matter",
            "create-1",
            &create_brief_args("Preserve project settings", "Fix restart persistence"),
        )
        .unwrap();
    let second = service
        .execute_tool(
            &supervisor,
            &mut state,
            "local.matter.create_matter",
            "create-2",
            &create_brief_args(
                "  Preserve   Project Settings ",
                "fix   restart persistence",
            ),
        )
        .unwrap();
    assert_eq!(second["deduplicated"], true);
    assert_eq!(second["matterId"], first["matterId"]);
    assert_eq!(
        service.list(scope, &ListPage::default()).unwrap()["active"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert!(matches!(
        service.execute_tool(
            &supervisor,
            &mut state,
            "local.matter.create_matter",
            "create-3",
            &create_brief_args("A different dossier", "Another goal"),
        ),
        Err(MatterError::Rejected("MATTER_TARGET_FROZEN"))
    ));
    let listed = service.list(scope, &ListPage::default()).unwrap();
    assert_eq!(listed["active"][0]["runCount"], 0);
    assert!(listed["active"][0]["latestRunHostStatus"].is_null());
    assert_eq!(listed["active"][0]["pendingDecision"], false);
}

#[test]
fn main_bot_can_cancel_only_a_never_started_empty_draft() {
    let home = tempfile::tempdir().unwrap();
    let service = MatterService::fixture(home.path(), "matter-empty-cancel");
    let supervisor = SessionSupervisor::new(home.path(), None);
    let scope = "matter-empty-cancel";
    let mut state = bot_turn(scope);
    let created = service
        .execute_tool(
            &supervisor,
            &mut state,
            "local.matter.create_matter",
            "create",
            &create_brief_args("Empty draft", "Nothing has started"),
        )
        .unwrap();
    let id = created["matterId"].as_str().unwrap();
    let user = Operation {
        scope,
        id: "user-cancel",
        actor: Actor::User,
        memory_refs: &[],
    };
    assert!(matches!(
        service.cancel_empty_draft(&user, id, "users use cancel"),
        Err(MatterError::Rejected("MATTER_CANCEL_REQUIRES_USER"))
    ));
    let cancelled = service
        .execute_tool(
            &supervisor,
            &mut state,
            "local.matter.cancel_empty_draft_matter",
            "cleanup",
            &json!({"matterId": id, "reason": "duplicate empty draft"}),
        )
        .unwrap();
    assert_eq!(cancelled["status"], "cancelled");
    assert_eq!(cancelled["matterId"], id);
    let matter = service.get(scope, id, &DetailPage::default()).unwrap();
    assert_eq!(matter["matter"]["status"], "cancelled");
    assert_eq!(matter["matter"]["cancelReason"], "duplicate empty draft");
    assert!(
        matter["activities"]
            .as_array()
            .unwrap()
            .iter()
            .any(|activity| activity["kind"] == "cancelled"
                && activity["body"] == "duplicate empty draft")
    );

    let mut started = bot_turn("matter-started-cancel");
    let scope = "matter-started-cancel";
    let service = MatterService::fixture(home.path(), scope);
    let created = service
        .execute_tool(
            &supervisor,
            &mut started,
            "local.matter.create_matter",
            "create",
            &create_brief_args("Started work", "A run already exists"),
        )
        .unwrap();
    let started_id = created["matterId"].as_str().unwrap();
    service
        .store
        .write(scope, |tx| {
            tx.link_run(
                started_id,
                "run-id",
                0,
                &json!({
                    "sessionId":"run-id","followUpEpoch":0,"executionMode":"write","role":"worker",
                    "state":"settled","hostStatus":"result_ready","briefRevision":1,
                }),
            )
        })
        .unwrap();
    let listed = service.list(scope, &ListPage::default()).unwrap();
    assert_eq!(listed["active"][0]["runCount"], 1);
    assert_eq!(listed["active"][0]["latestRunHostStatus"], "result_ready");
    service
        .store
        .write(scope, |tx| {
            tx.link_run(
                started_id,
                "run-claimed",
                1,
                &json!({
                    "sessionId":"run-claimed","followUpEpoch":1,"executionMode":"write","role":"worker",
                    "state":"settled","briefRevision":1,
                }),
            )
        })
        .unwrap();
    let listed = service.list(scope, &ListPage::default()).unwrap();
    assert_eq!(listed["active"][0]["runCount"], 2);
    assert!(listed["active"][0]["latestRunHostStatus"].is_null());
    assert!(matches!(
        service.execute_tool(
            &supervisor,
            &mut started,
            "local.matter.cancel_empty_draft_matter",
            "cleanup",
            &json!({"matterId": started_id, "reason": "should stay with the user"}),
        ),
        Err(MatterError::Rejected("MATTER_CANCEL_REQUIRES_USER"))
    ));
    assert_eq!(
        service
            .get(scope, started_id, &DetailPage::default())
            .unwrap()["matter"]["status"],
        "pending"
    );
}

#[test]
fn lifecycle_projection_and_long_report_page_without_loss() {
    let home = tempfile::tempdir().unwrap();
    let checkout = tempfile::tempdir().unwrap();
    let service = MatterService::new(home.path());
    let host = crate::NativeProjectHost::new(home.path(), "lifecycle", Some(1)).unwrap();
    let (entry, _) = host.bind_workspace(checkout.path(), None).unwrap();
    host.ensure_lease(&entry.workspace_id).unwrap();
    let created = service
        .create_user(&entry.workspace_id, "create-life", brief())
        .unwrap();
    let id = created.receipt["matterId"].as_str().unwrap();
    let listed = service
        .list(&entry.workspace_id, &ListPage::default())
        .unwrap();
    assert_eq!(listed["active"][0]["lifecycleState"], "queued");
    let detail = service
        .get(&entry.workspace_id, id, &DetailPage::default())
        .unwrap();
    assert_eq!(detail["matter"]["lifecycleState"], "queued");
    assert!(detail["matter"].get("waitingOn").is_none());

    let text = "测".repeat(10_000);
    assert!(super::spec_files::validate_artifact_text(&text, "instruction").is_ok());
    let files = peer_store::MatterFiles::new(home.path());
    let report = files.write_run_report(id, "run-1", 1, &text).unwrap();
    assert_eq!(report.relative_path, "runs/run-1/report.md");
    let mut rebuilt = String::new();
    let mut offset = 0;
    loop {
        let (page, total, truncated) = super::page_report(&text, offset, 1_000);
        rebuilt.push_str(&page);
        offset += page.chars().count() as u64;
        if !truncated {
            assert_eq!(total, 10_000);
            break;
        }
    }
    assert_eq!(rebuilt, text);
    let over = "a".repeat(peer_store::MAX_MATTER_ARTIFACT_BYTES as usize + 1);
    assert!(matches!(
        super::spec_files::validate_artifact_text(&over, "instruction"),
        Err(MatterError::ArtifactTooLarge {
            field: "instruction",
            ..
        })
    ));
}

#[test]
fn record_worker_delivery_registers_report_and_diff_sha256() {
    let home = tempfile::tempdir().unwrap();
    let checkout = tempfile::tempdir().unwrap();
    let service = MatterService::new(home.path());
    let host = crate::NativeProjectHost::new(home.path(), "artifacts", Some(1)).unwrap();
    let (entry, _) = host.bind_workspace(checkout.path(), None).unwrap();
    host.ensure_lease(&entry.workspace_id).unwrap();
    let created = service
        .create_user(&entry.workspace_id, "create-art", brief())
        .unwrap();
    let id = created.receipt["matterId"].as_str().unwrap();
    let output = "Checks passed\n第二行\n";
    let mut plan = json!({
        "workspaceId": entry.workspace_id,
        "delegationOrigin": {"matterId": id, "sessionId": "run-1"}
    });
    super::record_worker_delivery(home.path(), &mut plan, output);
    assert!(plan["delegationOrigin"].get("reportError").is_none());
    assert!(
        plan["delegationOrigin"]
            .get("reportRegisterError")
            .is_none()
    );
    assert!(plan["delegationOrigin"].get("diffError").is_none());
    assert!(plan["delegationOrigin"].get("diffRegisterError").is_none());
    let artifacts = peer_store::matter::MatterStore::new(home.path())
        .latest_matter_artifacts(&entry.workspace_id, id)
        .unwrap();
    let report = artifacts.iter().find(|row| row.kind == "report").unwrap();
    let diff = artifacts.iter().find(|row| row.kind == "diff").unwrap();
    let root = home.path().join("project-runtime").join("matters").join(id);
    let report_bytes = std::fs::read(join_relative(&root, &report.relative_path)).unwrap();
    let diff_bytes = std::fs::read(join_relative(&root, &diff.relative_path)).unwrap();
    assert_eq!(report.sha256, crate::sha256_hex(&report_bytes));
    assert_eq!(diff.sha256, crate::sha256_hex(&diff_bytes));
    assert_eq!(report.run_id, "run-1");
    assert_eq!(diff.run_id, "run-1");
    assert_eq!(report.relative_path, "runs/run-1/report.md");
    assert_eq!(diff.relative_path, "runs/run-1/diff.json");
    assert_eq!(report.bytes, report_bytes.len() as i64);
    assert_eq!(diff.bytes, diff_bytes.len() as i64);
    assert_eq!(report_bytes, output.as_bytes());
}

#[test]
fn list_and_detail_keep_repository_selection_and_cancelled_history() {
    let home = tempfile::tempdir().unwrap();
    let service = MatterService::new(home.path());
    for (scope, run, lifecycle) in [
        (
            "blocked",
            json!({"state":"blocked","hostStatus":"blocked","blockReason":"needs-target"}),
            "waiting_input",
        ),
        ("cancelled", json!({"state":"cancelled"}), "cancelled"),
    ] {
        let created = service.create_user(scope, "create", brief()).unwrap();
        let id = created.receipt["matterId"].as_str().unwrap();
        let mut run = run;
        run["sessionId"] = json!("worker");
        run["role"] = json!("worker");
        run["executionMode"] = json!("write");
        run["briefRevision"] = json!(1);
        run["followUpEpoch"] = json!(0);
        service
            .store
            .write(scope, |tx| tx.link_run(id, "worker", 0, &run))
            .unwrap();
        let list = service.list(scope, &ListPage::default()).unwrap();
        let detail = service.get(scope, id, &DetailPage::default()).unwrap();
        for row in [&list["active"][0], &detail["matter"]] {
            assert_eq!(row["lifecycleState"], lifecycle, "{row}");
            if scope == "blocked" {
                assert_eq!(row["waitingOn"], "target_repository");
            }
        }
    }
}

#[test]
fn blank_cancel_archives_drafts_failed_runs_and_active_work() {
    let home = tempfile::tempdir().unwrap();
    let checkout = tempfile::tempdir().unwrap();
    let service = MatterService::new(home.path());
    let host = crate::NativeProjectHost::new(home.path(), "cancel-blank", Some(1)).unwrap();
    let (entry, _) = host.bind_workspace(checkout.path(), None).unwrap();
    host.ensure_lease(&entry.workspace_id).unwrap();
    let scope = entry.workspace_id.as_str();
    let open = |operation: &str| {
        let created = service.create_user(scope, operation, brief()).unwrap();
        (
            created.receipt["matterId"].as_str().unwrap().to_owned(),
            created.receipt["revision"].as_u64().unwrap(),
            created.receipt["briefRevision"].as_u64().unwrap(),
        )
    };
    let (draft_id, draft_revision, draft_brief) = open("create-draft");
    let listed = service.list(scope, &ListPage::default()).unwrap();
    assert_eq!(listed["active"][0]["lifecycleState"], "queued");
    assert_eq!(listed["active"][0]["runCount"], 0);
    let cancelled = service
        .cancel(
            scope,
            "cancel-draft",
            &draft_id,
            versions(draft_revision, draft_brief),
            "   ",
        )
        .unwrap();
    assert_eq!(cancelled.receipt["status"], "cancelled");
    assert_eq!(
        service
            .get(scope, &draft_id, &DetailPage::default())
            .unwrap()["matter"]["cancelReason"],
        "用户手动取消"
    );

    let (failed_id, failed_revision, failed_brief) = open("create-failed");
    service
        .store
        .write(scope, |tx| {
            tx.link_run(
                &failed_id,
                "run-failed",
                0,
                &json!({
                    "sessionId":"run-failed","followUpEpoch":0,"executionMode":"write","role":"worker",
                    "state":"settled","hostStatus":"failed","briefRevision":1,
                }),
            )
        })
        .unwrap();
    let failed = service
        .get(scope, &failed_id, &DetailPage::default())
        .unwrap();
    assert_eq!(failed["matter"]["lifecycleState"], "waiting_input");
    assert_ne!(failed["matter"]["lifecycleState"], "working");
    assert!(failed["matter"].get("waitingOn").is_none());
    let listed = service.list(scope, &ListPage::default()).unwrap();
    let row = listed["active"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["matterId"] == failed_id)
        .unwrap();
    assert_eq!(row["lifecycleState"], "waiting_input");
    assert_eq!(row["latestRunHostStatus"], "failed");
    assert_eq!(row["runCount"], 1);
    let cancelled = service
        .cancel(
            scope,
            "cancel-failed",
            &failed_id,
            versions(failed_revision, failed_brief),
            "",
        )
        .unwrap();
    assert_eq!(cancelled.receipt["status"], "cancelled");

    let (active_id, active_revision, active_brief) = open("create-active");
    service
        .store
        .write(scope, |tx| {
            tx.link_run(
                &active_id,
                "run-live",
                0,
                &json!({
                    "sessionId":"run-live","followUpEpoch":0,"executionMode":"write","role":"worker",
                    "state":"running","hostStatus":"running","briefRevision":1,
                }),
            )
        })
        .unwrap();
    let active = service
        .get(scope, &active_id, &DetailPage::default())
        .unwrap();
    assert_eq!(active["matter"]["lifecycleState"], "working");
    let cancelled = service
        .cancel(
            scope,
            "cancel-active",
            &active_id,
            versions(active_revision, active_brief),
            "Cancelled by user",
        )
        .unwrap();
    assert_ne!(cancelled.receipt["status"], "cancelled");
    let settling = service
        .get(scope, &active_id, &DetailPage::default())
        .unwrap();
    assert_eq!(settling["matter"]["cancelReason"], "Cancelled by user");
    assert_eq!(settling["matter"]["cancelSettling"], true);

    let supervisor = SessionSupervisor::new(home.path(), None);
    let (force_id, force_revision, force_brief) = open("create-force");
    let forced = service
        .close_user(
            &supervisor,
            scope,
            "force-blank",
            &force_id,
            versions(force_revision, force_brief),
            CloseInput {
                summary: None,
                force: true,
                force_reason: Some("  ".into()),
            },
        )
        .unwrap();
    assert_eq!(forced.receipt["status"], "cancelled");
    assert_eq!(
        service
            .get(scope, &force_id, &DetailPage::default())
            .unwrap()["matter"]["cancelReason"],
        "用户手动结案"
    );
}

#[test]
fn blank_worker_output_is_not_a_report_and_real_delivery_settles() {
    let home = tempfile::tempdir().unwrap();
    let checkout = tempfile::tempdir().unwrap();
    let service = MatterService::new(home.path());
    let host = crate::NativeProjectHost::new(home.path(), "delivery-gap", Some(1)).unwrap();
    let (entry, _) = host.bind_workspace(checkout.path(), None).unwrap();
    host.ensure_lease(&entry.workspace_id).unwrap();
    let created = service
        .create_user(&entry.workspace_id, "create-gap", brief())
        .unwrap();
    let id = created.receipt["matterId"].as_str().unwrap();
    let mut plan = json!({
        "workspaceId": entry.workspace_id,
        "delegationOrigin": {"matterId": id, "sessionId": "run-gap"}
    });
    super::record_worker_delivery(home.path(), &mut plan, " \n");
    assert!(plan["delegationOrigin"].get("reportPath").is_none());
    let missing = super::spec_files::ensure_matter_delivery(home.path(), &plan, " ").unwrap_err();
    assert!(missing.contains("artifact_invalid: missing_delivery_report"));
    let ready = super::spec_files::ensure_matter_delivery(home.path(), &plan, "Checks passed\n")
        .unwrap()
        .unwrap();
    assert_eq!(ready, "Checks passed\n");
    plan["delegationOrigin"]["diffSummary"] = json!({"filesChanged": 2});
    assert!(super::spec_files::ensure_matter_delivery(home.path(), &plan, "").is_err());
    let files = peer_store::MatterFiles::new(home.path());
    files
        .write_run_report(id, "run-gap", 1, "Already delivered.\n")
        .unwrap();
    plan["delegationOrigin"]["reportPath"] = json!("runs/run-gap/report.md");
    let kept = super::spec_files::ensure_matter_delivery(home.path(), &plan, "")
        .unwrap()
        .unwrap();
    assert_eq!(kept, "Already delivered.\n");
    let written = files.write_spec(id, 1, "full specification\n").unwrap();
    let absolute = files.managed_path(id, "spec.md").unwrap();
    let brief = super::spec_files::specification_brief(
        "Do the work.",
        &written.relative_path,
        &written.sha256,
        Some(&absolute),
    );
    assert!(brief.contains("Authoritative specification: spec.md"));
    assert!(brief.contains(&absolute.display().to_string()));
    assert!(brief.contains("does not copy it into the worktree"));
    assert!(!checkout.path().join("spec.md").exists());
}

#[test]
fn legacy_result_ready_run_projects_verification_failed_and_syncs_write_side() {
    let home = tempfile::tempdir().unwrap();
    let scope = "matter-vf-projection";
    let service = MatterService::fixture(home.path(), scope);
    let supervisor = crate::SessionSupervisor::new(home.path(), None);

    let failed_matter = service
        .create_user(scope, "create-vf-failed", brief())
        .unwrap();
    let failed_id = failed_matter.receipt["matterId"].as_str().unwrap();
    let passed_matter = service
        .create_user(scope, "create-vf-passed", brief())
        .unwrap();
    let passed_id = passed_matter.receipt["matterId"].as_str().unwrap();

    // Seed on-disk goal plans matching real GoalStore snapshots.
    let failed_plan = json!({
        "planId": "plan-legacy-vf",
        "title": "Run 5 verification failed",
        "status": "completed",
        "updatedAt": "2026-12-10T01:00:00Z",
        "delegationOrigin": {
            "workspaceId": scope,
            "matterId": failed_id,
            "sessionId": "sess-legacy-vf",
            "followUpEpoch": 0,
            "phase": "completed",
            "independentVerifier": "failed"
        },
        "verificationReport": {
            "passed": false,
            "summary": "Independent verifier rejected the output"
        }
    });
    let passed_plan = json!({
        "planId": "plan-legacy-pass",
        "title": "Normal review ready",
        "status": "completed",
        "updatedAt": "2026-12-10T01:05:00Z",
        "delegationOrigin": {
            "workspaceId": scope,
            "matterId": passed_id,
            "sessionId": "sess-legacy-pass",
            "followUpEpoch": 0,
            "phase": "completed",
            "independentVerifier": "passed"
        },
        "verificationReport": {
            "passed": true,
            "summary": "All checks passed"
        }
    });
    supervisor.save_plan_json(&failed_plan).unwrap();
    supervisor.save_plan_json(&passed_plan).unwrap();

    // Seed legacy SQLite matter_runs rows where hostStatus is still "result_ready".
    service
        .store
        .write(scope, |tx| {
            tx.link_run(
                failed_id,
                "sess-legacy-vf",
                0,
                &json!({
                    "sessionId": "sess-legacy-vf",
                    "planId": "plan-legacy-vf",
                    "followUpEpoch": 0,
                    "executionMode": "write",
                    "role": "worker",
                    "state": "settled",
                    "hostStatus": "result_ready",
                    "briefRevision": 1,
                }),
            )?;
            tx.link_run(
                passed_id,
                "sess-legacy-pass",
                0,
                &json!({
                    "sessionId": "sess-legacy-pass",
                    "planId": "plan-legacy-pass",
                    "followUpEpoch": 0,
                    "executionMode": "write",
                    "role": "worker",
                    "state": "settled",
                    "hostStatus": "result_ready",
                    "briefRevision": 1,
                }),
            )
        })
        .unwrap();

    // Read projection must immediately surface "verification_failed" for legacy rows without mutating SQLite.
    let listed = service.list(scope, &ListPage::default()).unwrap();
    let active = listed["active"].as_array().unwrap();
    let failed_row = active
        .iter()
        .find(|row| row["matterId"] == failed_id)
        .unwrap();
    let passed_row = active
        .iter()
        .find(|row| row["matterId"] == passed_id)
        .unwrap();
    assert_eq!(failed_row["latestRunHostStatus"], "verification_failed");
    assert_eq!(passed_row["latestRunHostStatus"], "result_ready");
    assert_eq!(passed_row["lifecycleState"], "in_review");

    let detail = service
        .get(scope, failed_id, &DetailPage::default())
        .unwrap();
    assert_eq!(detail["runs"][0]["hostStatus"], "verification_failed");

    // Verify SQLite row was NOT rewritten by read-only projection.
    let raw_signal = service
        .read(scope, |read| {
            Ok(read.unwrap().run_summary_signal(failed_id)?)
        })
        .unwrap();
    assert_eq!(raw_signal.1.as_deref(), Some("result_ready"));

    // Write-side sync persists "verification_failed" on failure and restores "result_ready" on re-verify pass.
    assert!(
        service
            .sync_run_verification_status(scope, &failed_plan)
            .unwrap()
    );
    let synced_signal = service
        .read(scope, |read| {
            Ok(read.unwrap().run_summary_signal(failed_id)?)
        })
        .unwrap();
    assert_eq!(synced_signal.1.as_deref(), Some("verification_failed"));

    let mut recovered_plan = failed_plan.clone();
    recovered_plan["delegationOrigin"]["independentVerifier"] = json!("passed");
    recovered_plan["verificationReport"] = json!({"passed": true, "summary": "Re-verified"});
    supervisor.save_plan_json(&recovered_plan).unwrap();
    assert!(
        service
            .sync_run_verification_status(scope, &recovered_plan)
            .unwrap()
    );
    let restored = service.list(scope, &ListPage::default()).unwrap();
    let restored_row = restored["active"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["matterId"] == failed_id)
        .unwrap();
    assert_eq!(restored_row["latestRunHostStatus"], "result_ready");
    assert_eq!(restored_row["lifecycleState"], "in_review");

    // run_fact also writes hostStatus = "verification_failed" directly.
    let summary = supervisor.summarize(&failed_plan);
    let fact = super::execution::run_fact(&failed_plan, &summary, "write", 1);
    assert_eq!(fact["hostStatus"], "verification_failed");
    assert_eq!(fact["state"], "settled");
}

fn join_relative(root: &std::path::Path, relative: &str) -> std::path::PathBuf {
    relative
        .split('/')
        .fold(root.to_path_buf(), |path, part| path.join(part))
}

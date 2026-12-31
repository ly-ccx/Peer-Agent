use crate::{NativeProjectHost, test_model::*};
use peer_runtime::CancellationToken;
use serde_json::json;
use std::{fs, sync::Arc};
use tempfile::tempdir;

#[tokio::test]
async fn matter_review_followup_reuses_only_the_requested_frozen_commit() {
    for mode in ["same", "changed", "inherited"] {
        review_case(mode).await;
    }
}

#[cfg(all(target_os = "macos", feature = "local-daily"))]
#[tokio::test]
async fn redispatch_owner_peer_in_a_frozen_review_checkout() {
    review_case("redispatch").await;
}

async fn review_case(mode: &str) {
    use crate::{MessageSessionRequest, matter::RunBinding};
    use std::process::Command;

    {
        let home = tempdir().unwrap();
        let ws = tempdir().unwrap();
        let git = |args: &[&str]| {
            let output = Command::new("git")
                .current_dir(ws.path())
                .args(args)
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
            String::from_utf8(output.stdout).unwrap().trim().to_owned()
        };
        git(&["init"]);
        let commit = |version: &str| {
            fs::write(ws.path().join("readme.md"), version).unwrap();
            git(&["add", "readme.md"]);
            git(&[
                "-c",
                "user.name=Matter",
                "-c",
                "user.email=matter@example.test",
                "-c",
                "commit.gpgsign=false",
                "commit",
                "-m",
                version,
            ]);
            git(&["rev-parse", "HEAD"])
        };
        let before = commit("before");
        let after = commit("after");
        seed_injected_model(home.path());
        let host = NativeProjectHost::new(home.path(), "test", Some(1)).unwrap();
        let (entry, _) = host.bind_workspace(ws.path(), Some("Review")).unwrap();
        let scope = &entry.workspace_id;
        host.ensure_lease(scope).unwrap();
        let lease_epoch = host.lease_epoch(scope).expect("host lease epoch");
        let supervisor = host.supervisor();
        let (matter_id, session) =
            crate::matter::tests::frozen_review(&host, scope, ws.path(), &before);
        if mode == "redispatch" {
            use peer_protocol::LocalAccessLevel;
            let original = supervisor.find_plan_by_session(scope, &session).unwrap();
            let plan_id = original["planId"].as_str().unwrap();
            let task: peer_protocol::TaskAccess =
                serde_json::from_value(original["delegationOrigin"]["taskAccess"].clone()).unwrap();
            assert!(task.matches(scope, plan_id, &session, 0, true));
            let policy = peer_store::PolicyStore::new(home.path());
            let old = task.source.policy;
            let next = if old.access_level == LocalAccessLevel::FullLocal {
                LocalAccessLevel::RestrictedLocal
            } else {
                LocalAccessLevel::FullLocal
            };
            policy
                .update_existing(scope, old.revision, next, &crate::now_iso())
                .unwrap();
            let store = super::checkpoint::worker_store(home.path());
            let mutate = store.write(scope, |tx| {
                let mut c = tx.worker_checkpoint(plan_id)?.unwrap();
                c.resume["taskAccess"]["source"]["policy"]["accessLevel"] = json!(next);
                tx.checkpoint_worker(&session, &c)
            });
            assert!(mutate.is_err());
            // Re-open from the persisted plan even though the main chat
            // has moved on, and prove ordinary checkpoints remain writable.
            store
                .write(scope, |tx| {
                    let c = tx.worker_checkpoint(plan_id)?.unwrap();
                    assert_eq!(
                        c.resume["taskAccess"],
                        original["delegationOrigin"]["taskAccess"]
                    );
                    tx.checkpoint_worker(&session, &c)
                })
                .unwrap();
            let fresh = super::SessionSupervisor::new(home.path(), Some(1));
            let restored = fresh.find_plan_by_session(scope, &session).unwrap();
            let access =
                super::task_access::open(home.path(), &restored, scope, &session, true).unwrap();
            assert_eq!(access.snapshot().unwrap(), (old.access_level, old.revision));
        }
        supervisor.promote_queued(scope, true).unwrap();
        let worker = start_mock_server(vec![Box::new(|_| sse_text("Original review."))]);
        host.run_promoted_session(
            scope,
            &session,
            &mock_model(&worker.endpoint),
            None,
            &mut AutoAllowPermission,
            8,
            &CancellationToken::new(),
        )
        .await
        .unwrap();
        host.heartbeat_logical_input(scope, &lease_epoch).unwrap();
        let service = crate::matter::MatterService::new(home.path());
        service
            .pump(
                supervisor,
                scope,
                &host
                    .logical_main(&host.profiles().read(scope).unwrap())
                    .unwrap(),
            )
            .unwrap();
        let plan = supervisor.find_plan_by_session(scope, &session).unwrap();
        let frozen =
            std::path::Path::new(plan["deliveryBinding"]["worktreePath"].as_str().unwrap());
        let binding = |operation: &str, review_commit| RunBinding {
            roster: None,
            requested_contract: RunBinding::from_previous(
                &plan["delegationOrigin"],
                &plan["deliveryBinding"],
            )
            .unwrap()
            .requested_contract,
            matter_id: matter_id.clone(),
            operation_id: operation.into(),
            brief_revision: 1,
            execution_mode: "read_only_review",
            review_commit,
            context_handoff: None,
            handoff_commit: None,
            worker_title: None,
        };
        use peer_store::matter::v10 as db;
        let c = rusqlite::Connection::open_with_flags(
            home.path().join(peer_store::matter::MATTER_DATABASE),
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        )
        .unwrap();
        let (result,version,rv):(String,i64,i64)=c.query_row("SELECT t.result_id,t.version,r.version FROM matter_runs r JOIN matter_results t USING(run_id) WHERE r.session_id=? AND r.state='settled' AND t.finalization_status='pending'",[&session],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?))).unwrap();
        host.heartbeat_logical_input(scope, &lease_epoch).unwrap();
        let mut k = db::MatterKernelV10::open_live(home.path()).unwrap();
        let writer = k.workspace_writer_state(scope).unwrap().unwrap();
        let fence = db::Fence {
            workspace: scope,
            owner: &writer.owner,
            generation: writer.generation,
            now: chrono::Utc::now().timestamp_millis(),
        };
        let run = db::Run {
            matter: &matter_id,
            run: &session,
            version: rv,
            epoch: 0,
        };
        let claimed = k
            .claim_finalization(
                db::Operation {
                    fence,
                    key: "claim-review",
                },
                run,
                &result,
                version,
                fence.now + 10000,
            )
            .unwrap();
        let [seq, generation, lease_version]: [i64; 3] = serde_json::from_str(&claimed).unwrap();
        k.commit_finalization(
            db::Operation {
                fence,
                key: "close-review",
            },
            run,
            &result,
            version + 1,
            db::Lease {
                owner: fence.owner,
                seq,
                generation,
                version: lease_version,
            },
            &db::Conclusion {
                status: "no_reply",
                summary: None,
                error: None,
                action: None,
            },
        )
        .unwrap();
        #[cfg(all(target_os = "macos", feature = "local-daily"))]
        if mode == "redispatch" {
            let params = json!({"operationId":"review-followup","runId":session,
                "text":"Review follow-up 42","expectedEpoch":0});
            let send = |args: &serde_json::Value| {
                host.owner_workbench(scope, 1, "project.worker.send", args)
            };
            let reply = send(&params).unwrap();
            assert_eq!(reply["ok"], true);
            assert_eq!(reply["replayed"], false);
            assert_eq!(reply["reason"], "worker_followup_reserved");
            assert_eq!(reply["targetEpoch"], 1);
            assert_eq!(send(&params).unwrap()["replayed"], true);
            let renewed = supervisor.find_plan_by_session(scope, &session).unwrap();
            let task: peer_protocol::TaskAccess =
                serde_json::from_value(renewed["delegationOrigin"]["taskAccess"].clone()).unwrap();
            assert!(task.matches(
                scope,
                renewed["planId"].as_str().unwrap(),
                &session,
                1,
                true
            ));
            assert_eq!(
                task.source.policy,
                peer_store::PolicyStore::new(home.path())
                    .read_existing(scope)
                    .unwrap()
            );
            assert_ne!(
                plan["delegationOrigin"]["taskAccess"]["source"],
                json!(task.source)
            );
            let second = start_mock_server(vec![Box::new(|_| sse_text("Review concluded."))]);
            supervisor.promote_queued(scope, true).unwrap();
            host.run_promoted_session(
                scope,
                &session,
                &mock_model(&second.endpoint),
                None,
                &mut AutoAllowPermission,
                8,
                &CancellationToken::new(),
            )
            .await
            .unwrap();
            let requests = second.requests.lock().unwrap();
            assert_eq!(requests.len(), 1);
            let content = requests[0]["messages"].to_string();
            assert_eq!(content.matches("Review follow-up 42").count(), 1);
            assert!(content.contains("Original review."));
            assert!(
                requests[0]["messages"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|row| row["role"] == "user"
                        && row["content"].to_string().contains("Review follow-up 42"))
            );
            drop(requests);
            host.settle_worker_matter(scope);
            let next = supervisor.find_plan_by_session(scope, &session).unwrap();
            assert_eq!(next["delegationOrigin"]["followUpEpoch"], 1);
            assert_eq!(next["deliveryBinding"], plan["deliveryBinding"]);
            assert_ne!(next["checkpointRun"], plan["checkpointRun"]);
            assert_eq!(
                next["delegationOrigin"]["workerConversationId"],
                plan["delegationOrigin"]["workerConversationId"]
            );
            assert_eq!(send(&params).unwrap()["replayed"], true);
            return;
        }
        let followup = supervisor.message_matter_session(MessageSessionRequest {
            workspace_id: scope, session_id: &session, text: "Review the requested revision.",
            intent: "followup", expected_epoch: Some(0), anchor_message_ids: vec![], holds_lease: true,
            worker_model_selection: Some(json!({"providerName":"openai", "modelId": if mode == "inherited" {"new-model"} else {"mock-e2e-model"}})),
        }, binding("followup", match mode { "same" => Some(before.clone()), "changed" => Some(after.clone()), _ => None }), None, crate::supervisor::SessionMessageSender::ParentBot).unwrap();
        let actual = supervisor.read_plan(&followup.summary.plan_id).unwrap();
        let git = &actual["deliveryBinding"];
        assert_eq!(git["readOnlyReview"], true);
        assert_eq!(
            git["baselineCommit"].as_str(),
            Some(if mode == "changed" {
                after.as_str()
            } else {
                before.as_str()
            })
        );
        let checkout = std::path::Path::new(git["worktreePath"].as_str().unwrap());
        assert_eq!(
            fs::read_to_string(checkout.join("readme.md")).unwrap(),
            if mode == "changed" { "after" } else { "before" }
        );
        if mode == "same" {
            assert_eq!(followup.delivery, "resumed_followup");
            assert_eq!(followup.session_id, session);
            assert_eq!(followup.follow_up_epoch, 1);
        } else {
            assert_eq!(followup.delivery, "started_fresh");
            assert_ne!(followup.session_id, session);
            assert_ne!(checkout, frozen);
        }
    }
}

#[tokio::test]
async fn message_session_followup_reuses_checkpoint_and_increments_epoch() {
    use crate::MessageSessionRequest;
    for previous in ["result_ready", "accepted", "failed"] {
        let home = tempdir().unwrap();
        let ws = tempdir().unwrap();
        let host = NativeProjectHost::new(home.path(), "test", Some(1)).unwrap();
        let (entry, profile) = host.bind_workspace(ws.path(), Some("Follow Up")).unwrap();
        let ws_id = entry.workspace_id;
        let parent = profile.agent_conversation_id.unwrap();
        host.ensure_lease(&ws_id).unwrap();
        let child = spawn_autonomy_fixture(&host, &ws_id, &parent, ws.path());
        let supervisor = host.supervisor();
        supervisor.promote_queued(&ws_id, true).unwrap();
        let worker =
            start_mock_server(vec![
                Box::new(|_| sse_text("CHECKPOINT_FIRST_OUTPUT")),
                Box::new(|req| {
                    let messages = req["messages"].as_array().unwrap();
                    assert!(
                        messages.iter().any(|m| m["role"] == "assistant"
                            && m["content"] == "CHECKPOINT_FIRST_OUTPUT")
                    );
                    assert_eq!(
                        messages
                            .iter()
                            .filter(|m| m["role"] == "user"
                                && m["content"]
                                    .as_str()
                                    .is_some_and(|text| text.contains("Refine the last report.")))
                            .count(),
                        1,
                        "follow-up instruction should be delivered once without duplication"
                    );
                    assert!(messages.iter().any(|m| m["role"] == "user"
                        && m["content"].as_str().is_some_and(|text| {
                            text.contains("latest follow-up instruction recorded above")
                        })));
                    sse_text("CHECKPOINT_SECOND_OUTPUT")
                }),
            ]);
        let model = mock_model(&worker.endpoint);
        let cancel = CancellationToken::new();
        host.run_promoted_session(
            &ws_id,
            &child.session_id,
            &model,
            None,
            &mut AutoAllowPermission,
            8,
            &cancel,
        )
        .await
        .unwrap();
        let mut plan = supervisor.read_plan(&child.plan_id).unwrap();
        let worker_id = plan["delegationOrigin"]["workerConversationId"]
            .as_str()
            .unwrap()
            .to_owned();
        if previous == "failed" {
            plan["status"] = json!("failed");
            plan["runner"]["status"] = json!("failed");
            plan["delegationOrigin"]["phase"] = json!("failed");
        } else if previous == "accepted" {
            plan["resultAcceptance"] =
                json!({"acceptedAt": "2026-11-26T00:00:00Z", "acceptedBy": "policy"});
        }
        supervisor.save_plan_json(&plan).unwrap();
        let req = MessageSessionRequest {
            workspace_id: &ws_id,
            session_id: &child.session_id,
            text: "Refine the last report.",
            intent: "followup",
            expected_epoch: Some(0),
            anchor_message_ids: vec![],
            worker_model_selection: Some(
                json!({"providerName": "openai", "modelId": "mock-e2e-model"}),
            ),
            holds_lease: true,
        };
        let resumed = supervisor.message_session_full(req.clone()).unwrap();
        assert_eq!(resumed.delivery, "resumed_followup");
        assert_eq!(resumed.session_id, child.session_id);
        assert_eq!(resumed.conversation_id, worker_id);
        assert_eq!(resumed.follow_up_epoch, 1);
        assert_eq!(resumed.summary.status, "queued");
        assert_eq!(
            supervisor.message_session_full(req).unwrap_err().code,
            "follow_up_claimed"
        );
        let plan = supervisor.read_plan(&child.plan_id).unwrap();
        assert_eq!(
            plan["delegationOrigin"]["followUpHistory"][0]["previousStatus"],
            previous
        );
        assert_eq!(
            plan["delegationOrigin"]["followUpHistory"][0]["workerOutputPreview"],
            "CHECKPOINT_FIRST_OUTPUT"
        );
        assert!(plan["resultAcceptance"].is_null());
        supervisor.promote_queued(&ws_id, true).unwrap();
        host.run_promoted_session(
            &ws_id,
            &child.session_id,
            &model,
            None,
            &mut AutoAllowPermission,
            8,
            &cancel,
        )
        .await
        .unwrap();
        let plan = supervisor.read_plan(&child.plan_id).unwrap();
        assert_eq!(plan["delegationOrigin"]["workerConversationId"], worker_id);
        assert_eq!(
            plan["delegationOrigin"]["lastWorkerOutput"],
            "CHECKPOINT_SECOND_OUTPUT"
        );
        assert!(plan["delegationOrigin"]["followUpPrompt"].is_null());
        assert_eq!(worker.requests.lock().unwrap().len(), 2);
    }
}

#[tokio::test]
async fn message_session_followup_falls_back_to_started_fresh_on_model_change_or_missing_checkpoint()
 {
    use crate::MessageSessionRequest;
    for has_checkpoint in [true, false] {
        let home = tempdir().unwrap();
        let ws = tempdir().unwrap();
        let host = NativeProjectHost::new(home.path(), "test", Some(1)).unwrap();
        let (entry, profile) = host.bind_workspace(ws.path(), Some("Fresh")).unwrap();
        let ws_id = entry.workspace_id;
        let parent = profile.agent_conversation_id.unwrap();
        host.ensure_lease(&ws_id).unwrap();
        let child = spawn_autonomy_fixture(&host, &ws_id, &parent, ws.path());
        let supervisor = host.supervisor();
        if has_checkpoint {
            supervisor.promote_queued(&ws_id, true).unwrap();
            let worker =
                start_mock_server(vec![Box::new(|_| sse_text("Prior result for handoff."))]);
            host.run_promoted_session(
                &ws_id,
                &child.session_id,
                &mock_model(&worker.endpoint),
                None,
                &mut AutoAllowPermission,
                8,
                &CancellationToken::new(),
            )
            .await
            .unwrap();
        } else {
            supervisor
                .fail_session(
                    &ws_id,
                    &child.session_id,
                    "model_timeout",
                    "No checkpoint",
                    true,
                )
                .unwrap();
        }
        let req = MessageSessionRequest {
            workspace_id: &ws_id,
            session_id: &child.session_id,
            text: "Please revisit the result.",
            intent: "followup",
            expected_epoch: Some(0),
            anchor_message_ids: vec![],
            worker_model_selection: has_checkpoint
                .then(|| json!({"providerName":"openai","modelId":"other-model"})),
            holds_lease: true,
        };
        let fresh = supervisor.message_session_full(req.clone()).unwrap();
        assert_eq!(fresh.delivery, "started_fresh");
        assert_ne!(fresh.session_id, child.session_id);
        assert_eq!(
            fresh.predecessor_session_id.as_deref(),
            Some(child.session_id.as_str())
        );
        let next = supervisor.read_plan(&fresh.summary.plan_id).unwrap();
        assert_eq!(next["delegationOrigin"]["supersedes"], child.session_id);
        assert!(
            next["goal"]
                .as_str()
                .unwrap()
                .contains("Please revisit the result.")
        );
        if has_checkpoint {
            assert!(
                next["goal"]
                    .as_str()
                    .unwrap()
                    .contains("Prior result for handoff.")
            );
        }
        let err = supervisor.message_session_full(req).unwrap_err();
        assert_eq!(err.code, "session_superseded");
        assert!(err.detail.contains(&fresh.session_id));
    }
}

#[tokio::test]
async fn message_session_amend_steers_running_session() {
    let home = tempdir().unwrap();
    let ws = tempdir().unwrap();
    fs::write(ws.path().join("README.md"), "# Demonstration").unwrap();
    let host = Arc::new(NativeProjectHost::new(home.path(), "test", Some(1)).unwrap());
    let (entry, profile) = host.bind_workspace(ws.path(), Some("Steer")).unwrap();
    let ws_id = entry.workspace_id;
    let parent = host.logical_main(&profile).unwrap();
    host.ensure_lease(&ws_id).unwrap();
    let child = spawn_autonomy_fixture(&host, &ws_id, &parent, ws.path());
    let supervisor = host.supervisor();
    supervisor.promote_queued(&ws_id, true).unwrap();
    let steer_workspace = ws_id.clone();
    let steer_session = child.session_id.clone();
    let steer_host = Arc::clone(&host);
    let server = start_mock_server(vec![
        Box::new(move |_| {
            let delivery = steer_host
                .supervisor()
                .message_session_full(crate::MessageSessionRequest {
                    workspace_id: &steer_workspace,
                    session_id: &steer_session,
                    text: "Focus on the document title.",
                    intent: "amend",
                    expected_epoch: Some(0),
                    anchor_message_ids: vec![],
                    worker_model_selection: None,
                    holds_lease: true,
                })
                .unwrap();
            assert_eq!(delivery.delivery, "steered");
            sse_tool_call("worker-read", "read_file", &json!({"path":"README.md"}))
        }),
        Box::new(|req| {
            let messages = req["messages"].as_array().unwrap();
            assert!(messages.iter().any(|m| m["role"] == "tool"));
            assert_eq!(messages.last().unwrap()["role"], "user");
            assert_eq!(
                messages.last().unwrap()["content"],
                "Focus on the document title."
            );
            sse_text("The title is Demonstration.")
        }),
    ]);
    host.run_promoted_session(
        &ws_id,
        &child.session_id,
        &mock_model(&server.endpoint),
        None,
        &mut AutoAllowPermission,
        8,
        &CancellationToken::new(),
    )
    .await
    .unwrap();
    let plan = supervisor.read_plan(&child.plan_id).unwrap();
    assert_eq!(plan["delegationOrigin"]["pendingSteerSeq"], 1);
    assert_eq!(
        plan["delegationOrigin"]["lastWorkerOutput"],
        "The title is Demonstration."
    );
    let conversation = plan["delegationOrigin"]["workerConversationId"]
        .as_str()
        .unwrap();
    let history = host
        .conversations()
        .read_committed(conversation, None, 1024 * 1024)
        .unwrap();
    assert_eq!(
        history
            .history
            .messages
            .iter()
            .filter(|m| m["kind"] == "user_correction" && m["steerSeq"] == 1)
            .count(),
        1
    );
    assert_eq!(server.requests.lock().unwrap().len(), 2);
}

#[test]
fn message_session_followup_rejects_stale_expected_epoch_and_cancelled_or_superseded() {
    let home = tempdir().unwrap();
    let ws = tempdir().unwrap();
    let host = NativeProjectHost::new(home.path(), "test", Some(1)).unwrap();
    let (entry, profile) = host.bind_workspace(ws.path(), Some("Admission")).unwrap();
    let ws_id = entry.workspace_id;
    host.ensure_lease(&ws_id).unwrap();
    let child = spawn_autonomy_fixture(
        &host,
        &ws_id,
        &profile.agent_conversation_id.unwrap(),
        ws.path(),
    );
    let supervisor = host.supervisor();
    let mut plan = supervisor.read_plan(&child.plan_id).unwrap();
    let request = crate::MessageSessionRequest {
        workspace_id: &ws_id,
        session_id: &child.session_id,
        text: "Follow up",
        intent: "followup",
        expected_epoch: Some(1),
        anchor_message_ids: vec![],
        worker_model_selection: None,
        holds_lease: true,
    };
    assert_eq!(
        supervisor
            .message_session_full(request.clone())
            .unwrap_err()
            .code,
        "follow_up_claimed"
    );
    plan["status"] = json!("cancelled");
    supervisor.save_plan_json(&plan).unwrap();
    assert_eq!(
        supervisor
            .message_session_full(request.clone())
            .unwrap_err()
            .code,
        "session_cancelled"
    );
    plan["delegationOrigin"]["supersededBy"] = json!("replacement");
    supervisor.save_plan_json(&plan).unwrap();
    let err = supervisor.message_session_full(request).unwrap_err();
    assert_eq!(err.code, "session_superseded");
    assert!(err.detail.contains("replacement"));
}

#[tokio::test]
async fn subtask_messages_persist_sender_role_and_kind_and_survive_public_window_read() {
    use crate::MessageSessionRequest;

    let home = tempdir().unwrap();
    let ws = tempdir().unwrap();
    let host = NativeProjectHost::new(home.path(), "test", Some(1)).unwrap();
    let (entry, profile) = host.bind_workspace(ws.path(), Some("Sender Meta")).unwrap();
    let ws_id = entry.workspace_id;
    let parent = host.logical_main(&profile).unwrap();
    host.ensure_lease(&ws_id).unwrap();

    let child = spawn_autonomy_fixture(&host, &ws_id, &parent, ws.path());
    let supervisor = host.supervisor();

    // 1. Initial brief-{session_id} carries parent_bot / task_brief with role=user.
    let brief_page = host
        .conversations()
        .read_public_conversation_window(&child.session_id, None, None, true)
        .unwrap()
        .unwrap();
    let brief_row = brief_page["window"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["id"] == format!("brief-{}", child.session_id))
        .expect("brief row");
    assert_eq!(brief_row["role"], "user");
    assert_eq!(brief_row["senderRole"], "parent_bot");
    assert_eq!(brief_row["senderKind"], "task_brief");

    // 2. Active steer from parent bot vs user writes distinct senderRole / senderKind.
    supervisor
        .deliver_session_message(
            MessageSessionRequest {
                workspace_id: &ws_id,
                session_id: &child.session_id,
                text: "Parent guidance while queued.",
                intent: "amend",
                expected_epoch: Some(0),
                anchor_message_ids: vec![],
                worker_model_selection: None,
                holds_lease: true,
            },
            Some((&parent, false)),
            &[],
            &Default::default(),
            None,
        )
        .unwrap();
    supervisor
        .message_session_full(MessageSessionRequest {
            workspace_id: &ws_id,
            session_id: &child.session_id,
            text: "User direct question while queued.",
            intent: "amend",
            expected_epoch: Some(0),
            anchor_message_ids: vec![],
            worker_model_selection: None,
            holds_lease: true,
        })
        .unwrap();

    let mailbox_page = host
        .conversations()
        .read_public_conversation_window(&child.session_id, None, None, true)
        .unwrap()
        .unwrap();
    let mailbox_rows = mailbox_page["window"].as_array().unwrap();
    let parent_steer_row = mailbox_rows
        .iter()
        .find(|row| row["content"] == "Parent guidance while queued.")
        .expect("parent steer row");
    assert_eq!(parent_steer_row["role"], "user");
    assert_eq!(parent_steer_row["senderRole"], "parent_bot");
    assert_eq!(parent_steer_row["senderKind"], "parent_steer");

    let user_steer_row = mailbox_rows
        .iter()
        .find(|row| row["content"] == "User direct question while queued.")
        .expect("user steer row");
    assert_eq!(user_steer_row["role"], "user");
    assert_eq!(user_steer_row["senderRole"], "user");
    assert_eq!(user_steer_row["senderKind"], "user_followup");

    // 3. Run worker to completion, then test parent follow-up vs user follow-up on worker conversation.
    supervisor.promote_queued(&ws_id, true).unwrap();
    let worker = start_mock_server(vec![
        Box::new(|_| sse_text("FIRST_DONE")),
        Box::new(|_| sse_text("SECOND_DONE")),
    ]);
    let model = mock_model(&worker.endpoint);
    let cancel = CancellationToken::new();
    host.run_promoted_session(
        &ws_id,
        &child.session_id,
        &model,
        None,
        &mut AutoAllowPermission,
        8,
        &cancel,
    )
    .await
    .unwrap();

    let plan = supervisor.read_plan(&child.plan_id).unwrap();
    let worker_cid = plan["delegationOrigin"]["workerConversationId"]
        .as_str()
        .unwrap()
        .to_owned();
    let worker_page = host
        .conversations()
        .read_public_conversation_window(&worker_cid, None, None, true)
        .unwrap()
        .unwrap();
    let opening_worker_msg = worker_page["window"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| {
            row["role"] == "user"
                && row["content"]
                    .as_str()
                    .is_some_and(|c| c.starts_with("Delegated Task:"))
        })
        .expect("opening delegated task row");
    assert_eq!(opening_worker_msg["senderRole"], "parent_bot");
    assert_eq!(opening_worker_msg["senderKind"], "task_brief");

    // Parent bot follow-up on finished session -> parent_bot / parent_steer.
    supervisor
        .deliver_session_message(
            MessageSessionRequest {
                workspace_id: &ws_id,
                session_id: &child.session_id,
                text: "Parent follow-up check.",
                intent: "followup",
                expected_epoch: Some(0),
                anchor_message_ids: vec![],
                worker_model_selection: Some(
                    json!({"providerName": "openai", "modelId": "mock-e2e-model"}),
                ),
                holds_lease: true,
            },
            Some((&parent, false)),
            &[],
            &Default::default(),
            None,
        )
        .unwrap();
    supervisor.promote_queued(&ws_id, true).unwrap();
    host.run_promoted_session(
        &ws_id,
        &child.session_id,
        &model,
        None,
        &mut AutoAllowPermission,
        8,
        &cancel,
    )
    .await
    .unwrap();

    // User follow-up on finished session -> user / user_followup.
    supervisor
        .message_session_full(MessageSessionRequest {
            workspace_id: &ws_id,
            session_id: &child.session_id,
            text: "User follow-up check.",
            intent: "followup",
            expected_epoch: Some(1),
            anchor_message_ids: vec![],
            worker_model_selection: Some(
                json!({"providerName": "openai", "modelId": "mock-e2e-model"}),
            ),
            holds_lease: true,
        })
        .unwrap();

    let after_page = host
        .conversations()
        .read_public_conversation_window(&worker_cid, None, None, true)
        .unwrap()
        .unwrap();
    let after_rows = after_page["window"].as_array().unwrap();
    let parent_followup_row = after_rows
        .iter()
        .find(|row| row["content"] == "Parent follow-up check.")
        .expect("parent followup row");
    assert_eq!(parent_followup_row["role"], "user");
    assert_eq!(parent_followup_row["senderRole"], "parent_bot");
    assert_eq!(parent_followup_row["senderKind"], "parent_steer");

    let user_followup_row = after_rows
        .iter()
        .find(|row| row["content"] == "User follow-up check.")
        .expect("user followup row");
    assert_eq!(user_followup_row["role"], "user");
    assert_eq!(user_followup_row["senderRole"], "user");
    assert_eq!(user_followup_row["senderKind"], "user_followup");
}

#[test]
fn matter_deliver_run_message_preserves_parent_bot_vs_owner_sender_metadata() {
    use crate::matter::{LiveDispatch, MatterService};

    let home = tempdir().unwrap();
    let ws = tempdir().unwrap();
    let host = NativeProjectHost::new(home.path(), "test", Some(1)).unwrap();
    let (entry, profile) = host
        .bind_workspace(ws.path(), Some("Matter Sender"))
        .unwrap();
    let scope = entry.workspace_id;
    let parent = profile.agent_conversation_id.unwrap();
    host.ensure_lease(&scope).unwrap();

    let service = MatterService::new(home.path());
    let turn = LiveDispatch {
        scope: &scope,
        workspace: ws.path(),
        conversation_id: &parent,
        anchors: &["anchor-1".to_owned()],
        holds_lease: true,
    };
    let created = service
        .dispatch_supervised(
            host.supervisor(),
            &turn,
            &json!({
                "operationId": "op-create-sender",
                "title": "Check sender metadata",
                "goal": "Verify parent vs owner message metadata",
                "doneMeans": "Both sender roles are persisted accurately",
                "deliveryContract":"research_report","specBody": "Verify senderRole and senderKind for parent_bot and owner.",
                "isolation": "none",
            }),
        )
        .unwrap();
    let matter_id = created["matterId"].as_str().unwrap();
    let run_id = created["runId"].as_str().unwrap();

    // Parent bot posts a revision/steering note delivered to the active run.
    let (parent_event, _) = service
        .post_supervised_with_delivery(
            host.supervisor(),
            &scope,
            true,
            &json!({
                "matterId": matter_id,
                "operationId": "op-parent-reply",
                "kind": "revision_request",
                "body": "Parent bot steering note",
            }),
        )
        .unwrap();
    assert_eq!(parent_event["ok"], true);

    // Owner (user) requests a revision delivered to the active run.
    let owner_event = service
        .request_revision_with_supervisor(
            host.supervisor(),
            &scope,
            &json!({
                "matterId": matter_id,
                "operationId": "op-owner-rev",
                "body": "User revision follow-up",
            }),
            true,
        )
        .unwrap();
    assert_eq!(owner_event["ok"], true);

    let page = host
        .conversations()
        .read_public_conversation_window(run_id, None, None, true)
        .unwrap()
        .unwrap();
    let rows = page["window"].as_array().unwrap();
    let parent_row = rows
        .iter()
        .find(|row| {
            row["content"]
                .as_str()
                .is_some_and(|c| c.contains("Parent bot steering note"))
        })
        .expect("parent matter steer row");
    assert_eq!(parent_row["role"], "user");
    assert_eq!(parent_row["senderRole"], "parent_bot");
    assert_eq!(parent_row["senderKind"], "parent_steer");

    let owner_row = rows
        .iter()
        .find(|row| {
            row["content"]
                .as_str()
                .is_some_and(|c| c.contains("User revision follow-up"))
        })
        .expect("owner revision row");
    assert_eq!(owner_row["role"], "user");
    assert_eq!(owner_row["senderRole"], "user");
    assert_eq!(owner_row["senderKind"], "user_followup");
}

mod property_epochs;

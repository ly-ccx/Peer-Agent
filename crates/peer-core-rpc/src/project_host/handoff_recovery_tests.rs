use super::*;
use crate::{CoreEngine, CoreServerConfig};
use peer_project_agent::NativeProjectHost;
use std::fs;

#[allow(dead_code)]
#[path = "../../../peer-project-agent/tests/support/project_agent_model.rs"]
pub(super) mod fixture;
use fixture::*;
#[path = "../../../peer-project-agent/tests/support/legacy_run.rs"]
pub(super) mod legacy_run;
use legacy_run::seed_active_run;

#[tokio::test]
async fn handoff_matter_question_recovers_once_and_resumes_frozen_worker() {
    for (historical, missing) in [(false, false), (true, false), (false, true)] {
        let home = tempfile::tempdir().unwrap();
        let ws = tempfile::tempdir().unwrap();
        fs::write(ws.path().join("readme.md"), "readme").unwrap();
        if missing {
            peer_store::ExecutionResourceStore::open_or_initialize(home.path()).unwrap();
            for args in [
                vec!["init", "-b", "main"],
                vec!["add", "readme.md"],
                vec![
                    "-c",
                    "user.name=Test",
                    "-c",
                    "user.email=test@example.invalid",
                    "-c",
                    "commit.gpgsign=false",
                    "commit",
                    "-m",
                    "seed",
                ],
            ] {
                assert!(
                    std::process::Command::new("git")
                        .current_dir(ws.path())
                        .args(args)
                        .output()
                        .unwrap()
                        .status
                        .success()
                );
            }
        }
        let cancel = CancellationToken::new();
        let worker = start_mock_server(vec![
            Box::new(|_| {
                sse_tool_call(
                    "ask",
                    "request_parent_input",
                    &json!({"question":"Which path?"}),
                )
            }),
            Box::new(|request| {
                assert!(
                    request["messages"]
                        .to_string()
                        .contains("Use root readme.md")
                );
                sse_tool_call("after-answer", "read_file", &json!({"path":"readme.md"}))
            }),
            Box::new(|request| {
                assert!(request["messages"].to_string().contains("readme"));
                sse_text("Root readme.md exists.")
            }),
        ]);
        let base = worker.endpoint.trim_end_matches("/chat/completions");
        fs::write(home.path().join("llm-providers.json"),json!({"version":2,
            "channels":[{"id":"group","provider":"openai","channelId":"openai-compatible","authMethod":"api_key","baseUrl":base}],
            "models":[{"id":"entry","model":"mock-e2e-model","groupId":"group","enabled":true}]}).to_string()).unwrap();
        let engine = CoreEngine::new(
            CoreServerConfig::new("test", home.path().into()),
            cancel.clone(),
            None,
        )
        .unwrap();
        let runtime = &engine.project_host;
        let host = &runtime.host;
        let (entry, mut profile) = host.bind_workspace(ws.path(), Some("Bot")).unwrap();
        let workspace = entry.workspace_id;
        let root = profile.agent_conversation_id.clone().unwrap();
        host.ensure_lease(&workspace).unwrap();
        let parent = "handoff-main";
        let at = peer_project_agent::now_iso();
        let matter = peer_project_agent::matter::MatterService::new(home.path())
            .create_user(
                &workspace,
                "create",
                serde_json::from_value(
                    json!({"title":"Check","goal":"Resolve path","doneMeans":"Answer received"}),
                )
                .unwrap(),
            )
            .unwrap();
        let thread = matter.receipt["matterId"].as_str().unwrap();
        for (id, role, owner) in [
            ("middle", "project_agent", None),
            (parent, "project_agent", None),
            (thread, "matter_thread", Some(root.as_str())),
        ] {
            if missing && id == thread {
                continue;
            }
            host.conversations()
                .create_project_conversation(
                    &peer_store::NewProjectConversation {
                        id: Some(id),
                        title: "Test",
                        workspace_id: &workspace,
                        workspace_path: None,
                        role,
                        parent_conversation_id: owner,
                        mode: "project_agent",
                        created_at: &at,
                    },
                    None,
                    None,
                )
                .unwrap();
        }
        host.conversations()
            .fixture_edit_metadata(parent, |row| row["directConversationRoot"] = json!(root))
            .unwrap();
        host.conversations()
            .fixture_edit_metadata("middle", |row| {
                row["directConversationRoot"] = json!(root);
                row["handoffDestinationId"] = json!(parent);
            })
            .unwrap();
        host.conversations()
            .fixture_edit_metadata(&root, |row| {
                row["mode"] = json!("chat");
                row["handoffDestinationId"] = json!("middle");
            })
            .unwrap();
        profile.active_conversation_id = Some(parent.into());
        host.profiles().save(profile).unwrap();
        if missing {
            cancelled_notice(host, home.path(), &workspace, parent);
        }
        let session = spawn_readme_session(host, &workspace, parent, ws.path(), missing);
        seed_active_run(
            home.path(),
            &workspace,
            thread,
            &session.session_id,
            &session.plan_id,
        );
        let mut plan = host.supervisor().read_plan(&session.plan_id).unwrap();
        if missing {
            assert_eq!(
                plan["deliveryBinding"]["executionIsolation"], "worktree",
                "{}",
                plan["deliveryBinding"]
            );
        }
        let origin = &mut plan["delegationOrigin"];
        origin["matterId"] = json!(thread);
        origin["matterThreadConversationId"] = json!(thread);
        origin["modelSelection"]["worker"] = json!({"modelProviderId":"entry","modelId":"mock-e2e-model","providerId":"group","family":"openai","reasoningEffort":"off","fastMode":false});
        host.supervisor().save_plan_json(&plan).unwrap();
        host.supervisor().promote_queued(&workspace, true).unwrap();
        let model = runtime
            .load_worker_model(&workspace, &plan["delegationOrigin"], &cancel)
            .await
            .unwrap();
        let episode = host
            .run_promoted_session(
                &workspace,
                &session.session_id,
                &model,
                None,
                &mut AutoAllowPermission,
                8,
                &cancel,
            )
            .await
            .unwrap();
        assert_eq!(episode.status, "waiting_agent");
        let query = peer_protocol::CoordinationLogQuery {
            workspace_id: workspace.clone(),
            session_id: None,
            follow_up_epoch: None,
            matter_id: Some(thread.into()),
            before_cursor: None,
            limit: None,
        };
        let log = || peer_project_agent::coordination_log(home.path(), &query);
        let before = log().unwrap();
        assert_eq!(before.items.len(), 1);
        assert_eq!(before.items[0].matter_id.as_deref(), Some(thread));
        host.conversations()
            .fixture_edit_metadata(&root, |row| row["handoffDestinationId"] = Value::Null)
            .unwrap();
        assert_eq!(log().unwrap_err().code, "out_of_scope");
        host.conversations()
            .fixture_edit_metadata(&root, |row| row["handoffDestinationId"] = json!("middle"))
            .unwrap();
        let batch = host.inbox().take_batch(&workspace, i64::MAX, true);
        host.inbox()
            .commit_batch(&workspace, batch.through_seq, true)
            .unwrap();
        assert!(!host.inbox().has_pending(&workspace));
        assert!(!host.inputs().has_pending(&workspace));
        assert!(host.has_pending_wake_work(&workspace));
        assert!(host.has_pending_wake_work(&workspace));
        assert_eq!(
            host.conversations()
                .read_metadata(thread)
                .unwrap()
                .metadata
                .is_none(),
            missing
        );
        let worker_id = host.supervisor().read_plan(&session.plan_id).unwrap()["delegationOrigin"]
            ["workerConversationId"]
            .as_str()
            .unwrap()
            .to_owned();
        let target = session.session_id.clone();
        let request_id = before.items[0].request_id.clone().unwrap();
        let state = host.coordination().read_state(&workspace).unwrap();
        let question = &state["agentRequests"][&request_id];
        let checkpoint = host
            .conversations()
            .read_conversation_execution(&worker_id)
            .unwrap()
            .unwrap();
        assert_eq!(question["checkpointRef"], checkpoint.identity.stream_id);
        assert_eq!(question["binding"]["followUpEpoch"], 0);
        assert_eq!(question["status"], "open");
        assert!(
            peer_store::matter::MatterStore::new(home.path())
                .read(&workspace, |read| read.unwrap().outbox(100))
                .unwrap()
                .is_empty()
        );
        let expected = request_id.clone();
        let bot = start_mock_server(vec![
            Box::new(move |req| {
                assert!(req["messages"].to_string().contains(&expected));
                assert!(req["messages"].to_string().contains("<worker_question>"));
                sse_tool_call("ops", "activate_skill_pack", &json!({"pack":"session_ops"}))
            }),
            Box::new(move |_| {
                sse_tool_call(
                    "answer",
                    "message_session",
                    &json!({"sessionId":target,"requestId":request_id,"expectedRequestRevision":1,"intent":"answer","text":"Use root readme.md"}),
                )
            }),
            Box::new(|_| sse_text("NO_REPLY")),
        ]);
        host.close();
        if missing {
            use super::wake_tests::{start_engine, wait_for_pump_exit};
            let bot_loader = super::wake_tests::mock_loopback_loader(bot.endpoint.clone());
            let requests = bot.requests.clone();
            let loader: ModelLoader = Arc::new(move |home, id, effort, fast, cancel| {
                if requests.lock().unwrap().len() < 3 {
                    return bot_loader(home, id, effort, fast, cancel);
                }
                let model = model.clone();
                Box::pin(async move {
                    Ok(crate::ResolvedTurnModel {
                        model,
                        provider_id: "entry".into(),
                        effort: "off".into(),
                    })
                })
            });
            let cold = start_engine(home.path(), Some(loader));
            let rt = &cold.project_host;
            rt.reconcile_all_active_bots().await;
            // A concurrent heartbeat must share the startup pump claim.
            rt.wake_workspace_from_heartbeat(&workspace);
            rt.wake_workspace_from_heartbeat(&workspace);
            wait_for_pump_exit(rt, &workspace).await;
            let after = log().unwrap();
            assert_eq!(after.items.len(), 2, "{:?}", after.items);
            assert_eq!(after.items[1].request_id, before.items[0].request_id);
            assert_eq!(
                after.items[1].kind,
                peer_protocol::CoordinationExchangeKind::ParentAnswer
            );
            let meta = rt
                .host
                .conversations()
                .read_metadata(thread)
                .unwrap()
                .metadata
                .unwrap();
            assert_eq!(meta["parentConversationId"], root);
            assert_eq!(meta["role"], "matter_thread");
            tokio::time::timeout(std::time::Duration::from_secs(15), async {
                while worker.requests.lock().unwrap().len() < 3 {
                    tokio::time::sleep(std::time::Duration::from_millis(25)).await;
                }
            })
            .await
            .unwrap_or_else(|_| {
                panic!(
                    "worker requests {}, plan {:?}",
                    worker.requests.lock().unwrap().len(),
                    rt.host.supervisor().read_plan(&session.plan_id).unwrap()["runner"]
                )
            });
            let rows = rt
                .host
                .conversations()
                .read_execution_history(&worker_id)
                .unwrap()
                .history
                .messages;
            assert_eq!(
                rows.iter().filter(|m| m["kind"] == "agent_answer").count(),
                1
            );
            let result = |name: &str| {
                rows.iter()
                    .find(|m| {
                        m["segments"].as_array().is_some_and(|parts| {
                            parts
                                .iter()
                                .any(|p| p["tool"] == name && p["result"]["status"] == "success")
                        })
                    })
                    .unwrap()
            };
            // The original stream is the CAS checkpoint. A resumed execution
            // allocates a fresh turn stream on the same worker conversation.
            assert_eq!(
                result("request_parent_input")["streamId"],
                question["checkpointRef"]
            );
            let resumed = rt
                .host
                .conversations()
                .read_conversation_execution(&worker_id)
                .unwrap()
                .unwrap();
            assert_eq!(result("read_file")["streamId"], resumed.identity.stream_id);
            assert!(
                rows.iter()
                    .any(|m| m["senderKind"] == "parent_steer" && m["kind"] != "agent_answer")
            );
            assert_eq!(
                rows.iter()
                    .filter(|m| m["senderKind"] == "task_brief")
                    .count(),
                1
            );
            assert!(rt.host.supervisor().read_plan(&session.plan_id).unwrap()["delegationOrigin"]["agentWaitMessageId"].is_null());
            let state = rt.host.coordination().read_state(&workspace).unwrap();
            assert!(
                state["parentCoordination"]["wakes"]
                    .as_object()
                    .unwrap()
                    .values()
                    .any(|w| w["seq"] == "39" && w["observedSeq"] == "36")
            );
            assert!(
                rt.host
                    .conversations()
                    .read_execution_history(parent)
                    .unwrap()
                    .history
                    .messages
                    .iter()
                    .all(|m| m["kind"] != "agent_reply")
            );
            for _ in 0..3 {
                assert!(
                    !rt.host
                        .settle_held_coordination(&workspace, parent)
                        .unwrap()
                );
                let state = rt.host.coordination().read_state(&workspace).unwrap();
                assert!(
                    state["parentCoordination"]["wakes"]
                        .as_object()
                        .unwrap()
                        .values()
                        .all(|w| w["kind"] != "worker_question" || w["seq"] == w["observedSeq"])
                );
                assert_eq!(log().unwrap().items.len(), 2);
            }
            cold.shutdown_and_drain().await;
            assert_eq!(bot.requests.lock().unwrap().len(), 3);
            continue;
        }
        let host = NativeProjectHost::new(home.path(), "test", Some(2)).unwrap();
        host.ensure_lease(&workspace).unwrap();
        for _ in 0..3 {
            let tick = host
                .tick_foreground(&workspace, &mock_model(&bot.endpoint), json!({}), &cancel)
                .await
                .unwrap();
            if !tick.promoted_session_ids.is_empty() {
                assert_eq!(tick.promoted_session_ids, vec![session.session_id.clone()]);
                break;
            }
        }
        let meta = host
            .conversations()
            .read_metadata(thread)
            .unwrap()
            .metadata
            .unwrap();
        assert_eq!(meta["parentConversationId"], root);
        assert_eq!(meta["role"], "matter_thread");
        let after = log().unwrap();
        assert_eq!(after.items.len(), 2);
        assert_eq!(before.items[0].seq, after.items[0].seq);
        assert_eq!(before.items[0].request_id, after.items[1].request_id);
        assert_eq!(after.items[1].matter_id.as_deref(), Some(thread));
        assert_eq!(
            after.items[1].kind,
            peer_protocol::CoordinationExchangeKind::ParentAnswer
        );
        let mut plan = host.supervisor().read_plan(&session.plan_id).unwrap();
        let origin = &mut plan["delegationOrigin"];
        assert_eq!(
            origin["runtimeAdmission"]["identity"]["modelProviderId"],
            "entry"
        );
        if historical {
            for key in ["providerId", "family"] {
                origin["modelSelection"]["worker"]
                    .as_object_mut()
                    .unwrap()
                    .remove(key);
            }
        }
        let resumed = runtime
            .load_worker_model(&workspace, origin, &cancel)
            .await
            .unwrap();
        let episode = host
            .run_promoted_session(
                &workspace,
                &session.session_id,
                &resumed,
                None,
                &mut AutoAllowPermission,
                8,
                &cancel,
            )
            .await
            .unwrap();
        assert_eq!(episode.status, "completed");
        assert_eq!(log().unwrap().items.len(), 2);
        host.close();
    }
}

#[tokio::test]
async fn worker_recovery_validates_real_catalog_without_default_fallback() {
    let home = tempfile::tempdir().unwrap();
    let cancel = CancellationToken::new();
    let engine = CoreEngine::new(
        CoreServerConfig::new("test", home.path().into()),
        cancel.clone(),
        None,
    )
    .unwrap();
    let host = &engine.project_host;
    let file = home.path().join("llm-providers.json");
    let config = json!({"version":2,"channels":[{"id":"group","provider":"openai","channelId":"openai-compatible","authMethod":"api_key","baseUrl":"http://127.0.0.1:9/v1"}],
          "models":[{"id":"default","model":"other","groupId":"group","isDefault":true},{"id":"entry","model":"worker","groupId":"group","enabled":true}]});
    std::fs::write(&file, config.to_string()).unwrap();
    let mut origin = json!({"executionGeneration":"g","followUpEpoch":2,"modelSelection":{"worker":{
            "providerId":"group","family":"openai","modelProviderId":"entry","modelId":"worker","reasoningEffort":"off","fastMode":false}}});
    host.load_worker_model("ws", &origin, &cancel)
        .await
        .unwrap();
    origin["runtimeAdmission"] = json!({"generation":"g","epoch":2,"identity":{"runRuntimeKind":"peer","runtimeInstanceId":"local:peer","modelProviderId":"entry","model":"worker","effort":"off","runId":"r","turnId":"t","attemptId":"a"}});
    for missing in [false, true] {
        let mut snapshot = origin.clone();
        if missing {
            for key in ["providerId", "family"] {
                snapshot["modelSelection"]["worker"]
                    .as_object_mut()
                    .unwrap()
                    .remove(key);
            }
        }
        std::fs::write(&file, config.to_string()).unwrap();
        let model = host
            .load_worker_model("ws", &snapshot, &cancel)
            .await
            .unwrap();
        assert_eq!(model.provider_id(), "entry");
        for change in [
            "disabled",
            "deleted",
            "renamed",
            "drift",
            "duplicate",
            "channel",
        ] {
            let mut broken = config.clone();
            match change {
                "disabled" => broken["models"][1]["enabled"] = false.into(),
                "deleted" => {
                    broken["models"].as_array_mut().unwrap().pop();
                }
                "renamed" => broken["models"][1]["model"] = "renamed".into(),
                "drift" => broken["models"][1]["id"] = "moved".into(),
                "duplicate" => broken["models"]
                    .as_array_mut()
                    .unwrap()
                    .push(config["models"][1].clone()),
                _ if missing => continue,
                _ => {
                    broken["channels"][0]["id"] = "other".into();
                    broken["models"][1]["groupId"] = "other".into();
                }
            }
            std::fs::write(&file, broken.to_string()).unwrap();
            assert!(
                host.load_worker_model("ws", &snapshot, &cancel)
                    .await
                    .is_err(),
                "{change}"
            );
        }
    }
    std::fs::write(&file, config.to_string()).unwrap();
    for key in [
        "modelProviderId",
        "modelId",
        "providerId",
        "family",
        "reasoningEffort",
    ] {
        let mut wrong = origin.clone();
        wrong["modelSelection"]["worker"][key] = "other".into();
        assert!(
            host.load_worker_model("ws", &wrong, &cancel).await.is_err(),
            "{key}"
        );
    }
}

fn cancelled_notice(host: &NativeProjectHost, home: &std::path::Path, scope: &str, parent: &str) {
    use peer_runtime::parent_coordination::journal::{Binding, Command, Transaction};
    use peer_store::matter::{MatterStore, MatterStoreResult, MatterVersions};
    let opened = peer_project_agent::matter::MatterService::new(home)
        .create_user(
            scope,
            "previous",
            serde_json::from_value(json!({"title":"Old","goal":"Old task","doneMeans":"Checked"}))
                .unwrap(),
        )
        .unwrap();
    let id = opened.receipt["matterId"].as_str().unwrap();
    seed_active_run(home, scope, id, "old-session", "old-plan");
    MatterStore::new(home)
        .write(scope, |tx| -> MatterStoreResult<()> {
            let mut doc = tx.get(id)?;
            let versions = MatterVersions {
                revision: doc["revision"].as_u64().unwrap(),
                brief_revision: None,
            };
            doc["status"] = json!("cancelled");
            doc["waiting"] = Value::Null;
            tx.replace(id, versions, &doc)?;
            let mut run = tx.run(id, "old-session", 0)?;
            run["state"] = json!("settled");
            run["hostStatus"] = json!("cancelled");
            tx.link_run(id, "old-session", 0, &run)?;
            Ok(())
        })
        .unwrap();
    host.supervisor().save_plan_json(&json!({
        "planId":"old-plan","conversationId":"old-worker","title":"Old","status":"cancelled","updatedAt":now_iso(),
        "delegationOrigin":{"workspaceId":scope,"parentConversationId":parent,"workerConversationId":"old-worker",
            "sessionId":"old-session","executionGeneration":"old-generation","matterId":id,"matterThreadConversationId":id,"depth":1,"phase":"cancelled"}
    })).unwrap();
    let binding = Binding {
        workspace_id: scope.into(),
        parent_conversation_id: parent.into(),
        session_id: "old-session".into(),
        follow_up_epoch: 0,
        execution_epoch: "old-generation".into(),
        goal_revision: 0,
        plan_id: "old-plan".into(),
        worker_conversation_id: "old-worker".into(),
        matter_id: Some(id.into()),
        target_conversation_id: Some(id.into()),
    };
    let commit = |command| {
        host.coordination()
            .append_event(
                scope,
                Transaction {
                    binding: binding.clone(),
                    at: now_iso(),
                    now_ms: 0,
                    command,
                }
                .event(),
            )
            .unwrap()
    };
    for seq in 1..=39 {
        if seq == 36 || seq == 39 {
            let state = commit(Command::Notice {
                call_id: format!("notice-{seq}"),
                payload: serde_json::from_value(
                    json!({"kind":"progress","summary":"old progress"}),
                )
                .unwrap(),
            });
            if seq == 36 {
                let group = state.state["parentCoordination"]["wakes"]
                    .as_object()
                    .unwrap()
                    .keys()
                    .next()
                    .unwrap();
                commit(Command::Observe {
                    id: group.clone(),
                    observed_seq: "36".into(),
                    acknowledge: false,
                });
            }
        } else {
            commit(Command::RecordSteer {
                steer_seq: seq,
                message_id: format!("old-{seq}"),
                text: "Prior work".into(),
            });
        }
    }
    for _ in 0..3 {
        assert!(!host.has_pending_wake_work(scope));
        assert!(
            host.conversations()
                .read_metadata(id)
                .unwrap()
                .metadata
                .is_none()
        );
    }
}

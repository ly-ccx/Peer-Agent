use super::*;
use crate::{CoreEngine, CoreServerConfig};
use peer_project_agent::NativeProjectHost;
use std::fs;

#[allow(dead_code)]
#[path = "../../../peer-project-agent/tests/support/project_agent_model.rs"]
mod fixture;
use fixture::*;

#[tokio::test]
async fn handoff_matter_question_recovers_once_and_resumes_frozen_worker() {
    for historical in [false, true] {
        let home = tempfile::tempdir().unwrap();
        let ws = tempfile::tempdir().unwrap();
        fs::write(ws.path().join("readme.md"), "readme").unwrap();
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
            (parent, "project_agent", None),
            (thread, "matter_thread", Some(root.as_str())),
        ] {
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
            .fixture_edit_metadata(&root, |row| row["handoffDestinationId"] = json!(parent))
            .unwrap();
        profile.active_conversation_id = Some(parent.into());
        host.profiles().save(profile).unwrap();
        let session = spawn_autonomy_fixture(host, &workspace, parent, ws.path());
        let mut plan = host.supervisor().read_plan(&session.plan_id).unwrap();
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
            .fixture_edit_metadata(&root, |row| row["handoffDestinationId"] = json!(parent))
            .unwrap();
        host.close();
        let host = NativeProjectHost::new(home.path(), "test", Some(2)).unwrap();
        host.ensure_lease(&workspace).unwrap();
        assert!(host.has_pending_wake_work(&workspace));
        assert!(host.has_pending_wake_work(&workspace));
        let target = session.session_id.clone();
        let bot = start_mock_server(vec![
            Box::new(|req| {
                assert!(req["messages"].to_string().contains("<worker_question>"));
                sse_tool_call("ops", "activate_skill_pack", &json!({"pack":"session_ops"}))
            }),
            Box::new(move |_| {
                sse_tool_call(
                    "answer",
                    "message_session",
                    &json!({"sessionId":target,"intent":"answer","text":"Use root readme.md"}),
                )
            }),
            Box::new(|_| sse_text("NO_REPLY")),
        ]);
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

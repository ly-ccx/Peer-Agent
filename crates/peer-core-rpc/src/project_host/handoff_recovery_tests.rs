use super::*;
use crate::{CoreEngine, CoreServerConfig};
use peer_project_agent::NativeProjectHost;
use std::fs;

#[allow(dead_code)]
#[path = "../../../peer-project-agent/tests/support/project_agent_model.rs"]
pub(super) mod fixture;
use fixture::*;

pub(super) async fn ask_worker(
    host: &NativeProjectHost,
    scope: &str,
    path: &std::path::Path,
    worker: &MockModelServer,
) -> String {
    use super::logical_fixture::{admitted_anchor, seed_reply};
    use peer_project_agent::matter::{LiveDispatch, MatterService};
    let parent = host
        .logical_main(&host.profiles().read(scope).unwrap())
        .unwrap();
    host.ensure_lease(scope).unwrap();
    seed_reply(
        host,
        scope,
        "source",
        "Private foreground anchor",
        json!({"role":"assistant","kind":"agent_reply","content":"Checking."}),
    );
    let dispatch=MatterService::new(host.data_home()).dispatch_supervised(host.supervisor(),&LiveDispatch{scope,workspace:path,conversation_id:&parent,anchors:&[admitted_anchor(host.data_home(),&parent,"source")],holds_lease:true},
        &json!({"operationId":"worker","title":"Worker question","goal":"Resolve the path for this Matter","instruction":"Ask which path to inspect","doneMeans":["The Worker receives an answer"],"isolation":"none","deliveryContract":"research_report","workspaceMode":"read_only","specBody":"Which repository path should we inspect?"})).unwrap();
    let session = dispatch["sessionId"].as_str().unwrap();
    host.supervisor().promote_queued(scope, true).unwrap();
    let episode = host
        .run_promoted_session(
            scope,
            session,
            &mock_model(&worker.endpoint),
            None,
            &mut AutoAllowPermission,
            8,
            &CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(episode.status, "waiting_agent");
    dispatch["matterId"].as_str().unwrap().to_owned()
}

#[tokio::test]
async fn handoff_matter_question_recovers_once_and_resumes_frozen_worker() {
    use super::wake_tests::start_engine;
    let home = tempfile::tempdir().unwrap();
    let ws = tempfile::tempdir().unwrap();
    fs::write(ws.path().join("readme.md"), "readme").unwrap();
    seed_injected_model(home.path());
    let host = NativeProjectHost::new(home.path(), "first", Some(1)).unwrap();
    let (entry, profile) = host.bind_workspace(ws.path(), Some("Bot")).unwrap();
    let workspace = entry.workspace_id;
    let parent = host.logical_main(&profile).unwrap();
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

    let policies = PolicyStore::new(home.path());
    policies
        .initialize(
            peer_protocol::LocalAccessLevel::SessionLocal,
            &now_iso(),
            None,
        )
        .unwrap();
    let policy = policies.read_or_register(&workspace, &now_iso()).unwrap();
    policies
        .update_existing(
            &workspace,
            policy.revision,
            peer_protocol::LocalAccessLevel::SessionLocal,
            &now_iso(),
        )
        .unwrap();
    let thread = ask_worker(&host, &workspace, ws.path(), &worker).await;
    let query = peer_protocol::CoordinationLogQuery {
        workspace_id: workspace.clone(),
        session_id: None,
        follow_up_epoch: None,
        matter_id: Some(thread.clone()),
        before_cursor: None,
        limit: None,
    };
    let log = || peer_project_agent::coordination_log(home.path(), &query).unwrap();
    let before = log();
    assert_eq!(before.items.len(), 1);
    let batch = host.inbox().take_batch(&workspace, i64::MAX, true);
    assert!(batch.events.is_empty(), "{:?}", batch.events);
    reject_obsolete_notice(&host, &workspace, &parent, &thread);
    host.close();
    let bot = start_mock_server(vec![
        Box::new(|req| {
            assert!(req["messages"].to_string().contains("Which path?"));
            assert!(
                !req["messages"]
                    .to_string()
                    .contains("Private foreground anchor")
            );
            sse_text("Use root readme.md")
        }),
        Box::new(|_| sse_text("NO_REPLY")),
    ]);
    let bot_endpoint = bot.endpoint.clone();
    let worker_endpoint = worker.endpoint.clone();
    let seen = bot.requests.clone();
    let loader: ModelLoader = Arc::new(move |_, id, _, _, _| {
        let endpoint = if seen.lock().unwrap().is_empty() {
            &bot_endpoint
        } else {
            &worker_endpoint
        };
        let model = mock_model(endpoint);
        Box::pin(async move {
            Ok(crate::ResolvedTurnModel {
                model,
                provider_id: id.unwrap_or_else(|| "openai".to_owned()),
                effort: "off".into(),
            })
        })
    });
    let cold = start_engine(home.path(), Some(loader));
    let rt = &cold.project_host;
    rt.host.ensure_lease(&workspace).unwrap();
    rt.set_recovery_ready(&workspace);
    rt.start_due_work(cold.shutdown.child_token());
    rt.wake_workspace_from_heartbeat(&workspace);
    rt.wake_workspace_from_heartbeat(&workspace);
    let db =
        rusqlite::Connection::open(home.path().join(peer_store::matter::MATTER_DATABASE)).unwrap();
    let states = || {
        db.query_row(
            "SELECT group_concat(kind||':'||state) FROM worker_mailbox WHERE matter_id=?",
            [&thread],
            |r| r.get::<_, String>(0),
        )
        .unwrap()
    };
    tokio::time::timeout(Duration::from_secs(20), async {
        while worker.requests.lock().unwrap().len() < 3 {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .unwrap_or_else(|_| {
        panic!(
            "mail={} bot={} worker={}",
            states(),
            bot.requests.lock().unwrap().len(),
            worker.requests.lock().unwrap().len()
        )
    });
    super::wake_tests::wait_for_pump_exit(rt, &workspace).await;
    let after = log();
    assert_eq!(before.items[0].seq, after.items[0].seq);
    assert_eq!(
        after
            .items
            .iter()
            .filter(|i| i.kind == peer_protocol::CoordinationExchangeKind::ParentAnswer)
            .count(),
        1
    );
    assert_eq!(before.items[0].request_id, after.items[1].request_id);
    assert_eq!(after.items[1].matter_id.as_deref(), Some(thread.as_str()));
    assert!(states().contains("answer:acked"));
    assert_eq!(worker.requests.lock().unwrap().len(), 3);
    assert!(
        rt.host
            .conversations()
            .read_metadata(&thread)
            .unwrap()
            .metadata
            .is_none()
    );
    assert_eq!(rt.host.logical_main(&profile).unwrap(), parent);
    cold.shutdown_and_drain().await;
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

fn reject_obsolete_notice(host: &NativeProjectHost, scope: &str, parent: &str, id: &str) {
    use peer_runtime::parent_coordination::journal::{Binding, Command, Transaction};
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
    for seq in 1..=39 {
        let command = if seq == 36 || seq == 39 {
            Command::Notice {
                call_id: format!("notice-{seq}"),
                payload: serde_json::from_value(
                    json!({"kind":"progress","summary":"old progress"}),
                )
                .unwrap(),
            }
        } else {
            Command::RecordSteer {
                steer_seq: seq,
                message_id: format!("old-{seq}"),
                text: "Prior work".into(),
            }
        };
        assert!(
            host.coordination()
                .append_event(
                    scope,
                    Transaction {
                        binding: binding.clone(),
                        at: now_iso(),
                        now_ms: 0,
                        command
                    }
                    .event()
                )
                .is_err()
        );
    }
    assert!(
        host.conversations()
            .read_metadata(id)
            .unwrap()
            .metadata
            .is_none()
    );
}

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

async fn rpc_call_engine(engine: &Arc<CoreEngine>, method: &str, params: Value) -> Value {
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    let (client, server) = tokio::io::duplex(65536);
    let (r, t) = tokio::io::split(server);
    let conn = tokio::spawn(crate::serve_connection(engine.clone(), r, t));
    let mut client = BufReader::new(client);

    let send = |id: u64, method: &str, params: Value| {
        format!(
            "{}\n",
            json!({"jsonrpc":"2.0","id":id,"method":method,"params":params})
        )
    };
    let read_reply =
        async |reader: &mut BufReader<tokio::io::DuplexStream>, expected_id: u64| -> Value {
            loop {
                let mut line = String::new();
                let n = tokio::time::timeout(Duration::from_secs(10), reader.read_line(&mut line))
                    .await
                    .expect("rpc reply timeout")
                    .unwrap();
                assert!(n > 0, "unexpected EOF waiting for rpc reply {expected_id}");
                let msg: Value = serde_json::from_str(&line).unwrap();
                if msg.get("id").and_then(Value::as_u64) == Some(expected_id) {
                    return msg;
                }
            }
        };

    client
        .get_mut()
        .write_all(
            send(
                1,
                "core.initialize",
                json!({
                    "protocolVersion": crate::PROTOCOL_VERSION,
                    "authToken": "test-token",
                    "client": {"name": "test", "version": "1.0.0"}
                }),
            )
            .as_bytes(),
        )
        .await
        .unwrap();
    let _ = read_reply(&mut client, 1).await;

    client
        .get_mut()
        .write_all(send(2, method, params).as_bytes())
        .await
        .unwrap();
    let reply = read_reply(&mut client, 2).await;

    tokio::io::AsyncWriteExt::shutdown(client.get_mut())
        .await
        .unwrap();
    let _ = conn.await;
    reply
}

fn enable_session_local_access(home: &std::path::Path, workspace: &str) {
    let policies = PolicyStore::new(home);
    if !home.join("project-runtime/bot-access.sqlite").exists() {
        policies
            .initialize(
                peer_protocol::LocalAccessLevel::SessionLocal,
                &now_iso(),
                None,
            )
            .unwrap();
    }
    let policy = policies.read_or_register(workspace, &now_iso()).unwrap();
    policies
        .update_existing(
            workspace,
            policy.revision,
            peer_protocol::LocalAccessLevel::SessionLocal,
            &now_iso(),
        )
        .unwrap();
}

fn route_model_loader(endpoint: String) -> ModelLoader {
    Arc::new(move |_, id, _, _, _| {
        let model = mock_model(&endpoint);
        Box::pin(async move {
            Ok(crate::ResolvedTurnModel {
                model,
                provider_id: id.unwrap_or_else(|| "openai".to_owned()),
                effort: "off".into(),
            })
        })
    })
}

fn start_engine_with_host(
    home: &std::path::Path,
    _host_id: &str,
    model_loader: Option<ModelLoader>,
) -> Arc<CoreEngine> {
    let mut config = CoreServerConfig::new("0.1.0-test", home.to_owned());
    config.model_loader = model_loader;
    let engine = CoreEngine::new(
        config,
        CancellationToken::new(),
        Some(crate::DaemonRuntimeMeta {
            transport: "unix".into(),
            endpoint: "test".into(),
            auth_token: "test-token".into(),
        }),
    )
    .unwrap();
    *engine.project_host.loop_cancel.lock().unwrap() = Some(engine.shutdown.child_token());
    engine.project_host.enabled.store(true, Ordering::SeqCst);
    engine
}

#[tokio::test]
async fn t1_live_worker_question_gate_answer_auto_resumes_to_completion() {
    use peer_store::matter::v10::MatterKernelV10;

    let home = tempfile::tempdir().unwrap();
    let ws = tempfile::tempdir().unwrap();
    fs::write(ws.path().join("readme.md"), "peer-knowledge-content").unwrap();
    seed_injected_model(home.path());

    let worker = start_mock_server(vec![
        Box::new(|_| {
            sse_tool_call(
                "ask-perm",
                "request_parent_input",
                &json!({"question": "Need peer-knowledge read permission"}),
            )
        }),
        Box::new(|req| {
            let body = req["messages"].to_string();
            assert!(
                body.contains("我现在给你放开权限了 你可以直接去读了"),
                "resumed worker must receive owner decision: {body}"
            );
            sse_tool_call("read-doc", "read_file", &json!({"path": "readme.md"}))
        }),
        Box::new(|req| {
            assert!(
                req["messages"]
                    .to_string()
                    .contains("peer-knowledge-content")
            );
            sse_text("Completed reading peer-knowledge after permission granted.")
        }),
    ]);

    let bot = start_mock_server(vec![
        // Task turn #1: Main Bot escalates worker question to an owner Decision Gate.
        Box::new(|req| {
            assert!(req["messages"].to_string().contains("Need peer-knowledge"));
            sse_tool_call(
                "emit-gate",
                "emit_decision_gate",
                &json!({
                    "questions": [{
                        "questionId": "perm",
                        "prompt": "Allow reading peer-knowledge?",
                        "options": [
                            {"id": "allow", "label": "Grant permission", "recommended": true},
                            {"id": "deny", "label": "Do not allow", "recommended": false}
                        ],
                        "allowFreeText": true
                    }]
                }),
            )
        }),
        // Task turn #2 (finalization only — NO throwaway gate summary LLM call!).
        Box::new(|_| sse_text("Task finished after owner approval.")),
    ]);

    let bot_ep = bot.endpoint.clone();
    let worker_ep = worker.endpoint.clone();
    let bot_reqs = bot.requests.clone();
    let worker_reqs = worker.requests.clone();
    let loader: ModelLoader = Arc::new(move |_, id, _, _, _| {
        let ep = if bot_reqs.lock().unwrap().is_empty() || worker_reqs.lock().unwrap().len() >= 3 {
            &bot_ep
        } else {
            &worker_ep
        };
        let model = mock_model(ep);
        Box::pin(async move {
            Ok(crate::ResolvedTurnModel {
                model,
                provider_id: id.unwrap_or_else(|| "openai".to_owned()),
                effort: "off".into(),
            })
        })
    });

    let engine = start_engine_with_host(home.path(), "t1-host", Some(loader));
    let rt = &engine.project_host;
    let (entry, profile) = rt.host.bind_workspace(ws.path(), Some("DaPi")).unwrap();
    let workspace = entry.workspace_id;
    let bot_id = profile.registration_id.clone().unwrap();
    let logical = rt.host.logical_main(&profile).unwrap();
    enable_session_local_access(home.path(), &workspace);

    let matter_id = ask_worker(&rt.host, &workspace, ws.path(), &worker).await;
    rt.set_recovery_ready(&workspace);
    rt.start_due_work(engine.shutdown.child_token());
    rt.emit_changed(vec![workspace.clone()]);

    // Wait for Main Bot task turn to escalate question into an open Decision Gate.
    let gate_action = tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            let view = rpc_call_engine(
                &engine,
                "project.bot.readProjectionV1",
                json!({
                    "workspaceId": workspace,
                    "botId": bot_id,
                    "logicalConversationId": logical,
                    "limit": 32,
                    "locale": "zh"
                }),
            )
            .await;
            if let Some(action) = view["result"]["actions"]
                .as_array()
                .and_then(|arr| arr.iter().find(|a| a["kind"] == "decision_gate"))
            {
                break action.clone();
            }
            tokio::time::sleep(Duration::from_millis(40)).await;
        }
    })
    .await
    .expect("decision gate should open from escalated worker question");

    let bot_calls_before_answer = bot.requests.lock().unwrap().len();
    assert_eq!(bot_calls_before_answer, 1);

    // Owner answers Decision Gate via real RPC.
    let answered = rpc_call_engine(
        &engine,
        "project.bot.answerDecisionGate",
        json!({
            "workspaceId": workspace,
            "botId": bot_id,
            "logicalConversationId": logical,
            "actionId": gate_action["actionId"],
            "operationId": "t1-owner-answer",
            "expectedVersion": gate_action["version"],
            "answers": [{"questionId": "perm", "text": "我现在给你放开权限了 你可以直接去读了"}]
        }),
    )
    .await;
    assert_eq!(answered["result"]["status"], "committed", "{answered}");

    // Worker must automatically wake up, receive the owner's decision, read the file, and finish!
    tokio::time::timeout(Duration::from_secs(20), async {
        loop {
            if worker.requests.lock().unwrap().len() >= 3 {
                let k = MatterKernelV10::open_live(home.path()).unwrap();
                let snap = k
                    .read_bot_projection_snapshot(&workspace, &bot_id, &logical, None, 32)
                    .unwrap();
                if snap
                    .runs
                    .iter()
                    .any(|r| r.matter_id == matter_id && r.state == "settled")
                {
                    break;
                }
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("worker must automatically resume and settle after owner answers gate");

    let k = MatterKernelV10::open_live(home.path()).unwrap();
    let snap = k
        .read_bot_projection_snapshot(&workspace, &bot_id, &logical, None, 32)
        .unwrap();
    assert!(
        snap.gate_continuations
            .iter()
            .any(|g| g.matter_id == matter_id && g.state == "committed")
    );
    assert!(
        snap.mailbox
            .iter()
            .any(|m| m.matter_id == matter_id && m.kind == "answer" && m.state == "acked")
    );
    engine.shutdown_and_drain().await;
}

#[tokio::test]
async fn t2_cross_restart_worker_gate_and_settled_main_bot_gate_auto_resume() {
    use peer_store::matter::v10::MatterKernelV10;

    // --- Part A: Exact #61 reproduction (10:31 gate open in Engine 1 -> 12:52 restart Engine 2 -> 12:54 answer) ---
    let home = tempfile::tempdir().unwrap();
    let ws = tempfile::tempdir().unwrap();
    fs::write(ws.path().join("readme.md"), "restarted-doc-proof").unwrap();
    seed_injected_model(home.path());

    let worker = start_mock_server(vec![
        Box::new(|_| {
            sse_tool_call(
                "ask-61",
                "request_parent_input",
                &json!({"question": "Missing peer-knowledge permission"}),
            )
        }),
        Box::new(|req| {
            let body = req["messages"].to_string();
            assert!(
                body.contains("我现在给你放开权限了 你可以直接去读了"),
                "resumed worker after restart must receive owner answer: {body}"
            );
            sse_tool_call(
                "read-after-restart",
                "read_file",
                &json!({"path": "readme.md"}),
            )
        }),
        Box::new(|req| {
            assert!(req["messages"].to_string().contains("restarted-doc-proof"));
            sse_text("Completed #61 across restart.")
        }),
    ]);

    let bot_e1 = start_mock_server(vec![Box::new(|_| {
        sse_tool_call(
            "emit-61",
            "emit_decision_gate",
            &json!({
                "questions": [{
                    "questionId": "perm",
                    "prompt": "Grant peer-knowledge access?",
                    "options": [
                        {"id": "allow", "label": "Grant permission", "recommended": true},
                        {"id": "deny", "label": "Do not allow", "recommended": false}
                    ],
                    "allowFreeText": true
                }]
            }),
        )
    })]);

    // Engine 1 (writer_generation = 1): worker asks -> Main Bot escalates -> gate opens.
    let engine1 = start_engine_with_host(
        home.path(),
        "engine-1",
        Some(route_model_loader(bot_e1.endpoint.clone())),
    );
    let (entry, profile) = engine1
        .project_host
        .host
        .bind_workspace(ws.path(), Some("DaPi"))
        .unwrap();
    let workspace = entry.workspace_id;
    let bot_id = profile.registration_id.clone().unwrap();
    let logical = engine1.project_host.host.logical_main(&profile).unwrap();
    enable_session_local_access(home.path(), &workspace);

    let matter_id = ask_worker(&engine1.project_host.host, &workspace, ws.path(), &worker).await;
    engine1.project_host.set_recovery_ready(&workspace);
    engine1
        .project_host
        .start_due_work(engine1.shutdown.child_token());
    engine1.project_host.emit_changed(vec![workspace.clone()]);

    let gate_row = tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            let k = MatterKernelV10::open_live(home.path()).unwrap();
            let snap = k
                .read_bot_projection_snapshot(&workspace, &bot_id, &logical, None, 32)
                .unwrap();
            if let Some(g) = snap
                .gates
                .iter()
                .find(|g| g.matter_id == matter_id && g.status == "open")
            {
                break (g.gate_id.clone(), g.version, g.expected_matter_version);
            }
            tokio::time::sleep(Duration::from_millis(40)).await;
        }
    })
    .await
    .expect("Engine 1 must open decision gate");

    let gen_before = MatterKernelV10::open_live(home.path())
        .unwrap()
        .workspace_writer_state(&workspace)
        .unwrap()
        .unwrap()
        .generation;

    // 12:52: Shut down Engine 1 cleanly (old worker process is gone!).
    engine1.shutdown_and_drain().await;

    // Force lease takeover so Engine 2 has strictly incremented writer_generation (G2 > G1).
    let db =
        rusqlite::Connection::open(home.path().join(peer_store::matter::MATTER_DATABASE)).unwrap();
    db.execute(
        "UPDATE workspace_writer SET lease_until=1 WHERE workspace_id=?",
        [&workspace],
    )
    .unwrap();
    drop(db);

    // Start fresh Engine 2 (writer_generation = G1 + 1).
    let finalizer_ep = start_mock_server(vec![Box::new(|_| sse_text("NO_REPLY"))]);
    let worker_ep2 = worker.endpoint.clone();
    let worker_reqs2 = worker.requests.clone();
    let fin_ep2 = finalizer_ep.endpoint.clone();
    let loader2: ModelLoader = Arc::new(move |_, id, _, _, _| {
        let ep = if worker_reqs2.lock().unwrap().len() < 3 {
            &worker_ep2
        } else {
            &fin_ep2
        };
        let model = mock_model(ep);
        Box::pin(async move {
            Ok(crate::ResolvedTurnModel {
                model,
                provider_id: id.unwrap_or_else(|| "openai".to_owned()),
                effort: "off".into(),
            })
        })
    });

    let engine2 = start_engine_with_host(home.path(), "engine-2", Some(loader2));
    engine2.project_host.host.ensure_lease(&workspace).unwrap();
    engine2
        .project_host
        .host
        .recover_workspace_barrier(&workspace, &engine2.shutdown.child_token())
        .await
        .unwrap();
    engine2.project_host.set_recovery_ready(&workspace);
    engine2
        .project_host
        .start_due_work(engine2.shutdown.child_token());

    let gen_after = MatterKernelV10::open_live(home.path())
        .unwrap()
        .workspace_writer_state(&workspace)
        .unwrap()
        .unwrap()
        .generation;
    assert!(
        gen_after > gen_before,
        "restart must advance writer_generation: before={gen_before} after={gen_after}"
    );

    // 12:54: Owner answers Decision Gate in Engine 2 via project.matter.answer_gate.
    let ans = rpc_call_engine(
        &engine2,
        "project.matter.answer_gate",
        json!({
            "version": 1,
            "workspaceId": workspace,
            "matterId": matter_id,
            "gateId": gate_row.0,
            "operationId": "t2-owner-answer-after-restart",
            "expectedVersion": gate_row.1,
            "expectedMatterVersion": gate_row.2,
            "answers": [{"questionId": "perm", "text": "我现在给你放开权限了 你可以直接去读了"}]
        }),
    )
    .await;
    assert_eq!(ans["result"]["ok"], true, "{ans}");

    // Parked worker must automatically wake up and settle across the generation boundary!
    tokio::time::timeout(Duration::from_secs(20), async {
        loop {
            if worker.requests.lock().unwrap().len() >= 3 {
                let k = MatterKernelV10::open_live(home.path()).unwrap();
                let snap = k
                    .read_bot_projection_snapshot(&workspace, &bot_id, &logical, None, 32)
                    .unwrap();
                if snap
                    .runs
                    .iter()
                    .any(|r| r.matter_id == matter_id && r.state == "settled")
                {
                    break;
                }
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("cross-restart gate answer must automatically wake and settle parked worker");

    engine2.shutdown_and_drain().await;

    // --- Part B: Settled/Main-Bot-owned gate answered after restart auto-wakes Main Bot without fake user bubble ---
    let home_b = tempfile::tempdir().unwrap();
    let ws_b = tempfile::tempdir().unwrap();
    seed_injected_model(home_b.path());

    let main_bot_b = start_mock_server(vec![Box::new(|req| {
        let body = req["messages"].to_string();
        assert!(
            body.contains("放开权限继续执行"),
            "Main Bot auto-wake must carry owner's recorded gate decision: {body}"
        );
        sse_text("收到拍板，已接续任务。")
    })]);

    let engine_b = start_engine_with_host(
        home_b.path(),
        "engine-b",
        Some(route_model_loader(main_bot_b.endpoint.clone())),
    );
    let (entry_b, profile_b) = engine_b
        .project_host
        .host
        .bind_workspace(ws_b.path(), Some("DaPi"))
        .unwrap();
    let ws_id_b = entry_b.workspace_id;
    let bot_id_b = profile_b.registration_id.clone().unwrap();
    let logical_b = engine_b.project_host.host.logical_main(&profile_b).unwrap();
    enable_session_local_access(home_b.path(), &ws_id_b);
    engine_b.project_host.host.ensure_lease(&ws_id_b).unwrap();

    let svc_b = peer_project_agent::matter::MatterService::new(home_b.path());
    let created_b = svc_b
        .create_user(
            &ws_id_b,
            "create-b",
            serde_json::from_value(json!({
                "title": "Main Bot Gate",
                "goal": "Wait for owner gate then auto wake Main Bot",
                "doneMeans": "Main Bot wakes automatically",
            }))
            .unwrap(),
        )
        .unwrap();
    let matter_b = created_b.receipt["matterId"].as_str().unwrap().to_owned();
    let asked_b = svc_b
        .owner_gate(
            "project.matter.ask_gate",
            &json!({
                "version": 1,
                "workspaceId": ws_id_b,
                "matterId": matter_b,
                "operationId": "ask-b",
                "revision": 1,
                "contextMd": "Need confirmation",
                "questions": [{
                    "questionId": "q1",
                    "prompt": "Continue?",
                    "options": [
                        {"id": "go", "label": "放开权限继续执行", "recommended": true},
                        {"id": "stop", "label": "暂停任务", "recommended": false}
                    ],
                    "allowFreeText": true
                }]
            }),
        )
        .unwrap();
    let gate_b = asked_b["gate"]["gateId"].as_str().unwrap().to_owned();

    engine_b.project_host.set_recovery_ready(&ws_id_b);
    engine_b
        .project_host
        .start_due_work(engine_b.shutdown.child_token());

    let view_b = rpc_call_engine(
        &engine_b,
        "project.bot.readProjectionV1",
        json!({
            "workspaceId": ws_id_b,
            "botId": bot_id_b,
            "logicalConversationId": logical_b,
            "limit": 32,
            "locale": "zh"
        }),
    )
    .await;
    let action_b = view_b["result"]["actions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["kind"] == "decision_gate")
        .expect("open decision gate action")
        .clone();

    let ans_b = rpc_call_engine(
        &engine_b,
        "project.bot.answerDecisionGate",
        json!({
            "workspaceId": ws_id_b,
            "botId": bot_id_b,
            "logicalConversationId": logical_b,
            "actionId": action_b["actionId"],
            "operationId": "answer-b",
            "expectedVersion": action_b["version"],
            "answers": [{"questionId": "q1", "optionId": "go"}]
        }),
    )
    .await;
    assert_eq!(ans_b["result"]["status"], "committed", "{ans_b}");

    // Main Bot MUST automatically wake up and finish its turn!
    tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            if !main_bot_b.requests.lock().unwrap().is_empty() {
                let k = MatterKernelV10::open_live(home_b.path()).unwrap();
                let snap = k
                    .read_bot_projection_snapshot(&ws_id_b, &bot_id_b, &logical_b, None, 32)
                    .unwrap();
                if snap.attempts.iter().any(|a| {
                    a.input_id == peer_project_agent::vnext::input::gate_resume_input_id(&gate_b, 2)
                        && a.state == "answered"
                }) {
                    break;
                }
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("Main Bot must automatically wake and complete after owner answers gate");

    // Verify zero fake user chat bubble appears in conversation window for surface="decision_gate"!
    let k_b = MatterKernelV10::open_live(home_b.path()).unwrap();
    let page = peer_project_agent::vnext::conversation::window(
        &k_b,
        peer_project_agent::vnext::projection::Main {
            workspace: &ws_id_b,
            bot: &bot_id_b,
            logical: &logical_b,
        },
        &peer_project_agent::ReadConversationOptions::default(),
        &mut peer_store::QuietWindow::default(),
    );
    assert!(
        !page["messages"]
            .as_array()
            .into_iter()
            .flatten()
            .any(|m| m["kind"] == "user_input"
                && m["content"]
                    .as_str()
                    .is_some_and(|c| c.contains("[Decision Gate Answered]"))),
        "internal decision_gate wake must NOT project as a fake user bubble: {page}"
    );
    engine_b.shutdown_and_drain().await;
}

#[tokio::test]
async fn t4_retry_breaker_decision_answer_resets_budget_and_wakes_main_bot() {
    use peer_store::matter::v10::MatterKernelV10;

    let home = tempfile::tempdir().unwrap();
    let ws = tempfile::tempdir().unwrap();
    seed_injected_model(home.path());

    let main_bot = start_mock_server(vec![Box::new(|req| {
        let body = req["messages"].to_string();
        assert!(
            body.contains("放行继续新一轮排查或修复"),
            "Main Bot must wake with owner retry-breaker override: {body}"
        );
        sse_text("熔断已解除，继续排查。")
    })]);

    let engine = start_engine_with_host(
        home.path(),
        "t4-host",
        Some(route_model_loader(main_bot.endpoint.clone())),
    );
    let (entry, profile) = engine
        .project_host
        .host
        .bind_workspace(ws.path(), Some("DaPi"))
        .unwrap();
    let workspace = entry.workspace_id;
    let bot_id = profile.registration_id.clone().unwrap();
    let logical = engine.project_host.host.logical_main(&profile).unwrap();
    enable_session_local_access(home.path(), &workspace);
    engine.project_host.host.ensure_lease(&workspace).unwrap();

    let svc = peer_project_agent::matter::MatterService::new(home.path());
    let created = svc
        .create_user(
            &workspace,
            "create-t4",
            serde_json::from_value(json!({
                "title": "Retry breaker #58",
                "goal": "Test retry circuit breaker reset",
                "doneMeans": "Reset budget and wake",
            }))
            .unwrap(),
        )
        .unwrap();
    let matter_id = created.receipt["matterId"].as_str().unwrap().to_owned();

    // Seed a retry-breaker needsYouDecision and nonzero retry counters matching #58.
    peer_store::matter::MatterStore::new(home.path())
        .with_registration(|h, w| {
            peer_project_agent::BotProfileStore::new(h)
                .read(w)
                .filter(|p| p.is_active() && p.workspace_id == w)
                .and_then(|p| p.registration_id)
        })
        .write(&workspace, |tx| -> Result<(), peer_project_agent::matter::MatterError> {
            let mut doc = tx.get(&matter_id)?;
            let rev = doc["revision"].as_u64().unwrap();
            let brief_rev = doc["briefRevision"].as_u64().unwrap();
            doc["status"] = json!("waiting");
            doc["needsYou"] = json!(true);
            doc["waiting"] = json!({
                "reason": "已连续自主重试 6 轮仍未完成",
                "source": {"kind": "user_decision", "ref": "req-retry-58"}
            });
            doc["needsYouDecision"] = json!({
                "requestId": "req-retry-58",
                "revision": 1,
                "context": "父子自动重试达到上限",
                "question": "已暂停自动重试，接下来如何处理？",
                "options": [
                    {"id": "continue", "label": "放行继续新一轮排查或修复", "recommended": true},
                    {"id": "pause", "label": "暂停或取消该任务书", "recommended": false}
                ],
                "retryLimit": true
            });
            doc["revision"] = json!(rev + 1);
            tx.replace(
                &matter_id,
                peer_store::matter::MatterVersions {
                    revision: rev,
                    brief_revision: Some(brief_rev),
                },
                &doc,
            )?;
            Ok(())
        })
        .unwrap();
    let db =
        rusqlite::Connection::open(home.path().join(peer_store::matter::MATTER_DATABASE)).unwrap();
    db.execute(
        "UPDATE matters SET retry_total=6, retry_idle=3 WHERE matter_id=?",
        [&matter_id],
    )
    .unwrap();
    drop(db);

    engine.project_host.set_recovery_ready(&workspace);
    engine
        .project_host
        .start_due_work(engine.shutdown.child_token());

    let detail = svc
        .get(
            &workspace,
            &matter_id,
            &peer_project_agent::matter::DetailPage::default(),
        )
        .unwrap();
    let rev = detail["matter"]["revision"].as_u64().unwrap();
    let brief_rev = detail["matter"]["briefRevision"].as_u64().unwrap();

    let answered = rpc_call_engine(
        &engine,
        "project.matter.answer_decision",
        json!({
            "workspaceId": workspace,
            "matterId": matter_id,
            "operationId": "t4-answer-retry-breaker",
            "revision": rev,
            "briefRevision": brief_rev,
            "answer": {
                "requestId": "req-retry-58",
                "optionId": "continue"
            }
        }),
    )
    .await;
    assert_eq!(answered["result"]["ok"], true, "{answered}");

    // Retry counters MUST be reset to 0/0!
    let db =
        rusqlite::Connection::open(home.path().join(peer_store::matter::MATTER_DATABASE)).unwrap();
    let (total, idle): (i64, i64) = db
        .query_row(
            "SELECT retry_total, retry_idle FROM matters WHERE matter_id=?",
            [&matter_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!((total, idle), (0, 0));
    drop(db);

    // Main Bot MUST automatically wake up and complete its turn!
    tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            if !main_bot.requests.lock().unwrap().is_empty() {
                let k = MatterKernelV10::open_live(home.path()).unwrap();
                let snap = k
                    .read_bot_projection_snapshot(&workspace, &bot_id, &logical, None, 32)
                    .unwrap();
                if snap
                    .attempts
                    .iter()
                    .any(|a| a.input_id.starts_with("decision-resume:") && a.state == "answered")
                {
                    break;
                }
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("Main Bot must automatically wake after retry-breaker decision answer");

    engine.shutdown_and_drain().await;
}

#[tokio::test]
async fn t5_stranded_answered_gate_startup_self_heal_is_once_only_and_completes() {
    use peer_store::matter::v10::MatterKernelV10;

    let home = tempfile::tempdir().unwrap();
    let ws = tempfile::tempdir().unwrap();
    fs::write(ws.path().join("readme.md"), "healed-doc-content").unwrap();
    seed_injected_model(home.path());

    let worker = start_mock_server(vec![
        Box::new(|_| {
            sse_tool_call(
                "ask-stranded",
                "request_parent_input",
                &json!({"question": "Need peer-knowledge access"}),
            )
        }),
        Box::new(|req| {
            let body = req["messages"].to_string();
            assert!(
                body.contains("我现在给你放开权限了 你可以直接去读了"),
                "self-healed worker must receive previously answered gate decision: {body}"
            );
            sse_tool_call("read-healed", "read_file", &json!({"path": "readme.md"}))
        }),
        Box::new(|req| {
            assert!(req["messages"].to_string().contains("healed-doc-content"));
            sse_text("Completed after startup self-heal.")
        }),
    ]);

    let bot_e1 = start_mock_server(vec![Box::new(|_| {
        sse_tool_call(
            "emit-stranded",
            "emit_decision_gate",
            &json!({
                "questions": [{
                    "questionId": "perm",
                    "prompt": "Allow reading peer-knowledge?",
                    "options": [
                        {"id": "allow", "label": "Grant permission", "recommended": true},
                        {"id": "deny", "label": "Do not allow", "recommended": false}
                    ],
                    "allowFreeText": true
                }]
            }),
        )
    })]);

    // Engine 1: open gate, answer it, then simulate the exact legacy #61 poisoned DB state
    // (gate status='answered', gate_continuation state='unknown', matter status='waiting', no worker answer).
    let engine1 = start_engine_with_host(
        home.path(),
        "t5-engine-1",
        Some(route_model_loader(bot_e1.endpoint.clone())),
    );
    let (entry, profile) = engine1
        .project_host
        .host
        .bind_workspace(ws.path(), Some("DaPi"))
        .unwrap();
    let workspace = entry.workspace_id;
    let bot_id = profile.registration_id.clone().unwrap();
    let logical = engine1.project_host.host.logical_main(&profile).unwrap();
    enable_session_local_access(home.path(), &workspace);

    let matter_id = ask_worker(&engine1.project_host.host, &workspace, ws.path(), &worker).await;
    engine1.project_host.set_recovery_ready(&workspace);
    engine1
        .project_host
        .start_due_work(engine1.shutdown.child_token());
    engine1.project_host.emit_changed(vec![workspace.clone()]);

    let gate_row = tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            let k = MatterKernelV10::open_live(home.path()).unwrap();
            let snap = k
                .read_bot_projection_snapshot(&workspace, &bot_id, &logical, None, 32)
                .unwrap();
            if let Some(g) = snap
                .gates
                .iter()
                .find(|g| g.matter_id == matter_id && g.status == "open")
            {
                break (g.gate_id.clone(), g.version, g.expected_matter_version);
            }
            tokio::time::sleep(Duration::from_millis(40)).await;
        }
    })
    .await
    .expect("gate should open");

    engine1.shutdown_and_drain().await;

    // Directly inject the exact #61 on-disk state left behind by Round 62 before upgrading.
    {
        let db = rusqlite::Connection::open(home.path().join(peer_store::matter::MATTER_DATABASE))
            .unwrap();
        let run_id: String = db
            .query_row(
                "SELECT active_run_id FROM matters WHERE matter_id=?",
                [&matter_id],
                |r| r.get(0),
            )
            .unwrap();
        let answers =
            json!([{"questionId": "perm", "text": "我现在给你放开权限了 你可以直接去读了"}])
                .to_string();
        db.execute(
            "UPDATE decision_gates SET status='answered', answers_json=?, version=version+1 WHERE gate_id=?",
            rusqlite::params![answers, &gate_row.0],
        )
        .unwrap();
        db.execute(
            "UPDATE matters SET brief_json=json_remove(brief_json,'$.needsYou','$.openGateId') WHERE matter_id=?",
            [&matter_id],
        )
        .unwrap();
        db.execute(
            "INSERT INTO gate_continuation(gate_id,gate_version,matter_id,run_id,state,next_due_at)
             VALUES(?1,?2,?3,?4,'unknown',100)",
            rusqlite::params![&gate_row.0, gate_row.1 + 1, &matter_id, &run_id],
        )
        .unwrap();
        db.execute(
            "UPDATE workspace_writer SET lease_until=1 WHERE workspace_id=?",
            [&workspace],
        )
        .unwrap();
    }

    // Verify BEFORE heal: real MatterService::get presentation honestly reports "续跑受阻" (not silent "等待处理").
    {
        let detail = peer_project_agent::matter::MatterService::new(home.path())
            .get(
                &workspace,
                &matter_id,
                &peer_project_agent::matter::DetailPage::default(),
            )
            .unwrap();
        assert_eq!(
            detail["matter"]["presentation"]["badgeLabel"]["zh"], "续跑受阻",
            "{detail}"
        );
    }

    // Start Engine 2: recover_workspace_barrier runs startup self-heal ONCE and automatically completes #61!
    let finalizer = start_mock_server(vec![Box::new(|_| sse_text("NO_REPLY"))]);
    let worker_ep = worker.endpoint.clone();
    let worker_reqs = worker.requests.clone();
    let fin_ep = finalizer.endpoint.clone();
    let loader2: ModelLoader = Arc::new(move |_, id, _, _, _| {
        let ep = if worker_reqs.lock().unwrap().len() < 3 {
            &worker_ep
        } else {
            &fin_ep
        };
        let model = mock_model(ep);
        Box::pin(async move {
            Ok(crate::ResolvedTurnModel {
                model,
                provider_id: id.unwrap_or_else(|| "openai".to_owned()),
                effort: "off".into(),
            })
        })
    });

    let engine2 = start_engine_with_host(home.path(), "t5-engine-2", Some(loader2));
    engine2.project_host.host.ensure_lease(&workspace).unwrap();
    engine2
        .project_host
        .host
        .recover_workspace_barrier(&workspace, &engine2.shutdown.child_token())
        .await
        .unwrap();
    engine2.project_host.set_recovery_ready(&workspace);
    engine2
        .project_host
        .start_due_work(engine2.shutdown.child_token());

    tokio::time::timeout(Duration::from_secs(20), async {
        loop {
            if worker.requests.lock().unwrap().len() >= 3 {
                let k = MatterKernelV10::open_live(home.path()).unwrap();
                let snap = k
                    .read_bot_projection_snapshot(&workspace, &bot_id, &logical, None, 32)
                    .unwrap();
                if snap
                    .runs
                    .iter()
                    .any(|r| r.matter_id == matter_id && r.state == "settled")
                {
                    break;
                }
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("startup self-heal must automatically resume and settle stranded #61");

    // Second heal pass MUST be a strict no-op (0 heals, zero wake storm).
    let second = engine2
        .project_host
        .host
        .heal_stranded_answered_gates(&workspace)
        .unwrap();
    assert_eq!(second, 0);
    engine2.shutdown_and_drain().await;
}

#[tokio::test]
async fn t6_negative_security_fences_effect_unknown_idempotency_and_cross_bot() {
    use peer_store::matter::v10::MatterKernelV10;

    let home = tempfile::tempdir().unwrap();
    let ws1 = tempfile::tempdir().unwrap();
    let ws2 = tempfile::tempdir().unwrap();
    seed_injected_model(home.path());

    let model = start_mock_server(vec![Box::new(|_| {
        panic!("model MUST NOT be invoked for effect_unknown or unauthorized gate answers")
    })]);

    let engine = start_engine_with_host(
        home.path(),
        "t6-host",
        Some(route_model_loader(model.endpoint.clone())),
    );
    let (e1, p1) = engine
        .project_host
        .host
        .bind_workspace(ws1.path(), Some("BotA"))
        .unwrap();
    let (e2, p2) = engine
        .project_host
        .host
        .bind_workspace(ws2.path(), Some("BotB"))
        .unwrap();
    let w1 = e1.workspace_id;
    let w2 = e2.workspace_id;
    let b1 = p1.registration_id.clone().unwrap();
    let b2 = p2.registration_id.clone().unwrap();
    let l1 = engine.project_host.host.logical_main(&p1).unwrap();
    let l2 = engine.project_host.host.logical_main(&p2).unwrap();
    enable_session_local_access(home.path(), &w1);
    enable_session_local_access(home.path(), &w2);
    engine.project_host.host.ensure_lease(&w1).unwrap();
    engine.project_host.host.ensure_lease(&w2).unwrap();

    let svc = peer_project_agent::matter::MatterService::new(home.path());
    let created = svc
        .create_user(
            &w1,
            "create-t6",
            serde_json::from_value(json!({
                "title": "T6 Security",
                "goal": "Test security fences",
                "doneMeans": "Fences hold",
            }))
            .unwrap(),
        )
        .unwrap();
    let matter_id = created.receipt["matterId"].as_str().unwrap().to_owned();
    let asked = svc
        .owner_gate(
            "project.matter.ask_gate",
            &json!({
                "version": 1,
                "workspaceId": w1,
                "matterId": matter_id,
                "operationId": "ask-t6",
                "revision": 1,
                "contextMd": "Security check",
                "questions": [{
                    "questionId": "q1",
                    "prompt": "Confirm?",
                    "options": [
                        {"id": "yes", "label": "Yes", "recommended": true},
                        {"id": "no", "label": "No", "recommended": false}
                    ]
                }]
            }),
        )
        .unwrap();
    let gate_id = asked["gate"]["gateId"].as_str().unwrap().to_owned();

    // 6C. Cross-bot / wrong-workspace gate answer MUST be hard-rejected!
    let view1 = rpc_call_engine(
        &engine,
        "project.bot.readProjectionV1",
        json!({
            "workspaceId": w1,
            "botId": b1,
            "logicalConversationId": l1,
            "limit": 32,
            "locale": "zh"
        }),
    )
    .await;
    let action1 = view1["result"]["actions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["kind"] == "decision_gate")
        .unwrap()
        .clone();

    let cross_bot = rpc_call_engine(
        &engine,
        "project.bot.answerDecisionGate",
        json!({
            "workspaceId": w1,
            "botId": b2,
            "logicalConversationId": l1,
            "actionId": action1["actionId"],
            "operationId": "cross-bot-op",
            "expectedVersion": action1["version"],
            "answers": [{"questionId": "q1", "optionId": "yes"}]
        }),
    )
    .await;
    assert_eq!(cross_bot["error"]["code"], -32003, "{cross_bot}");

    let cross_ws = rpc_call_engine(
        &engine,
        "project.bot.answerDecisionGate",
        json!({
            "workspaceId": w2,
            "botId": b2,
            "logicalConversationId": l2,
            "actionId": action1["actionId"],
            "operationId": "cross-ws-op",
            "expectedVersion": action1["version"],
            "answers": [{"questionId": "q1", "optionId": "yes"}]
        }),
    )
    .await;
    assert!(cross_ws["error"].is_object(), "{cross_ws}");

    // 6A. Mark an effect_unknown attempt on w1 -> answering gate MUST NOT auto-wake Main Bot!
    {
        let db = rusqlite::Connection::open(home.path().join(peer_store::matter::MATTER_DATABASE))
            .unwrap();
        db.execute(
            "INSERT INTO turn_attempts(attempt_id,logical_conversation_id,input_id,input_ref,idempotency_key,fingerprint,state,created_at,updated_at)
             VALUES('att-unk',?1,'in-unk','ref-unk','key-unk','fp-unk','effect_unknown',100,100)",
            [&l1],
        )
        .unwrap();
    }

    // 6B. Concurrent/duplicate gate answer idempotency:
    let payload = json!({
        "version": 1,
        "workspaceId": w1,
        "matterId": matter_id,
        "gateId": gate_id,
        "operationId": "t6-idempotent-op",
        "expectedVersion": 1,
        "expectedMatterVersion": asked["revision"],
        "answers": [{"questionId": "q1", "optionId": "yes"}]
    });
    let first = rpc_call_engine(&engine, "project.matter.answer_gate", payload.clone()).await;
    assert_eq!(first["result"]["ok"], true, "{first}");
    assert_eq!(first["result"]["replayed"], false);

    // Exact replay with same operationId + same answers -> idempotent replay!
    let replay = rpc_call_engine(&engine, "project.matter.answer_gate", payload.clone()).await;
    assert_eq!(replay["result"]["ok"], true, "{replay}");
    assert_eq!(replay["result"]["replayed"], true);

    // Same operationId with DIFFERENT answers -> IDEMPOTENCY_CONFLICT!
    let mut conflicting = payload.clone();
    conflicting["answers"] = json!([{"questionId": "q1", "optionId": "no"}]);
    let conflict = rpc_call_engine(&engine, "project.matter.answer_gate", conflicting).await;
    assert_eq!(conflict["result"]["ok"], false, "{conflict}");

    // New operationId after gate already answered -> VERSION_CONFLICT!
    let mut second_op = payload;
    second_op["operationId"] = json!("t6-second-op");
    let stale = rpc_call_engine(&engine, "project.matter.answer_gate", second_op).await;
    assert_eq!(stale["result"]["ok"], false, "{stale}");

    // Verify effect_unknown blocked auto-wake AND startup self-heal heals 0 rows!
    engine
        .project_host
        .host
        .recover_workspace_barrier(&w1, &engine.shutdown.child_token())
        .await
        .unwrap();
    let healed = engine
        .project_host
        .host
        .heal_stranded_answered_gates(&w1)
        .unwrap();
    assert_eq!(healed, 0);

    let k = MatterKernelV10::open_live(home.path()).unwrap();
    let snap = k
        .read_bot_projection_snapshot(&w1, &b1, &l1, None, 32)
        .unwrap();
    assert!(
        !snap
            .attempts
            .iter()
            .any(|a| a.input_id.starts_with("gate-resume:")),
        "effect_unknown must strictly prevent gate-resume wake admission"
    );
    assert_eq!(
        snap.activities
            .iter()
            .filter(|a| a.matter_id == matter_id && a.kind == "decision_answered")
            .count(),
        1
    );
    assert!(model.requests.lock().unwrap().is_empty());
    engine.shutdown_and_drain().await;
}

#[tokio::test]
async fn worker_effort_recovery_uses_the_exact_admission_and_keeps_dispatch_immutable() {
    let home = tempfile::tempdir().unwrap();
    let cancel = CancellationToken::new();
    let engine = CoreEngine::new(
        CoreServerConfig::new("test", home.path().into()),
        cancel.clone(),
        None,
    )
    .unwrap();
    let host = &engine.project_host;
    let config = json!({"version":2,"channels":[{"id":"group","provider":"openai","channelId":"openai-compatible",
        "authMethod":"api_key","baseUrl":"http://127.0.0.1:9/v1"}],"models":[
        {"id":"entry","model":"worker","groupId":"group","enabled":true,"supportsReasoning":true,
         "reasoningEffortLevels":["low","high"],"reasoningDefaultEffort":"low"}]});
    std::fs::write(home.path().join("llm-providers.json"), config.to_string()).unwrap();
    let origin = json!({"executionGeneration":"g2","activeAttemptId":"a2","followUpEpoch":2,
        "continueWorkerConversation":true,
        "workerRuntimeSelection":{"binding":{"kind":"peer","instanceId":"local:peer"},"fingerprint":"fp"},
        "modelSelection":{"worker":{"providerId":"group","family":"openai","modelProviderId":"entry",
            "modelId":"worker","reasoningEffort":"low","fastMode":false}},
        "runtimeAdmission":{"generation":"g2","epoch":2,"identity":{
            "runRuntimeKind":"peer","runtimeInstanceId":"local:peer","instanceConfigFingerprint":"fp",
            "modelProviderId":"entry","model":"worker","effort":"high","runId":"r","turnId":"a2","attemptId":"a2"}}});
    let model = host
        .load_worker_model("ws", &origin, &cancel)
        .await
        .unwrap();
    assert_eq!(model.provider_id(), "entry");
    assert_eq!(model.reasoning_effort(), Some("high"));
    assert_eq!(origin["modelSelection"]["worker"]["reasoningEffort"], "low");
    for field in [
        "/activeAttemptId",
        "/workerRuntimeSelection/fingerprint",
        "/workerRuntimeSelection/binding/instanceId",
        "/runtimeAdmission/identity/modelProviderId",
        "/runtimeAdmission/identity/model",
        "/continueWorkerConversation",
    ] {
        let mut mismatch = origin.clone();
        *mismatch.pointer_mut(field).unwrap() = json!("changed");
        assert!(
            host.load_worker_model("ws", &mismatch, &cancel)
                .await
                .is_err(),
            "{field}"
        );
    }
    // Two absent fields comparing equal must not establish continuity.
    for (dispatch, admitted, value) in [
        (
            "/executionGeneration",
            "/runtimeAdmission/generation",
            Value::Null,
        ),
        ("/followUpEpoch", "/runtimeAdmission/epoch", Value::Null),
        (
            "/activeAttemptId",
            "/runtimeAdmission/identity/attemptId",
            json!(""),
        ),
        (
            "/runtimeAdmission/identity/modelProviderId",
            "/runtimeAdmission/identity/modelProviderId",
            Value::Null,
        ),
        (
            "/runtimeAdmission/identity/model",
            "/runtimeAdmission/identity/model",
            Value::Null,
        ),
    ] {
        let mut incomplete = origin.clone();
        *incomplete.pointer_mut(dispatch).unwrap() = value.clone();
        *incomplete.pointer_mut(admitted).unwrap() = value;
        assert!(
            host.recover_worker_selection(&incomplete, None).is_err(),
            "{admitted}"
        );
    }
    engine.shutdown_and_drain().await;
}

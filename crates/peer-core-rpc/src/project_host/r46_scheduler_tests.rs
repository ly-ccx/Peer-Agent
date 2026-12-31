use super::*;
mod cold_idle;
mod handoff;
mod model_handoff;
#[cfg(all(feature = "local-daily", not(feature = "local-acceptance")))]
mod selected_folders;
use crate::{CoreEngine, CoreServerConfig};
use peer_protocol::LocalAccessLevel;
use peer_store::matter::v10::{self as db, MatterKernelV10, actor_for};
use peer_store::matter::v11::{
    DeliveryEngineKind, DeliveryHeadState, DeliveryIntent, DeliverySenderKind, DeliveryTargetKind,
    EnqueueDeliveryCmd, SyncHeadCmd,
};
use std::{
    path::Path,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::TcpListener,
    sync::Notify,
    time::timeout,
};

use super::handoff_recovery_tests::fixture::{mock_model, seed_injected_model, sse_text};

struct ControlledMockServer {
    endpoint: String,
    _task: tokio::task::JoinHandle<()>,
}

async fn start_gated_mock_server(
    turn_counter: Arc<AtomicUsize>,
    turn1_entered: Arc<Notify>,
    turn1_release: Arc<Notify>,
    seen_user_texts: Arc<Mutex<Vec<String>>>,
) -> ControlledMockServer {
    start_gated_at(
        1,
        turn_counter,
        turn1_entered,
        turn1_release,
        seen_user_texts,
    )
    .await
}

async fn start_gated_at(
    gate: usize,
    turn_counter: Arc<AtomicUsize>,
    turn1_entered: Arc<Notify>,
    turn1_release: Arc<Notify>,
    seen_user_texts: Arc<Mutex<Vec<String>>>,
) -> ControlledMockServer {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}/chat/completions", listener.local_addr().unwrap());
    let task = tokio::spawn(async move {
        loop {
            let Ok((mut socket, _)) = listener.accept().await else {
                break;
            };
            let turn_counter = Arc::clone(&turn_counter);
            let turn1_entered = Arc::clone(&turn1_entered);
            let turn1_release = Arc::clone(&turn1_release);
            let seen_user_texts = Arc::clone(&seen_user_texts);
            tokio::spawn(async move {
                let mut header = Vec::new();
                let mut byte = [0u8; 1];
                while !header.ends_with(b"\r\n\r\n") {
                    if socket.read_exact(&mut byte).await.is_err() {
                        return;
                    }
                    header.push(byte[0]);
                    if header.len() > 65_536 {
                        return;
                    }
                }
                let header_str = String::from_utf8_lossy(&header);
                let len = header_str
                    .lines()
                    .find_map(|line| {
                        let (k, v) = line.split_once(':')?;
                        k.eq_ignore_ascii_case("content-length")
                            .then(|| v.trim().parse::<usize>().ok())
                            .flatten()
                    })
                    .unwrap_or(0);
                let mut body = vec![0u8; len];
                if len > 0 && socket.read_exact(&mut body).await.is_err() {
                    return;
                }
                let req_json: Value = serde_json::from_slice(&body).unwrap_or_else(|_| json!({}));
                let content = req_json["messages"]
                    .as_array()
                    .and_then(|msgs| {
                        msgs.iter()
                            .rev()
                            .find(|m| m["role"] == "user")
                            .map(|m| &m["content"])
                    })
                    .unwrap_or(&Value::Null);
                let last_user = content.as_str().unwrap_or("");
                let idx = turn_counter.fetch_add(1, Ordering::SeqCst) + 1;
                // Keep multimodal parts for assertions without echoing an image in SSE.
                let recorded = if content.is_array() {
                    content.to_string()
                } else {
                    last_user.to_owned()
                };
                seen_user_texts.lock().unwrap().push(recorded);
                if idx == gate {
                    // Exactly one waiter. The mock can reach this point before
                    // submitInput returns, so the handshake needs a stored permit.
                    turn1_entered.notify_one();
                    let _ = timeout(Duration::from_secs(10), turn1_release.notified()).await;
                }
                let sse = sse_text(&format!("Reply #{idx}: {last_user}"));
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    sse.len(),
                    sse
                );
                let _ = socket.write_all(resp.as_bytes()).await;
                let _ = socket.shutdown().await;
            });
        }
    });
    ControlledMockServer {
        endpoint,
        _task: task,
    }
}

fn route_loader(endpoint: String) -> ModelLoader {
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

// Use the real daily desktop path on macOS. Other platforms must
// provision an isolated data home to issue scoped desktop receipts.
fn desktop_queue_home(home: &Path) {
    if cfg!(all(
        feature = "local-daily",
        not(feature = "local-acceptance"),
        not(target_os = "macos")
    )) {
        peer_runtime::manifest::RuntimeInstanceStore::create_isolated_worker_root(home).unwrap();
    } else {
        std::fs::create_dir_all(home).unwrap();
    }
}

fn start_engine(home: &Path, endpoint: String) -> Arc<CoreEngine> {
    start_with_loader(home, route_loader(endpoint))
}

fn start_with_loader(home: &Path, loader: ModelLoader) -> Arc<CoreEngine> {
    let mut config = CoreServerConfig::new("0.2.0-rc.1-test", home.to_owned());
    config.model_loader = Some(loader);
    start_with_config(config)
}

fn start_with_config(config: CoreServerConfig) -> Arc<CoreEngine> {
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

// Each temporary data home represents a different process. Do not leave
// readers in the process-wide registry or reuse them across a cold restart.
async fn shutdown_engine(engine: &CoreEngine) {
    engine.shutdown_and_drain().await;
    db::evict_actor(engine.project_host.host().data_home());
}

async fn rpc_call(engine: &Arc<CoreEngine>, method: &str, params: Value) -> Value {
    let (mut client, conn) = connect_scheduler_client(engine).await;
    let response = scheduler_request(&mut client, 2, method, params).await;
    drop(client);
    let _ = conn.await;
    response
}

async fn connect_scheduler_client(
    engine: &Arc<CoreEngine>,
) -> (
    BufReader<tokio::io::DuplexStream>,
    tokio::task::JoinHandle<()>,
) {
    let (client, server) = tokio::io::duplex(65_536);
    let (r, w) = tokio::io::split(server);
    let core = engine.clone();
    let conn = tokio::spawn(async move {
        let _ = crate::serve_connection(core, r, w).await;
    });
    let mut client = BufReader::new(client);
    let init = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "core.initialize",
        "params": {
            "protocolVersion": crate::PROTOCOL_VERSION,
            "authToken": "test-token",
            "client": {"name": "scheduler-fixture", "version": "1.0.0"}
        },
    });
    client
        .get_mut()
        .write_all(format!("{init}\n").as_bytes())
        .await
        .unwrap();
    let mut line = String::new();
    for _ in 0..16 {
        line.clear();
        if client.read_line(&mut line).await.unwrap() == 0 {
            break;
        }
        let parsed: Value = serde_json::from_str(&line).unwrap();
        if parsed.get("id") == Some(&json!(1)) {
            break;
        }
    }
    engine.hub.scheduler_test_desktop();
    (client, conn)
}

async fn scheduler_request(
    client: &mut BufReader<tokio::io::DuplexStream>,
    id: u32,
    method: &str,
    params: Value,
) -> Value {
    let mut line = String::new();
    let req = json!({
        "jsonrpc": "2.0",
        "id": id,
        "method": method,
        "params": params,
    });
    client
        .get_mut()
        .write_all(format!("{req}\n").as_bytes())
        .await
        .unwrap();
    let mut response = Value::Null;
    for _ in 0..32 {
        line.clear();
        if client.read_line(&mut line).await.unwrap() == 0 {
            break;
        }
        let parsed: Value = serde_json::from_str(&line).unwrap();
        if parsed.get("id") == Some(&json!(id)) {
            response = parsed;
            break;
        }
    }
    response
}

fn setup_workspace(
    home: &Path,
    ws_dir: &Path,
    engine: &Arc<CoreEngine>,
) -> (String, String, String) {
    seed_injected_model(home);
    let rt = &engine.project_host;
    let (entry, profile) = rt.host.bind_workspace(ws_dir, Some("DaPi")).unwrap();
    let workspace = entry.workspace_id;
    let bot_id = profile.registration_id.clone().unwrap();
    let logical = rt.host.logical_main(&profile).unwrap();
    let policies = PolicyStore::new(home);
    if !home.join("project-runtime/bot-access.sqlite").exists() {
        policies
            .initialize(LocalAccessLevel::FullLocal, &now_iso(), None)
            .unwrap();
    }
    let pol = policies.read_or_register(&workspace, &now_iso()).unwrap();
    policies
        .update_existing(
            &workspace,
            pol.revision,
            LocalAccessLevel::FullLocal,
            &now_iso(),
        )
        .unwrap();
    rt.host.ensure_lease(&workspace).unwrap();
    rt.set_recovery_ready(&workspace);
    rt.start_due_work(engine.shutdown.child_token());
    (workspace, bot_id, logical)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn r46_main_chat_auto_drains_queued_user_messages_with_active_background_worker() {
    let dir = tempfile::tempdir().unwrap();
    let ws_dir = dir.path().join("project");
    std::fs::create_dir_all(&ws_dir).unwrap();
    let home = dir.path().join("home");
    desktop_queue_home(&home);

    let turns = Arc::new(AtomicUsize::new(0));
    let turn1_entered = Arc::new(Notify::new());
    let turn1_release = Arc::new(Notify::new());
    let seen = Arc::new(Mutex::new(Vec::new()));
    let srv = start_gated_mock_server(
        Arc::clone(&turns),
        Arc::clone(&turn1_entered),
        Arc::clone(&turn1_release),
        Arc::clone(&seen),
    )
    .await;
    let engine = start_engine(&home, srv.endpoint.clone());
    let (ws, bot_id, logical) = setup_workspace(&home, &ws_dir, &engine);

    // Seed an active background child worker (`matter_runs.state = 'running'`) to prove
    // INV-17 orthogonality: background child work MUST NEVER block MainChat queue drain!
    {
        let mut k = MatterKernelV10::open_live(&home).unwrap();
        let writer = k.workspace_writer_state(&ws).unwrap().unwrap();
        let fence = db::Fence {
            workspace: &ws,
            owner: &writer.owner,
            generation: writer.generation,
            now: chrono::Utc::now().timestamp_millis(),
        };
        k.initialize_run(
            db::Operation {
                fence,
                key: "r46-bg-worker-1",
            },
            &logical,
            db::Run {
                matter: "m-bg-92",
                run: "run-bg-92",
                epoch: 0,
                version: 1,
            },
            "sess-bg-92",
            &json!({"deliveryContract":"code_patch","executionMode":"write","isolation":"worktree"}),
            60_000,
        )
        .unwrap();
    }

    // 1. Submit Turn 1 and wait until model call 1 is actively running.
    let sub1 = rpc_call(
        &engine,
        "project.bot.submitInput",
        json!({
            "workspaceId": ws,
            "registrationId": bot_id, "conversationId": logical,
            "inputId": "r46-t1",
            "text": "turn one question",
            "surface": "desktop",
        }),
    )
    .await;
    assert_eq!(sub1["result"]["ok"], true, "{sub1}");
    timeout(Duration::from_secs(5), turn1_entered.notified())
        .await
        .expect("Turn 1 must enter mock server");

    // Only the original-preserving desktop queue can accept this reply.
    let queues_original = cfg!(all(
        feature = "local-daily",
        not(feature = "local-acceptance")
    ));
    let queued = 2 + usize::from(queues_original);
    {
        let k = MatterKernelV10::open_live_readonly(&home).unwrap();
        let snap = k
            .read_bot_projection_snapshot(&ws, &bot_id, &logical, None, 32)
            .unwrap();
        let parent = &snap
            .attempts
            .iter()
            .find(|a| a.input_id == "r46-t1")
            .unwrap()
            .input_ref;
        let response=rpc_call(&engine,"project.bot.submitInput",json!({
            "workspaceId": ws, "surface":"desktop", "registrationId":bot_id, "conversationId":logical,
            "inputId":"r46-busy-quote","text":"quoted follow-up", "quoteRefs":[parent,"turn one question"]
        })).await;
        if queues_original {
            assert_eq!(response["result"]["ok"], true, "{response}");
            assert_eq!(
                response["result"]["status"], "queued_for_next_turn",
                "{response}"
            );
        } else {
            assert_eq!(
                response["result"],
                json!({"ok":false,"code":peer_contract::delivery_receipt::DIRECT_BUSY,"inputId":"r46-busy-quote"}),
                "{response}"
            );
        }
        let snap = k
            .read_bot_projection_snapshot(&ws, &bot_id, &logical, None, 32)
            .unwrap();
        assert!(!snap.attempts.iter().any(|a| a.input_id == "r46-busy-quote"));
    }

    // 2. While Turn 1 is active, send both messages through the current desktop contract.
    let q1 = rpc_call(
        &engine,
        "project.bot.submitInput",
        json!({
            "workspaceId": ws, "surface":"desktop",
            "registrationId": bot_id, "conversationId": logical,
            "inputId": "r46-q1",
            "text": "queued first via tray",
        }),
    )
    .await;
    assert_eq!(q1["result"]["ok"], true, "{q1}");
    assert_eq!(q1["result"]["status"], "queued_for_next_turn", "{q1}");

    let q2 = rpc_call(
        &engine,
        "project.bot.submitInput",
        json!({
            "workspaceId": ws,
            "registrationId": bot_id, "conversationId": logical,
            "inputId": "r46-q2",
            "text": "queued second via submitInput",
            "surface": "desktop",
        }),
    )
    .await;
    assert_eq!(q2["result"]["ok"], true, "{q2}");
    assert_eq!(q2["result"]["status"], "queued_for_next_turn", "{q2}");

    // Verify projected snapshot shows all queued items + orthogonal activeWorkers == 1!
    let list_during = rpc_call(
        &engine,
        "worker.queue.list",
        json!({
            "workspaceId": ws,
            "targetKind": "main_chat",
            "targetId": logical,
        }),
    )
    .await;
    assert_eq!(
        list_during["result"]["items"].as_array().unwrap().len(),
        queued,
        "{list_during}"
    );
    assert_eq!(
        list_during["result"]["background"]["activeWorkers"], 1,
        "{list_during}"
    );
    assert_ne!(list_during["result"]["slotPhase"], "idle", "{list_during}");

    // 3. Release Turn 1. The accepted inputs MUST auto-drain
    //    in strict FIFO order without any manual click or timer!
    turn1_release.notify_one();
    timeout(Duration::from_secs(10), async {
        loop {
            if turns.load(Ordering::SeqCst) > queued {
                let list_now = rpc_call(
                    &engine,
                    "worker.queue.list",
                    json!({
                        "workspaceId": ws,
                        "targetKind": "main_chat",
                        "targetId": logical,
                    }),
                )
                .await;
                if list_now["result"]["slotPhase"] == "idle"
                    && list_now["result"]["items"]
                        .as_array()
                        .is_some_and(Vec::is_empty)
                {
                    assert_eq!(list_now["result"]["drainPolicy"], "auto", "{list_now}");
                    assert_eq!(
                        list_now["result"]["background"]["activeWorkers"], 1,
                        "{list_now}"
                    );
                    break;
                }
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("Queued messages must auto-drain after Turn 1 finishes even with live bg worker");

    let recorded = seen.lock().unwrap().clone();
    assert_eq!(
        recorded.len(),
        1 + queued,
        "expected each input exactly once: {recorded:?}"
    );
    assert!(recorded[0].contains("turn one question"), "{recorded:?}");
    if queues_original {
        assert!(recorded[1].contains("quoted follow-up"), "{recorded:?}");
        assert!(recorded[1].contains("turn one question"), "{recorded:?}");
    }
    assert!(
        recorded[queued - 1].contains("queued first via tray"),
        "{recorded:?}"
    );
    assert!(
        recorded[queued].contains("queued second via submitInput"),
        "{recorded:?}"
    );

    shutdown_engine(&engine).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn r46_stop_turn_pauses_queue_and_resume_queue_advances_in_order() {
    let dir = tempfile::tempdir().unwrap();
    let ws_dir = dir.path().join("project");
    std::fs::create_dir_all(&ws_dir).unwrap();
    let home = dir.path().join("home");
    std::fs::create_dir_all(&home).unwrap();

    let turns = Arc::new(AtomicUsize::new(0));
    let turn1_entered = Arc::new(Notify::new());
    let turn1_release = Arc::new(Notify::new());
    let seen = Arc::new(Mutex::new(Vec::new()));
    let srv = start_gated_mock_server(
        Arc::clone(&turns),
        Arc::clone(&turn1_entered),
        Arc::clone(&turn1_release),
        Arc::clone(&seen),
    )
    .await;
    let engine = start_engine(&home, srv.endpoint.clone());
    let (ws, bot_id, logical) = setup_workspace(&home, &ws_dir, &engine);

    // 1. Start Turn 1 and hold it open.
    let sub1 = rpc_call(
        &engine,
        "project.bot.submitInput",
        json!({
            "workspaceId": ws,
            "registrationId": bot_id, "conversationId": logical,
            "inputId": "r46-stop-t1",
            "text": "initial turn to stop",
            "surface": "desktop",
        }),
    )
    .await;
    assert_eq!(sub1["result"]["ok"], true, "{sub1}");
    timeout(Duration::from_secs(5), turn1_entered.notified())
        .await
        .expect("Turn 1 must enter mock server");

    // 2. Enqueue 2 follow-ups into tray.
    for (id, text) in [("r46-stop-q1", "paused one"), ("r46-stop-q2", "paused two")] {
        let q = rpc_call(
            &engine,
            "project.bot.submitInput",
            json!({
                "workspaceId": ws, "surface":"desktop",
                "registrationId": bot_id, "conversationId": logical,
                "inputId": id,
                "text": text,
            }),
        )
        .await;
        assert_eq!(q["result"]["status"], "queued_for_next_turn", "{q}");
    }

    // 3. Stop active turn -> MUST settle into `(Idle, PausedAfterStop)` keeping BOTH queued items!
    let turn_id = engine
        .project_host
        .host
        .runner()
        .activity_for(&ws)
        .map(|a| a.turn_id)
        .unwrap_or_else(|| "preparing".into());
    let stopped = rpc_call(
        &engine,
        "project.bot.stopResponse",
        json!({ "workspaceId": ws, "turnId": turn_id }),
    )
    .await;
    assert_eq!(stopped["result"]["ok"], true, "{stopped}");
    turn1_release.notify_one();

    timeout(Duration::from_secs(5), async {
        loop {
            let list = rpc_call(
                &engine,
                "worker.queue.list",
                json!({
                    "workspaceId": ws,
                    "targetKind": "main_chat",
                    "targetId": logical,
                }),
            )
            .await;
            if list["result"]["slotPhase"] == "idle" {
                assert_eq!(list["result"]["drainPolicy"], "paused_after_stop", "{list}");
                assert_eq!(
                    list["result"]["items"].as_array().unwrap().len(),
                    2,
                    "{list}"
                );
                break;
            }
            tokio::time::sleep(Duration::from_millis(40)).await;
        }
    })
    .await
    .expect("Stopped turn must transition to (Idle, PausedAfterStop)");

    // Confirm zero leaked auto-drain while paused!
    tokio::time::sleep(Duration::from_millis(250)).await;
    assert_eq!(
        turns.load(Ordering::SeqCst),
        1,
        "PausedAfterStop must NOT auto-drain any queued turn"
    );

    // 4. ResumeQueue -> MUST drain `paused one` then `paused two` in FIFO order!
    let legacy = rpc_call(
        &engine,
        "worker.queue.action",
        json!({
            "workspaceId":ws,"targetKind":"main_chat","targetId":logical,"action":"resume_queue",
        }),
    )
    .await;
    assert_eq!(legacy["error"]["message"], "UPGRADE_REQUIRED");
    #[cfg(any(feature = "local-acceptance", feature = "local-daily"))]
    handoff::resume(&engine, &home, &ws, &bot_id, &logical).await;
    #[cfg(not(any(feature = "local-acceptance", feature = "local-daily")))]
    {
        // The ordinary build offers no queue writes over RPC. Exercise the
        // internal scheduler on this isolated engine after asserting refusal.
        let req = serde_json::from_value(json!({
            "workspaceId":ws,"targetKind":"main_chat","targetId":logical,
            "operationId":"r46-resume","action":"resume_queue",
        }))
        .unwrap();
        assert!(
            engine
                .project_host
                .host
                .supervisor()
                .execute_worker_queue_action(&req, "owner:desktop")
                .unwrap()
                .ok
        );
        crate::worker_delivery_rpc::finalize_and_advance_main_chat(
            &engine.project_host,
            &ws,
            Some(&logical),
            peer_store::matter::v11::FinalizeTurnDisposition::Completed,
        );
    }

    timeout(Duration::from_secs(10), async {
        loop {
            if turns.load(Ordering::SeqCst) >= 3 {
                let list = rpc_call(
                    &engine,
                    "worker.queue.list",
                    json!({
                        "workspaceId": ws,
                        "targetKind": "main_chat",
                        "targetId": logical,
                    }),
                )
                .await;
                if list["result"]["slotPhase"] == "idle"
                    && list["result"]["items"]
                        .as_array()
                        .is_some_and(Vec::is_empty)
                {
                    assert_eq!(list["result"]["drainPolicy"], "auto", "{list}");
                    break;
                }
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("ResumeQueue must drain both paused items to Idle + Auto");

    let recorded = seen.lock().unwrap().clone();
    assert_eq!(recorded.len(), 3, "{recorded:?}");
    assert!(recorded[1].contains("paused one"), "{recorded:?}");
    assert!(recorded[2].contains("paused two"), "{recorded:?}");

    shutdown_engine(&engine).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn r46_startup_reconcile_heals_pre_r46_zombie_head_and_drains_stuck_queue() {
    let dir = tempfile::tempdir().unwrap();
    let ws_dir = dir.path().join("project");
    std::fs::create_dir_all(&ws_dir).unwrap();
    let home = dir.path().join("home");
    std::fs::create_dir_all(&home).unwrap();

    let turns = Arc::new(AtomicUsize::new(0));
    let turn1_entered = Arc::new(Notify::new());
    let turn1_release = Arc::new(Notify::new());
    turn1_release.notify_one();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let srv = start_gated_mock_server(
        Arc::clone(&turns),
        Arc::clone(&turn1_entered),
        Arc::clone(&turn1_release),
        Arc::clone(&seen),
    )
    .await;
    let engine = start_engine(&home, srv.endpoint.clone());
    let (ws, _bot_id, logical) = setup_workspace(&home, &ws_dir, &engine);

    // Seed pre-r46 stuck state: zombie `head.state = 'running'` from dead daemon + 1 queued message.
    let actor = actor_for(&home).unwrap();
    let now_ms = chrono::Utc::now().timestamp_millis();
    actor
        .sync_delivery_head(SyncHeadCmd {
            scope: ws.clone(),
            target_kind: DeliveryTargetKind::MainChat,
            target_id: logical.clone(),
            matter_id: None,
            run_id: None,
            session_id: Some(logical.clone()),
            state: DeliveryHeadState::Running,
            engine_kind: DeliveryEngineKind::Peer,
            supports_mid_turn_steer: true,
            active_turn_id: Some("dead-r45h-tick".into()),
            pending_approval: false,
            superseded_by_run_id: None,
            now_ms,
        })
        .unwrap();
    actor
        .enqueue_or_resume_delivery(EnqueueDeliveryCmd {
            delivery_id: "qmsg-zombie-1".into(),
            scope: ws.clone(),
            target_kind: DeliveryTargetKind::MainChat,
            target_id: logical.clone(),
            matter_id: None,
            run_id: None,
            session_id: Some(logical.clone()),
            sender_kind: DeliverySenderKind::User,
            sender_ref: "owner:desktop".into(),
            intent: DeliveryIntent::Followup,
            body_text: "heal me on boot".into(),
            attachments_json: "[]".into(),
            engine_kind: DeliveryEngineKind::Peer,
            supports_mid_turn_steer: true,
            ack_unknown_risk: false,
            interrupt_requested: false,
            write_mode: false,
            claim_owner: "dead-r45h".into(),
            claim_ttl_ms: 60_000,
            now_ms: now_ms + 10,
        })
        .unwrap();

    // Run startup reconciliation once -> heals zombie head and auto-drains `qmsg-zombie-1`!
    engine.project_host.reconcile_startup_slots_once(&ws);
    let wait_res = timeout(Duration::from_secs(5), async {
        loop {
            if turns.load(Ordering::SeqCst) >= 1 {
                let list = rpc_call(
                    &engine,
                    "worker.queue.list",
                    json!({
                        "workspaceId": ws,
                        "targetKind": "main_chat",
                        "targetId": logical,
                    }),
                )
                .await;
                if list["result"]["slotPhase"] == "idle"
                    && list["result"]["items"]
                        .as_array()
                        .is_some_and(Vec::is_empty)
                {
                    break;
                }
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await;
    if wait_res.is_err() {
        let list = rpc_call(
            &engine,
            "worker.queue.list",
            json!({
                "workspaceId": ws,
                "targetKind": "main_chat",
                "targetId": logical,
            }),
        )
        .await;
        let k = MatterKernelV10::open_live_readonly(&home).unwrap();
        let active_fg = actor
            .has_active_foreground_attempt(&ws, Some(&logical))
            .ok();
        let mem_active = engine.project_host.has_live_foreground_slot_in_memory(&ws);
        let turns_n = turns.load(Ordering::SeqCst);
        let seen_now = seen.lock().unwrap().clone();
        drop(k);
        panic!(
            "reconcile timeout: turns={turns_n} seen={seen_now:?} mem_active={mem_active} active_fg={active_fg:?} list={list}"
        );
    }

    let recorded = seen.lock().unwrap().clone();
    assert_eq!(recorded.len(), 1, "{recorded:?}");
    assert!(recorded[0].contains("heal me on boot"), "{recorded:?}");

    shutdown_engine(&engine).await;
}

/// ADR 176 §3.2 Priority 2 > Priority 3: when BOTH a user queued follow-up and a
/// ready settled `worker_mailbox` exist while Turn 1 is active, releasing Turn 1
/// MUST execute the user queued follow-up BEFORE the parent wake, and MUST then
/// execute the parent wake right after the user queue drains (zero dropped wakes!).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn r46_priority_user_queue_runs_before_ready_worker_mailbox_wake_then_wake_runs() {
    let dir = tempfile::tempdir().unwrap();
    let ws_dir = dir.path().join("project");
    std::fs::create_dir_all(&ws_dir).unwrap();
    let home = dir.path().join("home");
    std::fs::create_dir_all(&home).unwrap();

    let turns = Arc::new(AtomicUsize::new(0));
    let turn1_entered = Arc::new(Notify::new());
    let turn1_release = Arc::new(Notify::new());
    let seen = Arc::new(Mutex::new(Vec::new()));
    let srv = start_gated_mock_server(
        Arc::clone(&turns),
        Arc::clone(&turn1_entered),
        Arc::clone(&turn1_release),
        Arc::clone(&seen),
    )
    .await;
    let engine = start_engine(&home, srv.endpoint.clone());
    let (ws, bot_id, logical) = setup_workspace(&home, &ws_dir, &engine);

    // 1. Start Turn 1 and hold it inside the mock model server.
    let sub1 = rpc_call(
        &engine,
        "project.bot.submitInput",
        json!({
            "workspaceId": ws,
            "registrationId": bot_id, "conversationId": logical,
            "inputId": "r46-p-t1",
            "text": "initial turn one",
            "surface": "desktop",
        }),
    )
    .await;
    assert_eq!(sub1["result"]["ok"], true, "{sub1}");
    timeout(Duration::from_secs(5), turn1_entered.notified())
        .await
        .expect("Turn 1 must enter mock server");

    // 2. While Turn 1 is running, enqueue a user follow-up (Priority 2) AND settle
    //    a background worker run creating a ready `worker_mailbox(kind='settled')` (Priority 3).
    let q_user = rpc_call(
        &engine,
        "project.bot.submitInput",
        json!({
            "workspaceId": ws, "surface":"desktop",
            "registrationId": bot_id, "conversationId": logical,
            "inputId": "r46-p-user-q1",
            "text": "USER_QUEUE_PRIORITY_2_MSG",
        }),
    )
    .await;
    assert_eq!(q_user["result"]["ok"], true, "{q_user}");
    assert_eq!(
        q_user["result"]["status"], "queued_for_next_turn",
        "{q_user}"
    );

    {
        let mut k = MatterKernelV10::open_live(&home).unwrap();
        let writer = k.workspace_writer_state(&ws).unwrap().unwrap();
        let now_ms = chrono::Utc::now().timestamp_millis();
        let fence = db::Fence {
            workspace: &ws,
            owner: &writer.owner,
            generation: writer.generation,
            now: now_ms,
        };
        let run = db::Run {
            matter: "m-prio-92",
            run: "run-prio-92",
            epoch: 0,
            version: 1,
        };
        k.initialize_run(
            db::Operation {
                fence,
                key: "r46-prio-init",
            },
            &logical,
            run,
            "sess-prio-92",
            &json!({"deliveryContract":"research_report","executionMode":"read_only","isolation":"none"}),
            60_000,
        )
        .unwrap();
        k.settle_run(
            db::Operation {
                fence,
                key: "r46-prio-settle",
            },
            run,
            db::Evidence {
                report_digest: "prio-rep-sha",
                commit: None,
                evidence_refs: vec!["proof".into()],
                outcome: "completed",
                lease_token: 1,
            },
        )
        .unwrap();
    }
    engine.project_host.notify_due_work_and_wake(&ws);

    // 3. Release Turn 1 -> MUST run Turn 2 = USER_QUEUE_PRIORITY_2_MSG BEFORE Turn 3 = ParentWake!
    turn1_release.notify_one();
    timeout(Duration::from_secs(10), async {
        loop {
            let k = MatterKernelV10::open_live_readonly(&home).unwrap();
            let acked: i64 = k
                .db_ref()
                .query_row(
                    "SELECT count(*) FROM worker_mailbox b
                     JOIN matter_results r USING(matter_id,run_id,epoch)
                     JOIN timeline_outbox t ON t.deterministic_message_id=r.finalization_reply_message_id
                     JOIN turn_attempts a ON a.attempt_id=t.entity_id AND a.timeline_message_id=t.deterministic_message_id
                     WHERE b.run_id='run-prio-92' AND b.state='acked'
                     AND r.finalization_status='completed' AND r.timeline_delivery_status='acked'
                     AND a.state='answered' AND t.state='acked' AND t.purpose='answer'
                     AND length(trim(r.finalization_summary))>0",
                    [],
                    |r| r.get(0),
                )
                .expect("read correlated parent acknowledgement");
            if turns.load(Ordering::SeqCst) >= 3 && acked == 1 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("Both user queued follow-up AND deferred worker_mailbox parent wake must complete");

    let recorded = seen.lock().unwrap().clone();
    assert_eq!(recorded.len(), 3, "{recorded:?}");
    assert!(
        recorded[0].contains("initial turn one"),
        "Turn 1 mismatch: {recorded:?}"
    );
    assert!(
        recorded[1].contains("USER_QUEUE_PRIORITY_2_MSG"),
        "Priority 2 user queued message MUST execute BEFORE Priority 3 worker wake! got={recorded:?}"
    );
    assert!(
        recorded[2].contains("[Autonomous Progression Wake]"),
        "Priority 3 ready worker_mailbox wake MUST execute right after user queue drains! got={recorded:?}"
    );

    // Receipt completion is not a substitute for checking the user claim.
    // The original item must have exactly one durable answer and no live claim.
    {
        let k = MatterKernelV10::open_live_readonly(&home).unwrap();
        let counts: (i64, i64, i64) = k.db_ref().query_row(
            "SELECT
                (SELECT count(*) FROM worker_deliveries d
                 JOIN turn_attempts a ON a.input_id=d.delivery_id AND a.logical_conversation_id=d.target_id
                 WHERE d.scope=?1 AND d.target_id=?2 AND d.target_kind='main_chat'
                   AND d.body_text='USER_QUEUE_PRIORITY_2_MSG' AND d.delivery_status='delivered'
                   AND d.claim_owner IS NULL AND d.claim_lease_until IS NULL AND a.state='answered'),
                (SELECT count(*) FROM worker_deliveries WHERE scope=?1 AND target_id=?2
                   AND target_kind='main_chat' AND delivery_status IN ('queued','claimed')),
                (SELECT count(*) FROM worker_mailbox WHERE run_id='run-prio-92' AND state!='acked')",
            rusqlite::params![ws,logical],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        ).expect("read final user and parent delivery facts");
        assert_eq!(counts, (1, 0, 0));
    }
    shutdown_engine(&engine).await;
}

fn idle_workspace() -> (
    tempfile::TempDir,
    std::path::PathBuf,
    Arc<CoreEngine>,
    String,
    String,
) {
    let dir = tempfile::tempdir().unwrap();
    let (home, project) = (dir.path().join("home"), dir.path().join("project"));
    std::fs::create_dir_all(&home).unwrap();
    std::fs::create_dir_all(&project).unwrap();
    let engine = start_engine(&home, "http://127.0.0.1:1/chat/completions".into());
    let (ws, _, logical) = setup_workspace(&home, &project, &engine);
    (dir, home, engine, ws, logical)
}

/// Historical handoff intent can remain in a closed brief. It must be
/// inspectable without attempting a new successor or occupying MainChat.
fn seed_idle_handoff(
    home: &Path,
    logical: &str,
    n: i64,
    status: &str,
    settling: bool,
    phase: &str,
) -> String {
    let db = rusqlite::Connection::open(home.join(peer_store::matter::MATTER_DATABASE)).unwrap();
    let brief = json!({
        "status": "in_progress", "cancelSettling": false,
        "pendingHandoff": {
            "phase": phase,
            "request": {"anchors": [], "conversation": logical, "args": {}, "marker": n}
        }
    })
    .to_string();
    let inserted = db.execute(
        "INSERT INTO matters(matter_id,scope,owner_bot_id,logical_conversation_id,number,
             brief_revision,brief_json,status,delivery_contract,changed_at,created_at,cancel_json,delivery_json)
         SELECT ?1,workspace_id,bot_id,logical_conversation_id,?2,1,?3,?4,'code_patch',100,100,?5,
             CASE WHEN ?4='delivered' THEN '{}' END FROM logical_conversations WHERE logical_conversation_id=?6",
        rusqlite::params![format!("matter-{n}"), n, brief, status, json!({"settling":settling}).to_string(), logical],
    ).unwrap();
    assert_eq!(inserted, 1);
    brief
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn r46_idle_closed_handoffs_are_history_not_workspace_wakes() {
    let (_dir, home, engine, ws, logical) = idle_workspace();
    let rt = &engine.project_host;
    let original = seed_idle_handoff(&home, &logical, 1, "cancelled", false, "stopping_old");
    seed_idle_handoff(&home, &logical, 2, "delivered", false, "requested");
    seed_idle_handoff(&home, &logical, 3, "in_progress", true, "stopping_old");
    let pending = || {
        peer_store::matter::MatterStore::new(&home)
            .require(&ws, peer_store::matter::MatterQuery::pending_handoffs())
            .unwrap()
    };
    assert!(
        pending().is_empty(),
        "closed or cancelling handoff re-admitted"
    );
    for _ in 0..3 {
        assert!(!rt.has_pending_wake(&ws));
        let summary = rt.run_single_tick_locked(&ws, &engine.shutdown, None).await;
        assert!(!summary.ran_foreground_slot);
    }
    let db = MatterKernelV10::open_live_readonly(&home).unwrap();
    let saved: String = db
        .db_ref()
        .query_row(
            "SELECT brief_json FROM matters WHERE matter_id='matter-1'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(saved, original);
    // The final mirror/receipt for an already activated successor still needs settlement.
    seed_idle_handoff(&home, &logical, 4, "delivered", false, "activated");
    let retained = pending();
    assert_eq!(retained.len(), 1);
    assert_eq!(retained[0]["marker"], 4);
    shutdown_engine(&engine).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn r46_idle_unresolved_matter_maintenance_does_not_claim_main_chat() {
    let (_dir, home, engine, ws, logical) = idle_workspace();
    let rt = &engine.project_host;
    // A blocked, still active handoff remains eligible for background reconciliation.
    seed_idle_handoff(&home, &logical, 1, "in_progress", false, "stopping_old");
    let facts = || {
        let db = MatterKernelV10::open_live_readonly(&home).unwrap();
        db.db_ref()
            .query_row(
                "SELECT
                (SELECT coalesce(max(state_revision),0) FROM worker_scheduler_slots
                 WHERE target_kind='main_chat' AND target_id=?1),
                (SELECT count(*) FROM turn_attempts WHERE logical_conversation_id=?1)",
                [&logical],
                |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?)),
            )
            .unwrap()
    };
    let prior = facts();
    for _ in 0..3 {
        assert!(rt.has_pending_wake(&ws));
        let summary = rt.run_single_tick_locked(&ws, &engine.shutdown, None).await;
        assert!(
            !summary.ran_foreground_slot,
            "background tick occupied MainChat"
        );
        assert!(summary.should_dispatch_reviews);
        assert!(!rt.has_live_foreground_slot_in_memory(&ws));
        assert_eq!(facts(), prior);
    }
    shutdown_engine(&engine).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn r46_idle_timer_settles_once_without_a_chat_turn() {
    let (_dir, home, engine, ws, logical) = idle_workspace();
    let rt = &engine.project_host;
    let task = peer_project_agent::matter::MatterService::new(&home)
        .create_user(
            &ws,
            "due-wait",
            serde_json::from_value(json!({
                "title":"Check timer","goal":"Wake on time","doneMeans":"One status change"
            }))
            .unwrap(),
        )
        .unwrap();
    let matter = task.receipt["matterId"].as_str().unwrap();
    let db = rusqlite::Connection::open(home.join(peer_store::matter::MATTER_DATABASE)).unwrap();
    let waiting = json!({"reason":"scheduled","source":{"kind":"timer","ref":"1"}});
    assert_eq!(
        db.execute(
            "UPDATE matters SET status='waiting', waiting_json=?1 WHERE matter_id=?2",
            rusqlite::params![waiting.to_string(), matter]
        )
        .unwrap(),
        1
    );
    let state = || {
        db.query_row(
        "SELECT status,revision, (SELECT count(*) FROM turn_attempts WHERE logical_conversation_id=?2)
         FROM matters WHERE matter_id=?1", [matter, &logical], |r| Ok((r.get::<_,String>(0)?,r.get::<_,i64>(1)?,r.get::<_,i64>(2)?))
    ).unwrap()
    };
    let rev = state().1;
    assert!(rt.has_pending_wake(&ws));
    let cancelled = engine.shutdown.child_token();
    cancelled.cancel();
    assert!(
        rt.host
            .advance_background_work(&ws, &cancelled)
            .unwrap()
            .is_empty()
    );
    assert_eq!(state(), ("waiting".to_string(), rev, 0));
    let result = rt.run_single_tick_locked(&ws, &engine.shutdown, None).await;
    assert!(!result.ran_foreground_slot);
    assert_eq!(state(), ("pending".to_string(), rev + 1, 0));
    rt.host
        .advance_background_work(&ws, &engine.shutdown)
        .unwrap();
    assert_eq!(state(), ("pending".to_string(), rev + 1, 0));
    shutdown_engine(&engine).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn r46_idle_worker_promotion_preserves_the_only_start_notification() {
    use peer_project_agent::{SpawnCriterion, SpawnSessionRequest};
    let (dir, _home, engine, workspace, parent_id) = idle_workspace();
    let host = &engine.project_host.host;
    let mut profile = host.profiles().read(&workspace).unwrap();
    profile.plan_approval = Some("writes".into());
    host.profiles().save(profile).unwrap();
    let sup = host.supervisor();
    let spawned = sup
        .spawn_session(
            SpawnSessionRequest {
                workspace_id: workspace.clone(),
                workspace_path: dir.path().join("project"),
                parent_conversation_id: parent_id,
                anchor_message_ids: vec!["input-1".into()],
                input_id: "1".into(),
                surface: "tui".into(),
                title: "Write hello".into(),
                brief: "Create hello.txt".into(),
                kind: "code".into(),
                read_only: false,
                resource_tags: Vec::new(),
                required_capabilities: vec!["local.file.write".into()],
                success_criteria: vec![SpawnCriterion {
                    id: Some("c1".into()),
                    kind: "file-exists".into(),
                    description: "hello.txt exists".into(),
                    command: None,
                    path: Some("hello.txt".into()),
                    expect: None,
                }],
                priority: "high".into(),
                depends_on: vec![],
                supersedes: None,
                objective_id: None,
                isolation: "none".into(),
                target_repo: None,
                base_ref: None,
                runtime_spec: None,
                worker_model_selection: json!({
                    "providerId": "env", "modelProviderId": "worker-config",
                    "modelId": "worker-model", "family": "openai", "reasoningEffort": "high",
                }),
            },
            true,
        )
        .unwrap();
    assert_eq!(spawned.status, "waiting_user");
    let aid = spawned.approval_id.clone().unwrap();

    // Approval and queueing must not start execution timing.
    let approved = sup
        .decide_plan_approval(&workspace, &aid, true, true)
        .unwrap();
    assert_eq!(approved.phase, "queued");
    let cancelled = engine.shutdown.child_token();
    cancelled.cancel();
    assert!(
        host.advance_background_work(&workspace, &cancelled)
            .unwrap()
            .is_empty()
    );
    assert!(sup.has_queued_worker(&workspace));
    let starts = host
        .advance_background_work(&workspace, &engine.shutdown)
        .unwrap();
    assert_eq!(starts, vec![spawned.session_id]);
    assert!(
        host.advance_background_work(&workspace, &engine.shutdown)
            .unwrap()
            .is_empty()
    );
    assert!(
        !engine
            .project_host
            .has_live_foreground_slot_in_memory(&workspace)
    );
    shutdown_engine(&engine).await;
}

mod effort_rpc;

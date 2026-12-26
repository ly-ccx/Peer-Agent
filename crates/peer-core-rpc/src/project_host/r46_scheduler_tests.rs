use super::*;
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
                let last_user = req_json["messages"]
                    .as_array()
                    .and_then(|msgs| {
                        msgs.iter()
                            .rev()
                            .find(|m| m["role"] == "user")
                            .and_then(|m| m["content"].as_str())
                    })
                    .unwrap_or("")
                    .to_owned();
                let idx = turn_counter.fetch_add(1, Ordering::SeqCst) + 1;
                seen_user_texts.lock().unwrap().push(last_user.clone());
                if idx == 1 {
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

fn start_engine(home: &Path, endpoint: String) -> Arc<CoreEngine> {
    let mut config = CoreServerConfig::new("0.2.0-rc.1-test", home.to_owned());
    config.model_loader = Some(route_loader(endpoint));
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

async fn rpc_call(engine: &Arc<CoreEngine>, method: &str, params: Value) -> Value {
    let (client, server) = tokio::io::duplex(65_536);
    let (r, w) = tokio::io::split(server);
    let conn = tokio::spawn(crate::serve_connection(engine.clone(), r, w));
    let mut client = BufReader::new(client);
    let init = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "core.initialize",
        "params": {
            "protocolVersion": crate::PROTOCOL_VERSION,
            "authToken": "test-token",
            "client": {"name": "test", "version": "1.0.0"}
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
    let req = json!({
        "jsonrpc": "2.0",
        "id": 2,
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
        if parsed.get("id") == Some(&json!(2)) {
            response = parsed;
            break;
        }
    }
    drop(client);
    let _ = conn.await;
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
    let (ws, _bot_id, logical) = setup_workspace(&home, &ws_dir, &engine);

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

    // 2. While Turn 1 is active, send 2 queued messages via BOTH `worker.delivery.send`
    //    AND `project.bot.submitInput`!
    let q1 = rpc_call(
        &engine,
        "worker.delivery.send",
        json!({
            "workspaceId": ws,
            "targetKind": "main_chat",
            "targetId": logical,
            "operationId": "r46-q1",
            "text": "queued first via tray",
        }),
    )
    .await;
    assert_eq!(q1["result"]["ok"], true, "{q1}");
    assert_eq!(q1["result"]["outcome"], "queued_for_next_turn", "{q1}");

    let q2 = rpc_call(
        &engine,
        "project.bot.submitInput",
        json!({
            "workspaceId": ws,
            "inputId": "r46-q2",
            "text": "queued second via submitInput",
            "surface": "desktop",
        }),
    )
    .await;
    assert_eq!(q2["result"]["ok"], true, "{q2}");
    assert_eq!(q2["result"]["status"], "queued_for_next_turn", "{q2}");

    // Verify projected snapshot shows 2 queued items + orthogonal activeWorkers == 1!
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
        2,
        "{list_during}"
    );
    assert_eq!(
        list_during["result"]["background"]["activeWorkers"], 1,
        "{list_during}"
    );
    assert_ne!(list_during["result"]["slotPhase"], "idle", "{list_during}");

    // 3. Release Turn 1 -> Turn 2 (`r46-q1`) and Turn 3 (`r46-q2`) MUST auto-drain
    //    in strict FIFO order without any manual click or timer!
    turn1_release.notify_one();
    timeout(Duration::from_secs(10), async {
        loop {
            if turns.load(Ordering::SeqCst) >= 3 {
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
    assert_eq!(recorded.len(), 3, "expected 3 executed turns: {recorded:?}");
    assert!(recorded[0].contains("turn one question"), "{recorded:?}");
    assert!(
        recorded[1].contains("queued first via tray"),
        "{recorded:?}"
    );
    assert!(
        recorded[2].contains("queued second via submitInput"),
        "{recorded:?}"
    );

    engine.shutdown_and_drain().await;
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
    let (ws, _bot_id, logical) = setup_workspace(&home, &ws_dir, &engine);

    // 1. Start Turn 1 and hold it open.
    let sub1 = rpc_call(
        &engine,
        "project.bot.submitInput",
        json!({
            "workspaceId": ws,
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
            "worker.delivery.send",
            json!({
                "workspaceId": ws,
                "targetKind": "main_chat",
                "targetId": logical,
                "operationId": id,
                "text": text,
            }),
        )
        .await;
        assert_eq!(q["result"]["outcome"], "queued_for_next_turn", "{q}");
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
    let resumed = rpc_call(
        &engine,
        "worker.queue.action",
        json!({
            "workspaceId": ws,
            "targetKind": "main_chat",
            "targetId": logical,
            "action": "resume_queue",
        }),
    )
    .await;
    assert_eq!(resumed["result"]["ok"], true, "{resumed}");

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

    engine.shutdown_and_drain().await;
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

    engine.shutdown_and_drain().await;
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
    let (ws, _bot_id, logical) = setup_workspace(&home, &ws_dir, &engine);

    // 1. Start Turn 1 and hold it inside the mock model server.
    let sub1 = rpc_call(
        &engine,
        "project.bot.submitInput",
        json!({
            "workspaceId": ws,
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
        "worker.delivery.send",
        json!({
            "workspaceId": ws,
            "targetKind": "main_chat",
            "targetId": logical,
            "operationId": "r46-p-user-q1",
            "text": "USER_QUEUE_PRIORITY_2_MSG",
        }),
    )
    .await;
    assert_eq!(q_user["result"]["ok"], true, "{q_user}");
    assert_eq!(
        q_user["result"]["outcome"], "queued_for_next_turn",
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
    engine.shutdown_and_drain().await;
}

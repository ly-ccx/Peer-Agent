use super::*;
use crate::state::{RuntimeBridge, worker_queue::QueueTargetKey};
use crate::ui::matter::matter_composer;
use peer_contract::worker_delivery::*;
use std::sync::{Arc, Mutex};

// One real composer, one visible row. No transcript, shell or worker launch.
static MOUNT: Mutex<Option<(Arc<RuntimeBridge>, bool)>> = Mutex::new(None);
static SERIAL: Mutex<()> = Mutex::new(());

#[component]
fn DraftProofDock() -> impl IntoElement {
    let (bridge, standalone) = MOUNT.lock().unwrap().take().unwrap();
    let tick = signal(bridge.worker_queues.version());
    provide_context(crate::state::worker_queue::WorkerQueueTick(tick));
    let watch = bridge.clone();
    let wake = watch.ui_wake();
    let _watcher = spawn(async move {
        loop {
            let next = wake.notified();
            let revision = watch.worker_queues.version();
            if tick.try_get().is_some_and(|v| v != revision) {
                let _ = tick.try_set(revision);
            }
            next.await;
        }
    });
    let settled = bridge.snapshot().matter_details.get("matter")
        .is_some_and(|d| d.runs.iter().any(|run| run.run_id == "run" && run.state == "settled"));
    provide_context(bridge);
    matter_composer::provide();
    if let Some(events) = OBSERVE.lock().unwrap().take() {
        matter_composer::observe_drafts(move |row| {
            let _ = events.send(row.clone());
        });
    }
    let theme = signal(FrostTheme::Paper);
    let run = MatterRunItem {
        run_id: "run".into(),
        session_id: "task-session".into(),
        worker_conversation_id: Some("worker".into()),
        executor_kind: "peer".into(),
        state: if settled { "settled" } else { "running" }.into(),
        host_status: Some(if settled { "completed" } else { "running" }.into()),
        ..Default::default()
    };
    let detail = MatterDetailSnapshot {
        workspace_id: "ws".into(),
        matter_id: "matter".into(),
        status: "in_progress".into(),
        revision: 1,
        runs: vec![run.clone()],
        ..Default::default()
    };
    let session = signal(serde_json::json!({
        "workspaceId": "ws", "sessionId": "task-session", "followUpEpoch": 0
    }));
    if standalone {
        matter_composer::standalone_worker_composer(
            theme,
            Locale::ZhCn,
            "ws".into(),
            "direct".into(),
            0,
            "peer",
            session,
        )
    } else {
        let live = live_status::observe(&detail, &run, session, None);
        matter_composer::composer(theme, &detail, Some((&run, session, live)), None)
    }
}

fn mount(bridge: &Arc<RuntimeBridge>, standalone: bool) -> nsh_testing::Headless {
    *MOUNT.lock().unwrap() = Some((bridge.clone(), standalone));
    let mut cfg = nsh_engine::EngineConfig::new(nsh_testing::windowed_root::<DraftProofDock>());
    cfg.environment.os = nsh_core::platform::Os::MacOs;
    cfg.viewport = nsh_core::geometry::Size::new(px(900.), px(700.));
    let mut app = nsh_testing::Headless::start(cfg).unwrap();
    app.first_render().unwrap();
    app
}

fn parts(standalone: bool) -> (QueueTargetKey, &'static str, &'static str) {
    if standalone {
        (QueueTargetKey::standalone_worker("ws", "direct"),
            "id:standalone-worker-draft", "id:standalone-worker-send")
    } else {
        (QueueTargetKey::matter_run("ws", "run"), "id:worker-draft", "id:worker-composer-send")
    }
}

fn pieces() -> Vec<QueuedAttachmentMeta> {
    // Equal names and sizes. No path, file, image loader or credential.
    let part = |id: &str, data: &str| QueuedAttachmentMeta {
        id: id.into(),
        name: "same.bin".into(),
        kind: "file".into(),
        size_bytes: Some(1),
        mime_type: Some("application/octet-stream".into()),
        data_url: Some(format!("data:application/octet-stream;base64,{data}")),
        ..Default::default()
    };
    let a = part("a", "QQ==");
    vec![a.clone(), part("b", "Qg=="), a]
}

use crate::rpc::PeerRpcClient;
use peer_core_rpc::{CoreEngine, CoreServerConfig, LocalCoreClientConfig, LocalCoreError};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, duplex};

fn rejected<T>(reply: Result<T, LocalCoreError>) -> bool {
    matches!(reply, Err(LocalCoreError::Protocol { message }) if message == "UPGRADE_REQUIRED")
}

fn worker_source(
    bridge: &RuntimeBridge,
    standalone: bool,
    owner: Option<(&str, &str)>,
) -> crate::state::matter_input::Target {
    let target = crate::state::matter_input::Target {
        workspace: "ws".into(),
        session: if standalone { "direct" } else { "task-session" }.into(),
        epoch: 0,
        task: (!standalone).then(|| ("matter".into(), "run".into())),
    };
    bridge.update_snapshot(|s| {
        s.connected = true;
        s.generation = 1;
        let mut bot = crate::rpc::BotListItem {
            workspace_id: "ws".into(),
            ..Default::default()
        };
        // A row from an earlier bot registration is deliberately evicted.
        // Load this run with the same identity whose refusal is under test.
        if let Some((registration, logical)) = owner {
            bot.bot_id = registration.to_owned();
            bot.profile.registration_id = Some(registration.to_owned());
            bot.logical_conversation_id = logical.to_owned();
        } else {
            bot.profile.registration_id = Some("registration".into());
        }
        if standalone {
            bot.active_workers
                .push(peer_contract::common::ActiveWorkerRow {
                    session_id: target.session.clone(),
                    is_standalone: true,
                    follow_up_epoch: target.epoch,
                    ..Default::default()
                });
        } else {
            s.matter_details.insert(
                "matter".into(),
                MatterDetailSnapshot {
                    workspace_id: "ws".into(),
                    matter_id: "matter".into(),
                    status: "in_progress".into(),
                    revision: 1,
                    runs: vec![MatterRunItem {
                        run_id: "run".into(),
                        session_id: target.session.clone(),
                        follow_up_epoch: target.epoch,
                        state: "running".into(),
                        ..Default::default()
                    }],
                    ..Default::default()
                },
            );
        }
        s.bots.push(bot);
        s.access_policies.insert(
            "ws".into(),
            crate::rpc::WorkspaceAccessLevel::AskBeforeLocal,
        );
        s.access_revisions.insert("ws".into(), 1);
    });
    assert!(crate::state::send_check::Origin::capture(&bridge.snapshot(), "ws").is_some());
    assert!(target.session_matches(&serde_json::json!({
        "workspaceId":"ws","sessionId":"task-session","followUpEpoch":0
    })));
    target
}

fn exercise(standalone: bool) {
    let _guard = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let home = tempfile::tempdir().unwrap().keep();
    eprintln!("retained isolated root {}", home.display());
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2).enable_all().build().unwrap();
    let bridge = RuntimeBridge::new_isolated();
    let (key, editor, send) = parts(standalone);
    let source = worker_source(&bridge, standalone, None);
    // Only the desktop read model is seeded. No corresponding Core record.
    let files = pieces();
    let row = QueuedMessageItem {
        queue_id: "old".into(), target_kind: key.target_kind, target_id: key.target_id.clone(),
        seq: 1, version: 3, status: "queued".into(), full_text: " 原队列 ".into(),
        preview_text: "原队列".into(), attachment_count: 3, attachments: files.clone(),
        ..Default::default()
    };
    bridge.worker_queues.apply_delta(QueueDeltaNotification {
        workspace_id: key.workspace_id.clone(), target_id: key.target_id.clone(),
        target_kind: key.target_kind, state_revision: Some(9), items: vec![row.clone()],
        slot_phase: Some(ExecutionSlotPhaseWire::Idle), has_visible_text: Some(false),
        drain_policy: Some(QueueDrainPolicyWire::Auto), background: Some(Default::default()),
        ..Default::default()
    });
    let before = bridge.worker_queues.get(&key);
    assert_eq!(before.items, vec![row.clone()]);
    assert!(before.has_authoritative_projection());
    let (engine, server, observer, rpc) = rt.block_on(async {
        let engine = CoreEngine::new(
            CoreServerConfig::new("0.2.0-rc.1-test", home.clone()), Default::default(), None,
        ).unwrap();
        // Real Core owns the only response stream. Record outgoing methods, never
        // forward a business write even if the client-side rejection regresses.
        let (client_out, inspect) = duplex(256 * 1024);
        let (mut pass, core_in) = duplex(256 * 1024);
        let (core_out, client_in) = duplex(256 * 1024);
        let server = tokio::spawn(peer_core_rpc::serve_connection(engine.clone(), core_in, core_out));
        let observer = tokio::spawn(async move {
            let mut input = BufReader::new(inspect);
            let mut seen = Vec::new();
            loop {
                let mut buf = Vec::new();
                if input.read_until(b'\n', &mut buf).await.unwrap() == 0 {
                    break;
                }
                let frame: serde_json::Value = serde_json::from_slice(&buf).unwrap();
                let method = frame["method"].as_str().unwrap();
                eprintln!("outbound {method}");
                assert!(matches!(method, "core.initialize" | "core.ping" |
                    "worker.queue.list" | "core.shutdown"), "unexpected frame blocked");
                seen.push(method.to_owned());
                pass.write_all(&buf).await.unwrap();
                if method == "core.shutdown" {
                    break;
                }
            }
            seen
        });
        let config = LocalCoreClientConfig::new(home).with_heartbeat_interval(None);
        let rpc = PeerRpcClient::connect_io(client_in, client_out, config).await.unwrap();
        bridge.attach_reader(&rpc);
        (engine, server, observer, rpc)
    });
    assert!(bridge.has_rpc_client() && bridge.current_reader(&rpc));
    bridge.update_snapshot(|s| s.edits.source = crate::state_wave4::edits::Source::of(&rpc, s));
    assert!(source.ready(&bridge.snapshot(), &bridge));
    let _events = rpc.subscribe_events();
    let req = WorkerSendRequest {
        workspace_id: key.workspace_id.clone(), target_kind: key.target_kind,
        target_id: key.target_id.clone(), matter_id: (!standalone).then(|| "matter".into()),
        operation_id: "new".into(), expected_epoch: Some(0),
        intent: Some(WorkerDeliveryIntent::Followup), text: " 原文 ".into(),
        attachments: files.clone(), ..Default::default()
    };
    let action = QueueActionRequest {
        workspace_id: key.workspace_id.clone(), target_kind: key.target_kind,
        target_id: key.target_id.clone(), queue_id: Some(row.queue_id.clone()),
        expected_version: Some(row.version), action: WorkerQueueActionKind::WithdrawToEdit,
        operation_id: Some("withdraw".into()), ..Default::default()
    };
    let list = QueueListRequest {
        workspace_id: key.workspace_id.clone(), target_kind: key.target_kind,
        target_id: key.target_id.clone(),
    };
    let (body, only, withdraw, read) = rt.block_on(async {
        rpc.ping(false).await.unwrap();
        let body = rejected(rpc.worker_delivery_send(&req).await);
        let mut pure = req.clone();
        pure.operation_id = "pure".into();
        pure.text.clear();
        let only = rejected(rpc.worker_delivery_send(&pure).await);
        let withdraw = rejected(rpc.worker_queue_action(&action).await);
        let read = rpc.worker_queue_list(&list).await;
        (body, only, withdraw, read)
    });
    assert_eq!(req.attachments, files);
    assert_eq!(bridge.worker_queues.get(&key), before);
    let ui = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let mut app = mount(&bridge, standalone);
        app.wait_for("id:queued-messages-tray").unwrap();
        // A scoped client must not read this queue again without a bound
        // registration. A legacy mount does read it and must mark the gap.
        let zh = standalone || bridge.snapshot().locale.starts_with("zh");
        let scoped = cfg!(any(feature = "local-acceptance", feature = "local-daily"));
        let mut expected = before.clone();
        if scoped {
            app.wait_for(if zh {
                "当前版本仅支持查看"
            } else {
                "View only in this version"
            })
            .unwrap();
        } else {
            app.wait_for(if zh {
                "正在等待完整队列"
            } else {
                "Waiting for the full queue"
            })
            .unwrap();
            expected.needs_refresh = true;
            expected.refresh_floor = before.state_revision;
        }
        let before = bridge.worker_queues.get(&key);
        assert_eq!(before, expected);
        assert_eq!(before.queued_count(), scoped.then_some(1));
        assert!(app.shows("原队列"));
        assert!(!app.screen().matches("id:queued-row-0-edit").unwrap());
        let text = "独立的草稿";
        app.type_text(editor, text).unwrap();
        app.wait_for(send).unwrap();
        let label = crate::state::send_check::unsupported(zh);
        assert!(!app.shows(label));
        assert_eq!(app.screen().input_text(editor).unwrap(), Some(text));
        app.press(send).unwrap();
        app.wait_for(label).unwrap();
        assert_eq!(app.screen().input_text(editor).unwrap(), Some(text));
        assert!(app.shows("原队列"));
        assert!(!app.screen().matches("id:queued-row-0-edit").unwrap());
        assert_eq!(bridge.worker_queues.get(&key), before);
    }));
    let methods = rt.block_on(async {
        tokio::time::timeout(Duration::from_secs(20), async {
            let ping = rpc.ping(false).await;
            let closed = rpc.inner().shutdown(false).await;
            let wire = observer.await;
            let ended = server.await;
            engine.shutdown_and_drain().await;
            let methods = wire.unwrap();
            ended.unwrap().unwrap();
            closed.unwrap();
            ping.unwrap();
            methods
        }).await.expect("connection or drain deadline")
    });
    assert!(body && only && withdraw, "expected local Protocol/UPGRADE_REQUIRED");
    assert_eq!(methods.iter().filter(|m| *m == "core.initialize").count(), 1);
    assert_eq!(methods.iter().filter(|m| *m == "core.ping").count(), 2);
    let reads = methods.iter().filter(|m| *m == "worker.queue.list").count();
    if cfg!(any(feature = "local-acceptance", feature = "local-daily")) {
        assert_eq!(reads, 1, "only the explicit read may reach Core");
    } else {
        assert!(reads >= 2, "legacy mount must also fetch the queue");
    }
    assert_eq!(methods.last().map(String::as_str), Some("core.shutdown"));
    if let Err(cause) = ui {
        std::panic::resume_unwind(cause);
    }
    assert!(matches!(read, Err(LocalCoreError::Rpc(ref e)) if e.message == "QUEUE_UNAVAILABLE"),
        "no active registration in the new Core root: {read:?}");
}

#[test]
#[ignore = "owner-only isolated disconnected-from-network Core"]
fn b744_reject_task() {
    exercise(false);
}

#[test]
#[ignore = "owner-only isolated disconnected-from-network Core"]
fn b744_reject_direct() {
    exercise(true);
}

// These fixtures start with material created in memory, never with a send
// request. They do not establish that B's ordinary send produces local rows.
fn local_case(standalone: bool, body: &str, files: Vec<QueuedAttachmentMeta>, current: &str) {
    let _lock = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let bridge = RuntimeBridge::new_isolated();
    bridge.update_snapshot(|s| {
        let mut bot = crate::rpc::BotListItem { workspace_id: "ws".into(), ..Default::default() };
        bot.profile.registration_id = Some("original".into());
        s.bots.push(bot);
        s.access_revisions.insert("ws".into(), 1);
        s.access_policies.insert("ws".into(), crate::rpc::WorkspaceAccessLevel::FullAccess);
    });
    let (target, editor, _) = parts(standalone);
    let owner = if standalone {
        serde_json::json!(["standalone", "ws", "direct", 0])
    } else {
        serde_json::json!(["ws", "matter", ["task-session", 0, "run"]])
    };
    bridge.seed_unsent_draft(&target, &owner.to_string(), body, files.clone());
    let before = bridge.worker_queues.get(&target);
    assert_eq!(before.items.len(), 1);
    assert_eq!(before.items[0].full_text, body);
    assert_eq!(before.items[0].attachments, files);
    assert_eq!(before.items[0].version, 0);
    assert!(!bridge.has_rpc_client());
    let mut app = mount(&bridge, standalone);
    app.wait_for("id:queued-row-0-edit").unwrap();
    assert!(app.shows("排队消息"));
    assert!(app.shows("智能体完成工作后发送"));
    if !current.is_empty() {
        app.type_text(editor, current).unwrap();
    }
    assert_eq!(app.screen().input_text(editor).unwrap(), Some(current));
    assert!(!app.screen().matches("id:queue-draft-blocked").unwrap());
    app.press("id:queued-row-0-edit").unwrap();
    if !current.is_empty() || !files.is_empty() {
        app.wait_for("id:queue-draft-blocked").unwrap();
        assert_eq!(bridge.worker_queues.get(&target), before);
        assert_eq!(app.screen().input_text(editor).unwrap(), Some(current));
    } else {
        assert!(bridge.worker_queues.get(&target).items.is_empty());
        assert_eq!(app.screen().input_text(editor).unwrap(), Some(body));
        // Delete another local unsent item. Keep the restored editor intact.
        bridge.seed_unsent_draft(&target, &owner.to_string(), "下一条", vec![]);
        app.wait_for("id:queued-row-0-delete").unwrap();
        app.press("id:queued-row-0-delete").unwrap();
        app.wait_for_gone("id:queued-messages-tray", Duration::from_secs(5))
            .unwrap();
        assert!(bridge.worker_queues.get(&target).items.is_empty());
        assert_eq!(app.screen().input_text(editor).unwrap(), Some(body));
    }
    assert!(!bridge.has_rpc_client());
}

#[test]
fn guard744_task_text() {
    local_case(false, "  原文  ", vec![], "");
}

#[test]
fn guard744_direct_text() {
    local_case(true, "  原文  ", vec![], "");
}

#[test]
fn guard744_task_conflict() {
    local_case(false, "原文", vec![], "另一份稿");
}

#[test]
fn guard744_direct_conflict() {
    local_case(true, "原文", vec![], "原文");
}

#[test]
fn guard744_task_files_only() {
    local_case(false, "", pieces(), "");
}

#[test]
fn guard744_direct_files_only() {
    local_case(true, "", pieces(), "");
}

#[test]
fn guard744_task_body_files() {
    local_case(false, " 原文 ", pieces(), "");
}

#[test]
fn guard744_direct_body_files() {
    local_case(true, " 原文 ", pieces(), "");
}

fn missing_worker_reader(standalone: bool) {
    let _lock = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let bridge = RuntimeBridge::new_isolated();
    let (target, editor, send) = parts(standalone);
    let source = worker_source(&bridge, standalone, None);
    assert!(!bridge.has_rpc_client());
    assert!(!source.ready(&bridge.snapshot(), &bridge));
    let before = bridge.worker_queues.get(&target);
    let mut app = mount(&bridge, standalone);
    let text = "  keep the whole edit  ";
    app.type_text(editor, text).unwrap();
    app.wait_for(send).unwrap();
    let zh = standalone || bridge.snapshot().locale.starts_with("zh");
    let label = crate::state::send_check::unsupported(zh);
    assert!(!app.shows(label));
    if standalone {
        app.press_key("Enter").unwrap();
    } else {
        app.press(send).unwrap();
    }
    app.wait_for(label).unwrap();
    assert_eq!(app.screen().input_text(editor).unwrap(), Some(text));
    assert!(!bridge.has_rpc_client());
    assert_eq!(bridge.worker_queues.get(&target), before);
}

#[test]
fn bind744_task_button_missing_owner_keeps_text() {
    missing_worker_reader(false);
}

#[test]
fn bind744_standalone_enter_missing_owner_keeps_text() {
    missing_worker_reader(true);
}

// Observe only the mounted editor. The same Core as initialization handles all
// reads. QueueCore blocks unexpected methods before forwarding a frame.
static OBSERVE: Mutex<Option<std::sync::mpsc::Sender<crate::state::matter_input::Draft>>> =
    Mutex::new(None);

fn refused_feedback(standalone: bool, enter: bool) {
    let _lock = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let mut core = crate::ui::queue_fixture::QueueCore::new("ws", "main");
    let (level, revision) = core.read_policy_before_mount("ws");
    assert_eq!(level, crate::rpc::WorkspaceAccessLevel::AskBeforeLocal);
    core.forward(None);
    let bridge = RuntimeBridge::new_isolated();
    let target = worker_source(&bridge, standalone, Some((&core.registration, &core.logical)));
    bridge.update_snapshot(|s| {
        s.access_policies.insert("ws".into(), level);
        s.access_revisions.insert("ws".into(), revision);
    });
    core.attach(&bridge);
    assert!(target.ready(&bridge.snapshot(), &bridge));
    let (key, editor, send) = parts(standalone);
    let (tx, rx) = std::sync::mpsc::channel();
    *OBSERVE.lock().unwrap() = Some(tx);
    let mut app = mount(&bridge, standalone);
    let text = "  补充检查边界条件  ";
    app.type_text(editor, text).unwrap();
    app.wait_for(send).unwrap();
    let hint = crate::state::send_check::unsupported(true);
    assert!(!app.shows(hint));
    if enter {
        app.press_key("Enter").unwrap();
    } else {
        app.press(send).unwrap();
    }
    let result = app.wait_for(hint);
    // A ping behind the attempt must still traverse the read-only relay.
    core.rt.block_on(core.rpc.ping(false)).unwrap();
    let rows: Vec<_> = rx.try_iter().collect();
    let attempts: Vec<_> = rows.iter().filter(|d| d.pending).collect();
    assert_eq!(attempts.len(), 1);
    let submitted = attempts[0];
    assert!(!submitted.op.is_empty());
    assert_eq!(submitted.originals.len(), 1);
    assert_eq!(submitted.text, text);
    eprintln!("reserved {} on {editor}, relay ping returned", submitted.op);
    result.unwrap();
    let settled = rows.last().unwrap();
    assert_eq!(settled.instance, submitted.instance);
    assert_eq!(settled.revision, submitted.revision);
    assert!(!settled.pending && settled.op.is_empty() && settled.originals.is_empty());
    assert_eq!(settled.status, hint);
    eprintln!(
        "{} settled pending={} {}",
        submitted.op, settled.pending, hint
    );
    assert_eq!(settled.text, text);
    assert_eq!(app.screen().input_text(editor).unwrap(), Some(text));
    assert!(app.screen().matches(send).unwrap());
    assert!(app.screen().enabled(send).unwrap());
    assert!(app.screen().press_target(send).unwrap().is_some());
    assert!(app.screen().enabled(editor).unwrap());
    assert!(!app.shows("正在提交…"));
    assert!(!app.screen().matches("id:queued-messages-tray").unwrap());
    assert!(!app.screen().matches("id:peer-feedback-toast").unwrap());
    assert!(bridge.worker_queues.get(&key).items.is_empty());
    for term in ["UPGRADE_REQUIRED", "worker.delivery", "Protocol", "RPC"] {
        assert!(!app.screen().texts().iter().any(|t| t.contains(term)));
    }

    app.type_text(editor, "再核一项").unwrap();
    let revised = format!("{text}再核一项");
    app.wait_for_gone(hint, Duration::from_secs(5)).unwrap();
    assert_eq!(
        app.screen().input_text(editor).unwrap(),
        Some(revised.as_str())
    );
    let edits: Vec<_> = rx.try_iter().collect();
    assert!(edits.iter().all(|d| !d.pending && d.op.is_empty()));
    let latest = edits.last().unwrap();
    assert_eq!(latest.instance, submitted.instance);
    assert_eq!(latest.text, revised);
    assert!(latest.status.is_empty());
}

#[test]
fn replacing_registration_drops_the_previous_task_before_a_followup() {
    let bridge = RuntimeBridge::new_isolated();
    let target = worker_source(&bridge, false, None);
    assert!(bridge.snapshot().matter_details.contains_key("matter"));
    bridge.update_snapshot(|s| {
        s.bots[0].profile.registration_id = Some("another-registration".into());
    });
    let current = bridge.snapshot();
    assert!(!current.matter_details.contains_key("matter"));
    assert!(!target.ready(&current, &bridge));
}

#[test]
fn refused_task_button() {
    refused_feedback(false, false);
}

#[test]
fn refused_task_enter() {
    refused_feedback(false, true);
}

#[test]
fn refused_standalone_button() {
    refused_feedback(true, false);
}

#[test]
fn refused_standalone_enter() {
    refused_feedback(true, true);
}

#[cfg(feature = "local-acceptance")]
#[test]
fn worker_image_only_uses_send_and_keeps_the_whole_unbound_edit() {
    let _lock = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    for standalone in [false, true] {
        let bridge = RuntimeBridge::new_isolated();
        let (target, editor, send) = parts(standalone);
        worker_source(&bridge, standalone, None);
        let before = bridge.worker_queues.get(&target);
        let (tx, rx) = std::sync::mpsc::channel();
        *OBSERVE.lock().unwrap() = Some(tx);
        let mut app = mount(&bridge, standalone);
        let mut ev = nsh_core::PasteEvent::new("");
        for red in [19, 107] {
            ev.files.push(nsh_core::PastedFile::new(
                "same.png",
                "image/png",
                nsh_core::image::rgba_png(1, 1, &[red, 57, 53, 255]),
            ));
        }
        app.paste(editor, &ev).unwrap();
        app.wait_for(send).unwrap();
        let zh = standalone || bridge.snapshot().locale.starts_with("zh");
        app.press(send).unwrap();
        app.wait_for(crate::state::send_check::unsupported(zh)).unwrap();
        let original = rx.try_iter().last().unwrap();
        assert!(original.text.is_empty() && original.op.is_empty() && !original.pending);
        assert_eq!(original.files.len(), 2);
        assert_ne!(original.files[0].id, original.files[1].id);
        for (file, input) in original.files.iter().zip(&ev.files) {
            assert_eq!(file.name, "same.png");
            assert!(file.local_path.is_none());
            let bytes = crate::ui::bot_settings::encode_base64(&input.data);
            assert_eq!(file.data_url, Some(format!("data:image/png;base64,{bytes}")));
        }
        let text = "  原文  ";
        app.paste(editor, &nsh_core::PasteEvent::new(text)).unwrap();
        app.wait_for(send).unwrap();
        app.press_key("Enter").unwrap();
        app.wait_for(crate::state::send_check::unsupported(zh)).unwrap();
        let after = rx.try_iter().last().unwrap();
        assert_eq!(after.text, text);
        assert_eq!(after.files, original.files);
        assert!(after.revision > original.revision);
        assert!(after.originals.is_empty() && after.op.is_empty());
        if !standalone {
            app.press("id:worker-mode-bot").unwrap();
            let now = rx.try_iter().last().unwrap();
            assert_eq!(now.mode, crate::state::matter_input::Mode::Worker);
            assert_eq!(now.files, original.files);
            assert_eq!(now.text, text);
        }
        let mut bad = ev.clone();
        bad.files[1].len += 1;
        bad.text = "partial".into();
        app.paste(editor, &bad).unwrap();
        let retained = rx.try_iter().last().unwrap();
        assert_eq!(retained.text, text);
        assert_eq!(retained.files, original.files);
        assert_eq!(retained.revision, after.revision);
        assert_eq!(app.screen().input_text(editor).unwrap(), Some(text));
        assert_eq!(bridge.worker_queues.get(&target), before);
        assert!(!bridge.has_rpc_client());
    }
}

#[cfg(all(feature = "local-daily", target_os = "macos", not(feature = "local-acceptance")))]
#[path = "draftguard/continuation.rs"]
mod continuation;

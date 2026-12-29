use super::*;

#[test]
fn first_read_positive_phase_matrix_and_selection_disconnect_guard() {
    use crate::state::reads::{Read, Window};
    use crate::ui::first_read::Phase;

    let mut w = Window::default();
    assert_eq!(Phase::from_window(&w, false), Phase::Waiting);
    w.head = Read::Failed;
    assert_eq!(Phase::from_window(&w, false), Phase::Failed);
    assert_eq!(Phase::from_window(&w, true), Phase::RefreshFailed);
    w.head = Read::Confirmed;
    w.confirmed = true;
    assert_eq!(Phase::from_window(&w, false), Phase::Empty);
    assert_eq!(Phase::from_window(&w, true), Phase::Content);
    w.head = Read::Failed;
    assert_eq!(Phase::from_window(&w, false), Phase::RefreshFailed);

    #[component]
    fn PhaseSelectionHarness() -> impl IntoElement {
        let disconnected = crate::state::RuntimeSnapshot {
            ready: true,
            connected: false,
            reconnecting: false,
            ..Default::default()
        };
        let reconnecting = crate::state::RuntimeSnapshot {
            ready: true,
            connected: false,
            reconnecting: true,
            ..Default::default()
        };
        let f_disc = crate::ui::runtime_fields::RuntimeFields::new(&disconnected);
        let f_reco = crate::ui::runtime_fields::RuntimeFields::new(&reconnecting);
        assert_eq!(Phase::Waiting.for_selection(Some(f_disc)), Phase::Failed);
        assert_eq!(Phase::Waiting.for_selection(Some(f_reco)), Phase::Waiting);
        assert_eq!(Phase::Waiting.for_selection(None), Phase::Waiting);
        view().child(text("phase-guard-ok"))
    }
    let root = nsh_testing::windowed_root::<PhaseSelectionHarness>();
    let mut app = nsh_testing::Headless::start(nsh_engine::EngineConfig::new(root)).unwrap();
    app.wait_for("phase-guard-ok").unwrap();
}

#[test]
fn first_read_gap_worker_stream_unconfirmed_disconnect_must_exit_waiting() {
    #[component]
    fn Harness() -> impl IntoElement {
        let theme = signal(FrostTheme::Paper);
        let strings = UiStrings::for_locale(crate::ui::i18n::Locale::ZhCn);
        let detail = crate::rpc::MatterDetailSnapshot {
            workspace_id: "ws-disc".into(),
            matter_id: "m-disc".into(),
            number: 72,
            title: "断连不卡死加载态".into(),
            ..Default::default()
        };
        let run = MatterRunItem {
            run_id: "r-disc".into(),
            session_id: "s-disc".into(),
            executor_kind: "codex".into(),
            state: "completed".into(),
            host_status: Some("completed".into()),
            ..Default::default()
        };
        let session = signal(Value::Null);
        let inspector = crate::ui::conversation::quiet_rail::Inspector::new(signal(false));
        let messages = signal(Vec::new());
        let identity = signal("Codex".to_owned());
        let snap = crate::state::RuntimeSnapshot {
            ready: true,
            connected: false,
            reconnecting: false,
            ..Default::default()
        };
        provide_context(crate::ui::runtime_fields::RuntimeFields::new(&snap));
        provide_context(TestTranscriptOverride(signal(Transcript::default())));
        provide_context(WorkerLabel(identity));
        provide_context(RunStatus("completed".to_owned()));
        provide_context(StageHasFailure(false));
        provide_context(RuntimeBridge::new_isolated());
        view().w_full().h_full().flex_col().child(live(
            theme, strings, &detail, &run, session, inspector, messages,
        ))
    }
    let root = nsh_testing::windowed_root::<Harness>();
    let mut cfg = nsh_engine::EngineConfig::new(root);
    cfg.viewport = nsh_core::geometry::size(px(1016.0), px(860.0));
    let mut app = nsh_testing::Headless::start(cfg).unwrap();
    app.set_viewport(nsh_core::geometry::size(px(1016.0), px(860.0)))
        .unwrap();
    app.wait_for("暂时无法读取会话").unwrap();
}

#[test]
fn first_read_reverse_control_worker_stream_reconnecting_stays_waiting() {
    #[component]
    fn Harness() -> impl IntoElement {
        let theme = signal(FrostTheme::Paper);
        let strings = UiStrings::for_locale(crate::ui::i18n::Locale::ZhCn);
        let detail = crate::rpc::MatterDetailSnapshot {
            workspace_id: "ws-reco".into(),
            matter_id: "m-reco".into(),
            number: 73,
            title: "重连中保持加载态".into(),
            ..Default::default()
        };
        let run = MatterRunItem {
            run_id: "r-reco".into(),
            session_id: "s-reco".into(),
            executor_kind: "codex".into(),
            state: "running".into(),
            host_status: Some("running".into()),
            ..Default::default()
        };
        let session = signal(Value::Null);
        let inspector = crate::ui::conversation::quiet_rail::Inspector::new(signal(false));
        let messages = signal(Vec::new());
        let identity = signal("Codex".to_owned());
        let snap = crate::state::RuntimeSnapshot {
            ready: true,
            connected: false,
            reconnecting: true,
            ..Default::default()
        };
        provide_context(crate::ui::runtime_fields::RuntimeFields::new(&snap));
        provide_context(TestTranscriptOverride(signal(Transcript::default())));
        provide_context(WorkerLabel(identity));
        provide_context(RunStatus("running".to_owned()));
        provide_context(StageHasFailure(false));
        provide_context(RuntimeBridge::new_isolated());
        view().w_full().h_full().flex_col().child(live(
            theme, strings, &detail, &run, session, inspector, messages,
        ))
    }
    let root = nsh_testing::windowed_root::<Harness>();
    let mut cfg = nsh_engine::EngineConfig::new(root);
    cfg.viewport = nsh_core::geometry::size(px(1016.0), px(860.0));
    let mut app = nsh_testing::Headless::start(cfg).unwrap();
    app.set_viewport(nsh_core::geometry::size(px(1016.0), px(860.0)))
        .unwrap();
    app.wait_for("正在加载会话…").unwrap();
    assert!(!app.shows("暂时无法读取会话"));
}

#[test]
fn r2_worker_loop_gate_and_event_coalescing_cover_disconnect_owner_missing_and_resync() {
    let valid_owner = (1, "1:bot-a".to_owned());
    let missing_owner = (1, String::new());
    assert_eq!(
        worker_loop_gate(true, false, false, &valid_owner),
        WorkerLoopGate::FailCleared
    );
    assert_eq!(
        worker_loop_gate(true, false, true, &valid_owner),
        WorkerLoopGate::WaitCleared
    );
    assert_eq!(
        worker_loop_gate(false, true, false, &missing_owner),
        WorkerLoopGate::WaitCleared
    );
    assert_eq!(
        worker_loop_gate(true, true, false, &missing_owner),
        WorkerLoopGate::FailCleared
    );
    assert_eq!(
        worker_loop_gate(true, true, false, &valid_owner),
        WorkerLoopGate::Proceed
    );

    assert!(should_use_tail_only(&Ok("cid-1".into()), &[], true));
    assert!(!should_use_tail_only(&Ok("cid-1".into()), &[], false));
    assert!(!should_use_tail_only(&Ok(String::new()), &[], true));
    assert!(!should_use_tail_only(
        &Ok("cid-1".into()),
        &["cid-1".into(), String::new()],
        true
    ));
    assert!(!should_use_tail_only(
        &Err(tokio::sync::broadcast::error::RecvError::Lagged(4)),
        &[],
        true
    ));
}

#[test]
fn r2_mounted_worker_stream_clears_stale_rows_on_disconnect_and_owner_loss() {
    let bridge = RuntimeBridge::new_isolated();
    let key = RunKey {
        ws: "ws-mounted".into(),
        session: "s-mounted".into(),
        epoch: 1,
        expected: Some("worker-conv-mounted".into()),
    };
    bridge.update_snapshot(|s| {
        s.ready = true;
        s.connected = true;
        s.generation = 1;
        s.bots.push(crate::rpc::BotListItem {
            workspace_id: "ws-mounted".into(),
            bot_id: "bot-mounted".into(),
            ..Default::default()
        });
    });
    let (_, owner) = bridge.worker_owner(&key);
    let mut cached = Transcript::default();
    cached.apply(
        serde_json::json!({
            "window": [{
                "id": "cached-row-1",
                "role": "assistant",
                "content": "旧代已载入行"
            }]
        }),
        Value::Null,
        false,
    );
    bridge.cache_worker(&key, &owner, &cached);

    static TEST_BRIDGE_R2_MOUNTED: std::sync::Mutex<Option<Arc<RuntimeBridge>>> =
        std::sync::Mutex::new(None);
    *TEST_BRIDGE_R2_MOUNTED.lock().unwrap() = Some(bridge.clone());

    #[component]
    fn MountedDisconnectHarness() -> impl IntoElement {
        let bridge = TEST_BRIDGE_R2_MOUNTED.lock().unwrap().clone().unwrap();
        let theme = signal(FrostTheme::Paper);
        let strings = UiStrings::for_locale(crate::ui::i18n::Locale::ZhCn);
        let detail = crate::rpc::MatterDetailSnapshot {
            workspace_id: "ws-mounted".into(),
            matter_id: "m-mounted".into(),
            number: 74,
            title: "断连清旧内容".into(),
            ..Default::default()
        };
        let run = MatterRunItem {
            run_id: "r-mounted".into(),
            session_id: "s-mounted".into(),
            follow_up_epoch: 1,
            worker_conversation_id: Some("worker-conv-mounted".into()),
            executor_kind: "codex".into(),
            state: "completed".into(),
            host_status: Some("completed".into()),
            ..Default::default()
        };
        let session = signal(Value::Null);
        let inspector = crate::ui::conversation::quiet_rail::Inspector::new(signal(false));
        let messages = signal(Vec::new());
        let identity = signal("Codex".to_owned());
        provide_context(WorkerLabel(identity));
        provide_context(RunStatus("completed".to_owned()));
        provide_context(StageHasFailure(false));
        provide_context(bridge);
        view().w_full().h_full().flex_col().child(live(
            theme, strings, &detail, &run, session, inspector, messages,
        ))
    }

    let root = nsh_testing::windowed_root::<MountedDisconnectHarness>();
    let mut cfg = nsh_engine::EngineConfig::new(root);
    cfg.viewport = nsh_core::geometry::size(px(1016.0), px(860.0));
    let mut app = nsh_testing::Headless::start(cfg).unwrap();
    app.set_viewport(nsh_core::geometry::size(px(1016.0), px(860.0)))
        .unwrap();
    app.wait_for("旧代已载入行").unwrap();
    app.wait_for("暂时无法刷新会话").unwrap();

    // Disconnecting must wake the mounted loop, clear stale rows, and exit to Failed.
    bridge.update_snapshot(|s| s.connected = false);
    app.wait_for_gone("旧代已载入行", std::time::Duration::from_millis(500))
        .unwrap();
    app.wait_for("暂时无法读取会话").unwrap();

    // Reverse control & owner loss: reconnecting with gen-2 cache restores content, then removing
    // the workspace while still connected must clear stale rows and exit to Failed.
    bridge.update_snapshot(|s| {
        s.connected = true;
        s.generation = 2;
    });
    let (_, owner_g2) = bridge.worker_owner(&key);
    let mut cached_g2 = Transcript::default();
    cached_g2.apply(
        serde_json::json!({
            "window": [{
                "id": "cached-row-2",
                "role": "assistant",
                "content": "新代重连内容"
            }]
        }),
        Value::Null,
        false,
    );
    bridge.cache_worker(&key, &owner_g2, &cached_g2);
    let _ = bridge.stream_updates.send(String::new());
    app.wait_for("新代重连内容").unwrap();
    // Removing `ws-mounted` while still connected must evict rendered gen-2 rows and show Failed.
    bridge.update_snapshot(|s| {
        s.bots.retain(|b| b.workspace_id != "ws-mounted");
    });
    assert!(bridge.worker_cached(&key).rows.is_empty());
    app.wait_for_gone("新代重连内容", std::time::Duration::from_millis(500))
        .unwrap();
    app.wait_for("暂时无法读取会话").unwrap();
    assert!(!app.shows("旧代已载入行"));
}

#[test]
fn r2_gap_f6_direct_cold_boot_gate_stays_wait_cleared() {
    let valid_owner = (1, "1:bot-a".to_owned());
    let missing_owner = (0, String::new());
    // Cold boot (!ready, !connected, !reconnecting) must stay WaitCleared to match Phase::for_selection.
    assert_eq!(
        worker_loop_gate(false, false, false, &missing_owner),
        WorkerLoopGate::WaitCleared,
        "F6: pre-ready cold boot with missing owner must stay WaitCleared"
    );
    assert_eq!(
        worker_loop_gate(false, false, false, &valid_owner),
        WorkerLoopGate::WaitCleared,
        "F6: pre-ready cold boot with owner must stay WaitCleared"
    );
    // Ready disconnect (not reconnecting) must transition to FailCleared.
    assert_eq!(
        worker_loop_gate(true, false, false, &missing_owner),
        WorkerLoopGate::FailCleared
    );
    assert_eq!(
        worker_loop_gate(true, false, true, &missing_owner),
        WorkerLoopGate::WaitCleared
    );
}

#[test]
fn r2_gap_f6_mounted_cold_boot_waits_clears_stale_zero_rpc_then_ready_fails_scoped() {
    // Default RuntimeBridge::new_isolated() represents cold boot: ready=false, connected=false, reconnecting=false.
    let bridge = RuntimeBridge::new_isolated();
    let mut commands = bridge.test_worker();

    static TEST_BRIDGE_R2_COLD: std::sync::Mutex<Option<Arc<RuntimeBridge>>> =
        std::sync::Mutex::new(None);
    *TEST_BRIDGE_R2_COLD.lock().unwrap() = Some(bridge.clone());

    #[component]
    fn ColdBootHarness() -> impl IntoElement {
        let bridge = TEST_BRIDGE_R2_COLD.lock().unwrap().clone().unwrap();
        let theme = signal(FrostTheme::Paper);
        let strings = UiStrings::for_locale(crate::ui::i18n::Locale::ZhCn);
        let detail = crate::rpc::MatterDetailSnapshot {
            workspace_id: "ws-cold".into(),
            matter_id: "m-cold".into(),
            number: 76,
            title: "冷启等待与就绪断连".into(),
            ..Default::default()
        };
        let run = MatterRunItem {
            run_id: "r-cold".into(),
            session_id: "s-cold".into(),
            follow_up_epoch: 1,
            worker_conversation_id: Some("worker-conv-cold".into()),
            executor_kind: "codex".into(),
            state: "completed".into(),
            host_status: Some("completed".into()),
            ..Default::default()
        };
        let session = signal(Value::Null);
        let inspector = crate::ui::conversation::quiet_rail::Inspector::new(signal(false));
        let messages = signal(Vec::new());
        let identity = signal("Codex".to_owned());
        provide_context(WorkerLabel(identity));
        provide_context(RunStatus("completed".to_owned()));
        provide_context(StageHasFailure(false));
        provide_context(bridge);
        view().w_full().h_full().flex_col().child(live(
            theme, strings, &detail, &run, session, inspector, messages,
        ))
    }

    let root = nsh_testing::windowed_root::<ColdBootHarness>();
    let mut cfg = nsh_engine::EngineConfig::new(root);
    cfg.viewport = nsh_core::geometry::size(px(1016.0), px(860.0));
    let mut app = nsh_testing::Headless::start(cfg).unwrap();
    app.set_viewport(nsh_core::geometry::size(px(1016.0), px(860.0)))
        .unwrap();

    // 1. Pre-ready cold boot stays in Waiting, never shows false error or raw RPC error.
    app.wait_for("正在加载会话…").unwrap();
    app.wait(std::time::Duration::from_millis(80)).unwrap();
    assert!(
        !app.shows("暂时无法读取会话"),
        "F6/D2: cold boot (!ready) must not flash false failure before ready"
    );
    assert!(!app.shows("尚未连接"));
    assert!(commands.try_recv().is_err());

    // 2. Once ready=true while still disconnected and not reconnecting, real failure becomes visible.
    bridge.update_snapshot(|s| s.ready = true);
    app.wait_for("暂时无法读取会话").unwrap();
    assert!(
        app.screen()
            .layout("id:worker-history-retry")
            .ok()
            .flatten()
            .is_some()
    );
    app.press("id:worker-history-retry").unwrap();
    app.wait(std::time::Duration::from_millis(60)).unwrap();
    assert!(app.shows("暂时无法读取会话"));
    assert!(!app.shows("尚未连接"));
    assert!(commands.try_recv().is_err());

    // 3. Dropping back to unready cold-boot state after having visible cached content must clear
    // stale rows and return to Waiting without flashing false failure or issuing RPCs.
    let key = RunKey {
        ws: "ws-cold".into(),
        session: "s-cold".into(),
        epoch: 1,
        expected: Some("worker-conv-cold".into()),
    };
    bridge.update_snapshot(|s| {
        s.ready = true;
        s.connected = true;
        s.generation = 1;
        s.bots.push(crate::rpc::BotListItem {
            workspace_id: "ws-cold".into(),
            bot_id: "bot-cold".into(),
            ..Default::default()
        });
    });
    let (_, owner_g1) = bridge.worker_owner(&key);
    let mut cached = Transcript::default();
    cached.apply(
        serde_json::json!({"window":[{"id":"cold-stale","role":"assistant","content":"冷启前旧行"}]}),
        Value::Null,
        false,
    );
    bridge.cache_worker(&key, &owner_g1, &cached);
    let _ = bridge.stream_updates.send(String::new());
    app.wait_for("冷启前旧行").unwrap();

    bridge.update_snapshot(|s| {
        s.ready = false;
        s.connected = false;
        s.reconnecting = false;
    });
    app.wait_for_gone("冷启前旧行", std::time::Duration::from_millis(500))
        .unwrap();
    app.wait_for("正在加载会话…").unwrap();
    assert!(!app.shows("暂时无法读取会话"));
    assert!(commands.try_recv().is_err());
}

#[test]
fn r2_gap_f6_f7_mounted_reconnect_hydrates_new_gen_before_connected_owner_loss() {
    let bridge = RuntimeBridge::new_isolated();
    let key = RunKey {
        ws: "ws-r2-owner".into(),
        session: "s-r2-owner".into(),
        epoch: 1,
        expected: Some("worker-conv-r2-owner".into()),
    };
    bridge.update_snapshot(|s| {
        s.ready = true;
        s.connected = true;
        s.generation = 1;
        s.bots.push(crate::rpc::BotListItem {
            workspace_id: "ws-r2-owner".into(),
            bot_id: "bot-r2-owner".into(),
            ..Default::default()
        });
    });
    let (_, owner_g1) = bridge.worker_owner(&key);
    let mut cached_g1 = Transcript::default();
    cached_g1.apply(
        serde_json::json!({"window":[{"id":"row-g1","role":"assistant","content":"旧代一行"}]}),
        Value::Null,
        false,
    );
    bridge.cache_worker(&key, &owner_g1, &cached_g1);

    static TEST_BRIDGE_R2_OWNER: std::sync::Mutex<Option<Arc<RuntimeBridge>>> =
        std::sync::Mutex::new(None);
    *TEST_BRIDGE_R2_OWNER.lock().unwrap() = Some(bridge.clone());

    #[component]
    fn MountedOwnerLossHarness() -> impl IntoElement {
        let bridge = TEST_BRIDGE_R2_OWNER.lock().unwrap().clone().unwrap();
        let theme = signal(FrostTheme::Paper);
        let strings = UiStrings::for_locale(crate::ui::i18n::Locale::ZhCn);
        let detail = crate::rpc::MatterDetailSnapshot {
            workspace_id: "ws-r2-owner".into(),
            matter_id: "m-r2-owner".into(),
            number: 77,
            title: "重连缓存与连接态失主真断言".into(),
            ..Default::default()
        };
        let run = MatterRunItem {
            run_id: "r-r2-owner".into(),
            session_id: "s-r2-owner".into(),
            follow_up_epoch: 1,
            worker_conversation_id: Some("worker-conv-r2-owner".into()),
            executor_kind: "codex".into(),
            state: "completed".into(),
            host_status: Some("completed".into()),
            ..Default::default()
        };
        let session = signal(Value::Null);
        let inspector = crate::ui::conversation::quiet_rail::Inspector::new(signal(false));
        let messages = signal(Vec::new());
        let identity = signal("Codex".to_owned());
        provide_context(WorkerLabel(identity));
        provide_context(RunStatus("completed".to_owned()));
        provide_context(StageHasFailure(false));
        provide_context(bridge);
        view().w_full().h_full().flex_col().child(live(
            theme, strings, &detail, &run, session, inspector, messages,
        ))
    }

    let root = nsh_testing::windowed_root::<MountedOwnerLossHarness>();
    let mut cfg = nsh_engine::EngineConfig::new(root);
    cfg.viewport = nsh_core::geometry::size(px(1016.0), px(860.0));
    let mut app = nsh_testing::Headless::start(cfg).unwrap();
    app.set_viewport(nsh_core::geometry::size(px(1016.0), px(860.0)))
        .unwrap();
    app.wait_for("旧代一行").unwrap();

    // 1. Disconnect clears gen-1 rows.
    bridge.update_snapshot(|s| s.connected = false);
    app.wait_for_gone("旧代一行", std::time::Duration::from_millis(500))
        .unwrap();
    app.wait_for("暂时无法读取会话").unwrap();

    // 2. Reconnect under gen-2 and cache gen-2 content; must render visibly BEFORE owner loss!
    bridge.update_snapshot(|s| {
        s.connected = true;
        s.generation = 2;
    });
    let (_, owner_g2) = bridge.worker_owner(&key);
    let mut cached_g2 = Transcript::default();
    cached_g2.apply(
        serde_json::json!({"window":[{"id":"row-g2","role":"assistant","content":"新代重连真渲染"}]}),
        Value::Null,
        false,
    );
    bridge.cache_worker(&key, &owner_g2, &cached_g2);
    let _ = bridge.stream_updates.send(String::new());
    app.wait_for("新代重连真渲染").unwrap();

    // 3. Remove workspace owner while keeping connected=true; gen-2 row must disappear and show Failed.
    bridge.update_snapshot(|s| s.bots.retain(|b| b.workspace_id != "ws-r2-owner"));
    app.wait_for_gone("新代重连真渲染", std::time::Duration::from_millis(500))
        .unwrap();
    app.wait_for("暂时无法读取会话").unwrap();
    assert!(bridge.worker_cached(&key).rows.is_empty());
}

#[test]
fn r2_direct_f5_f6_drain_lagged_closed_tail_disconnect_and_same_name_epoch() {
    // 1. Direct broadcast overflow -> TryRecvError::Lagged after Ok("cid-1") forces full resync.
    let (tx, mut rx) = tokio::sync::broadcast::channel::<String>(2);
    let _ = tx.send("cid-1".into());
    let first = rx
        .try_recv()
        .map_err(|_| tokio::sync::broadcast::error::RecvError::Closed);
    let _ = tx.send(String::new());
    let _ = tx.send("cid-1".into());
    let _ = tx.send("cid-1".into());
    assert_eq!(
        drain_coalesced_updates(&first, &mut rx, true),
        DrainOutcome::Continue { only_tail: false },
        "F5: TryRecvError::Lagged during drain must force only_tail = false"
    );

    // 2. Direct non-lagged burst containing `""` forces full resync; pure `cid-1` keeps tail-only.
    let (tx2, mut rx2) = tokio::sync::broadcast::channel::<String>(4);
    let _ = tx2.send("cid-1".into());
    let first2 = rx2
        .try_recv()
        .map_err(|_| tokio::sync::broadcast::error::RecvError::Closed);
    let _ = tx2.send("cid-1".into());
    assert_eq!(
        drain_coalesced_updates(&first2, &mut rx2, true),
        DrainOutcome::Continue { only_tail: true }
    );
    let _ = tx2.send(String::new());
    assert_eq!(
        drain_coalesced_updates(&first2, &mut rx2, true),
        DrainOutcome::Continue { only_tail: false }
    );

    // 3. Direct broadcast channel closure -> DrainOutcome::Closed.
    drop(tx2);
    assert_eq!(
        drain_coalesced_updates(&first2, &mut rx2, true),
        DrainOutcome::Closed,
        "F5: TryRecvError::Closed during drain must return DrainOutcome::Closed"
    );

    // 4. Direct commit gate: tail/window frame arriving across disconnect or owner epoch change is rejected.
    let owner_a = (1, "1:0:0:bot-a".to_owned());
    let owner_b = (1, "1:2:0:bot-a".to_owned());
    let owner_aba = (1, "1:2:1:bot-a".to_owned());
    let owner_empty = (1, String::new());
    assert!(can_commit_worker_response(true, &owner_a, &owner_a));
    assert!(!can_commit_worker_response(false, &owner_a, &owner_a));
    assert!(!can_commit_worker_response(true, &owner_a, &owner_b));
    assert!(!can_commit_worker_response(true, &owner_b, &owner_aba));
    assert!(!can_commit_worker_response(true, &owner_a, &owner_empty));
}

#[test]
fn r2_mounted_f5_f6_unmount_remount_same_name_regen_and_disconnect_tail_drop() {
    let bridge = RuntimeBridge::new_isolated();
    let key = RunKey {
        ws: "ws-r2-remount".into(),
        session: "s-r2-remount".into(),
        epoch: 1,
        expected: Some("worker-conv-r2-remount".into()),
    };
    bridge.update_snapshot(|s| {
        s.ready = true;
        s.connected = true;
        s.generation = 1;
        s.bots.push(crate::rpc::BotListItem {
            workspace_id: "ws-r2-remount".into(),
            bot_id: "bot-same-name".into(),
            ..Default::default()
        });
    });
    let (_, owner_first) = bridge.worker_owner(&key);
    let mut cached_first = Transcript::default();
    cached_first.apply(
        serde_json::json!({"window":[{"id":"row-first","role":"assistant","content":"首挂旧行"}]}),
        Value::Null,
        false,
    );
    bridge.cache_worker(&key, &owner_first, &cached_first);

    static TEST_BRIDGE_R2_REMOUNT: std::sync::Mutex<Option<Arc<RuntimeBridge>>> =
        std::sync::Mutex::new(None);
    *TEST_BRIDGE_R2_REMOUNT.lock().unwrap() = Some(bridge.clone());

    #[component]
    fn RemountHarness() -> impl IntoElement {
        let bridge = TEST_BRIDGE_R2_REMOUNT.lock().unwrap().clone().unwrap();
        let mounted = signal(true);
        let theme = signal(FrostTheme::Paper);
        let strings = UiStrings::for_locale(crate::ui::i18n::Locale::ZhCn);
        let detail = crate::rpc::MatterDetailSnapshot {
            workspace_id: "ws-r2-remount".into(),
            matter_id: "m-r2-remount".into(),
            number: 78,
            title: "失活重挂与同名换代".into(),
            ..Default::default()
        };
        let run = MatterRunItem {
            run_id: "r-r2-remount".into(),
            session_id: "s-r2-remount".into(),
            follow_up_epoch: 1,
            worker_conversation_id: Some("worker-conv-r2-remount".into()),
            executor_kind: "codex".into(),
            state: "completed".into(),
            host_status: Some("completed".into()),
            ..Default::default()
        };
        let session = signal(Value::Null);
        let inspector = crate::ui::conversation::quiet_rail::Inspector::new(signal(false));
        let messages = signal(Vec::new());
        let identity = signal("Codex".to_owned());
        provide_context(WorkerLabel(identity));
        provide_context(RunStatus("completed".to_owned()));
        provide_context(StageHasFailure(false));
        provide_context(bridge);
        view()
            .w_full()
            .h_full()
            .flex_col()
            .child(
                view()
                    .test_id("toggle-worker-mount")
                    .on_press(move || mounted.update(|v| *v = !*v))
                    .child(text("toggle-worker-mount")),
            )
            .child(view().w_full().flex_1().min_h_0().flex_col().child(when(
                move || mounted.get(),
                move || live(theme, strings, &detail, &run, session, inspector, messages),
            )))
    }

    let root = nsh_testing::windowed_root::<RemountHarness>();
    let mut cfg = nsh_engine::EngineConfig::new(root);
    cfg.viewport = nsh_core::geometry::size(px(1016.0), px(860.0));
    let mut app = nsh_testing::Headless::start(cfg).unwrap();
    app.set_viewport(nsh_core::geometry::size(px(1016.0), px(860.0)))
        .unwrap();
    app.wait_for("首挂旧行").unwrap();

    // 1. Unmount triggers cleanup stop channel and removes rendered transcript.
    app.press("id:toggle-worker-mount").unwrap();
    app.wait_for_gone("首挂旧行", std::time::Duration::from_millis(500))
        .unwrap();

    // 2. While unmounted, remove & re-add same-name workspace at same generation=1.
    bridge.update_snapshot(|s| s.bots.retain(|b| b.workspace_id != "ws-r2-remount"));
    bridge.update_snapshot(|s| {
        s.bots.push(crate::rpc::BotListItem {
            workspace_id: "ws-r2-remount".into(),
            bot_id: "bot-same-name".into(),
            ..Default::default()
        });
    });
    let (_, owner_second) = bridge.worker_owner(&key);
    assert_ne!(owner_first, owner_second);

    // 3. Remount: stale pre-removal cache MUST NOT revive; new same-name epoch content renders.
    app.press("id:toggle-worker-mount").unwrap();
    app.wait(std::time::Duration::from_millis(60)).unwrap();
    assert!(!app.shows("首挂旧行"));
    let mut cached_second = Transcript::default();
    cached_second.apply(
        serde_json::json!({"window":[{"id":"row-second","role":"assistant","content":"同名换代新行"}]}),
        Value::Null,
        false,
    );
    bridge.cache_worker(&key, &owner_second, &cached_second);
    let _ = bridge.stream_updates.send(String::new());
    app.wait_for("同名换代新行").unwrap();

    // 4. Disconnect while a late tail event arrives: must clear rows and stay Failed.
    bridge.update_snapshot(|s| s.connected = false);
    let _ = bridge
        .stream_updates
        .send("worker-conv-r2-remount".to_owned());
    app.wait_for_gone("同名换代新行", std::time::Duration::from_millis(500))
        .unwrap();
    app.wait_for("暂时无法读取会话").unwrap();
}

use super::*;

#[test]
fn first_read_gap_matter_run_loading_must_surface_load_error_and_retry() {
    let bridge = RuntimeBridge::new_isolated();
    let mut commands = bridge.test_worker();
    let ws = "ws-matter-run-err".to_owned();
    let missing_mid = "matter-missing-999".to_owned();
    let mut snap = RuntimeSnapshot {
        ready: true,
        connected: true,
        generation: 1,
        locale: "zh-CN".into(),
        ..RuntimeSnapshot::default()
    };
    snap.bots.push(BotListItem {
        workspace_id: ws.clone(),
        bot_id: "bot-global".into(),
        name: Some("Peer".into()),
        profile: crate::rpc::BotProfileSummary {
            kind: crate::rpc::BotKind::Global,
            ..Default::default()
        },
        ..Default::default()
    });
    snap.conversations.insert(
        ws.clone(),
        crate::state::ConversationThreadState {
            logical_conversation_id: "conv-matter-run-err".into(),
            read: crate::state::reads::Window::ready(),
            ..Default::default()
        },
    );
    snap.matter_detail_errors.insert(
        crate::state::reads::matter_detail_key(&ws, &missing_mid),
        "无法读取该任务书，请点击重试或返回列表。".into(),
    );
    bridge.update_snapshot(|s| *s = snap.clone());
    bridge.send_ui_command(AppCommand::SetRightPanelRoute(
        RightPanelRoute::TaskWorkspace {
            matter_id: missing_mid.clone(),
            run_id: "run-missing-1".into(),
        },
    ));

    static TEST_BRIDGE_FIRST_READ_MATTER_RUN: std::sync::Mutex<Option<Arc<RuntimeBridge>>> =
        std::sync::Mutex::new(None);
    *TEST_BRIDGE_FIRST_READ_MATTER_RUN.lock().unwrap() = Some(bridge.clone());

    #[component]
    fn MatterRunErrorHarness() -> impl IntoElement {
        let bridge = TEST_BRIDGE_FIRST_READ_MATTER_RUN
            .lock()
            .unwrap()
            .clone()
            .unwrap();
        let snap = bridge.snapshot();
        let theme = signal(FrostTheme::Paper);
        provide_context(bridge.clone());
        let props = ShellProps {
            initial_snapshot: Some(snap),
            initial_work_panel_open: true,
            shared_theme: Some(theme),
            subscribe_bridge: true,
            ..Default::default()
        };
        peer_shell_with_bridge(props, bridge)
    }

    let mut cfg =
        nsh_engine::EngineConfig::new(nsh_testing::windowed_root::<MatterRunErrorHarness>());
    cfg.environment.os = nsh_core::platform::Os::MacOs;
    cfg.viewport = nsh_core::geometry::Size::new(px(1280.0), px(820.0));
    let mut app = nsh_testing::Headless::start(cfg).unwrap();
    app.first_render().unwrap();
    app.wait_for("无法读取该任务书，请点击重试或返回列表。")
        .unwrap();
    assert!(
        app.screen()
            .layout("id:task-workspace-loading-back")
            .ok()
            .flatten()
            .is_some(),
        "existing back-to-matter button must remain mounted"
    );
    while commands.try_recv().is_ok() {}
    app.wait_for_gone("id:boot-overlay", std::time::Duration::from_secs(4))
        .expect("startup overlay released the controls");
    app.press("id:matter-detail-retry").unwrap();
    let mut reload_count = 0usize;
    while let Ok(cmd) = commands.try_recv() {
        match cmd {
            AppCommand::LoadMatterDetail {
                workspace_id,
                matter_id,
            } if workspace_id == ws && matter_id == missing_mid => {
                reload_count += 1;
            }
            AppCommand::SendBotMessage { .. }
            | AppCommand::RetryInput(..)
            | AppCommand::RetryBotTurn { .. }
            | AppCommand::AnswerDecisionGate { .. } => {
                panic!(
                    "MatterRun read retry must never resend user input or mutate state: {cmd:?}"
                );
            }
            _ => {}
        }
    }
    assert_eq!(
        reload_count, 1,
        "clicking MatterRun retry must issue exactly one scoped LoadMatterDetail"
    );
    assert!(bridge.snapshot().command_error.is_none());
}

#[test]
fn first_read_reverse_control_matter_run_without_error_shows_loading_and_back_button() {
    let bridge = RuntimeBridge::new_isolated();
    let ws = "ws-matter-run-ok".to_owned();
    let pending_mid = "matter-pending-100".to_owned();
    let mut snap = RuntimeSnapshot {
        ready: true,
        connected: true,
        generation: 1,
        locale: "zh-CN".into(),
        ..RuntimeSnapshot::default()
    };
    snap.bots.push(BotListItem {
        workspace_id: ws.clone(),
        bot_id: "bot-global".into(),
        name: Some("Peer".into()),
        profile: crate::rpc::BotProfileSummary {
            kind: crate::rpc::BotKind::Global,
            ..Default::default()
        },
        ..Default::default()
    });
    bridge.update_snapshot(|s| *s = snap.clone());
    bridge.send_ui_command(AppCommand::SetRightPanelRoute(
        RightPanelRoute::TaskWorkspace {
            matter_id: pending_mid,
            run_id: "run-pending-1".into(),
        },
    ));

    static TEST_BRIDGE_FIRST_READ_MATTER_RUN_OK: std::sync::Mutex<Option<Arc<RuntimeBridge>>> =
        std::sync::Mutex::new(None);
    *TEST_BRIDGE_FIRST_READ_MATTER_RUN_OK.lock().unwrap() = Some(bridge.clone());

    #[component]
    fn MatterRunLoadingHarness() -> impl IntoElement {
        let bridge = TEST_BRIDGE_FIRST_READ_MATTER_RUN_OK
            .lock()
            .unwrap()
            .clone()
            .unwrap();
        let snap = bridge.snapshot();
        let theme = signal(FrostTheme::Paper);
        provide_context(bridge.clone());
        let props = ShellProps {
            initial_snapshot: Some(snap),
            initial_work_panel_open: true,
            shared_theme: Some(theme),
            subscribe_bridge: true,
            ..Default::default()
        };
        peer_shell_with_bridge(props, bridge)
    }

    let mut cfg =
        nsh_engine::EngineConfig::new(nsh_testing::windowed_root::<MatterRunLoadingHarness>());
    cfg.environment.os = nsh_core::platform::Os::MacOs;
    cfg.viewport = nsh_core::geometry::Size::new(px(1280.0), px(820.0));
    let mut app = nsh_testing::Headless::start(cfg).unwrap();
    app.first_render().unwrap();
    app.wait_for("正在载入线程记录…").unwrap();
    assert!(
        app.screen()
            .layout("id:task-workspace-loading-back")
            .ok()
            .flatten()
            .is_some()
    );
    assert!(!app.shows("无法读取该任务书，请点击重试或返回列表。"));
}

#[test]
fn first_read_positive_matter_detail_error_preserves_editor_draft_selection_and_focus() {
    let bridge = RuntimeBridge::new_isolated();
    let ws = "ws-draft-focus".to_owned();
    let mid = "matter-draft-404".to_owned();
    let mut snap = RuntimeSnapshot {
        ready: true,
        connected: true,
        generation: 1,
        locale: "zh-CN".into(),
        ..RuntimeSnapshot::default()
    };
    snap.bots.push(BotListItem {
        workspace_id: ws.clone(),
        bot_id: "bot-draft".into(),
        name: Some("大皮".into()),
        logical_conversation_id: "conv-draft-focus".into(),
        ..Default::default()
    });
    snap.conversations.insert(
        ws.clone(),
        crate::state::ConversationThreadState {
            logical_conversation_id: "conv-draft-focus".into(),
            read: crate::state::reads::Window::ready(),
            messages: vec![crate::rpc::ConversationMessage {
                id: "m-draft-1".into(),
                role: crate::rpc::ConversationRole::User,
                content: "保持草稿与焦点".into(),
                ..Default::default()
            }]
            .into(),
            ..Default::default()
        },
    );
    bridge.update_snapshot(|s| *s = snap.clone());

    static TEST_BRIDGE_FIRST_READ_DRAFT: std::sync::Mutex<Option<Arc<RuntimeBridge>>> =
        std::sync::Mutex::new(None);
    *TEST_BRIDGE_FIRST_READ_DRAFT.lock().unwrap() = Some(bridge.clone());

    #[component]
    fn DraftFocusHarness() -> impl IntoElement {
        let bridge = TEST_BRIDGE_FIRST_READ_DRAFT
            .lock()
            .unwrap()
            .clone()
            .unwrap();
        let snap = bridge.snapshot();
        let theme = signal(FrostTheme::Paper);
        provide_context(bridge.clone());
        let props = ShellProps {
            initial_snapshot: Some(snap),
            initial_work_panel_open: true,
            initial_right_route: RightPanelRoute::MatterDetail("matter-draft-404".into()),
            shared_theme: Some(theme),
            subscribe_bridge: true,
            ..Default::default()
        };
        peer_shell_with_bridge(props, bridge)
    }

    let mut cfg = nsh_engine::EngineConfig::new(nsh_testing::windowed_root::<DraftFocusHarness>());
    cfg.environment.os = nsh_core::platform::Os::MacOs;
    cfg.viewport = nsh_core::geometry::Size::new(px(1280.0), px(820.0));
    let mut app = nsh_testing::Headless::start(cfg).unwrap();
    app.first_render().unwrap();
    let draft = "草稿与选区不能丢失";
    app.type_text("id:message-editor", draft).unwrap();
    app.press_key("mod+a").unwrap();

    // Right-panel MatterDetail error arriving asynchronously must not steal editor focus or selection.
    bridge.update_snapshot(|s| {
        s.matter_detail_errors.insert(
            crate::state::reads::matter_detail_key(&ws, &mid),
            "无法读取该任务书，请点击重试或返回列表。".into(),
        );
    });
    app.wait_for("无法读取该任务书，请点击重试或返回列表。")
        .unwrap();
    assert_eq!(
        app.screen().input_text("id:message-editor").unwrap(),
        Some(draft)
    );
    // Typing `shift+x` replaces the preserved whole-text selection only if focus and selection survived.
    app.press_key("shift+x").unwrap();
    assert_eq!(
        app.screen().input_text("id:message-editor").unwrap(),
        Some("X")
    );
}

#[test]
fn r1_matter_detail_same_number_errors_stay_isolated_across_workspace_switch_a_b_a() {
    let bridge = RuntimeBridge::new_isolated();
    let ws_a = "ws-a-num".to_owned();
    let ws_b = "ws-b-num".to_owned();
    let mut snap = RuntimeSnapshot {
        ready: true,
        connected: true,
        generation: 1,
        locale: "zh-CN".into(),
        ..RuntimeSnapshot::default()
    };
    snap.bots.push(BotListItem {
        workspace_id: ws_a.clone(),
        bot_id: "bot-a-num".into(),
        name: Some("Alpha".into()),
        logical_conversation_id: "conv-a-num".into(),
        ..Default::default()
    });
    snap.bots.push(BotListItem {
        workspace_id: ws_b.clone(),
        bot_id: "bot-b-num".into(),
        name: Some("Beta".into()),
        logical_conversation_id: "conv-b-num".into(),
        ..Default::default()
    });
    for (ws, cid) in [(&ws_a, "conv-a-num"), (&ws_b, "conv-b-num")] {
        snap.conversations.insert(
            ws.clone(),
            crate::state::ConversationThreadState {
                logical_conversation_id: cid.into(),
                read: crate::state::reads::Window::ready(),
                ..Default::default()
            },
        );
    }
    snap.matter_detail_errors.insert(
        crate::state::reads::matter_detail_key(&ws_a, "#1"),
        "无法读取工作区 A 任务 #1".into(),
    );
    bridge.update_snapshot(|s| *s = snap.clone());

    static TEST_BRIDGE_R1_ABA: std::sync::Mutex<Option<Arc<RuntimeBridge>>> =
        std::sync::Mutex::new(None);
    *TEST_BRIDGE_R1_ABA.lock().unwrap() = Some(bridge.clone());

    #[component]
    fn MatterCrossWsHarness() -> impl IntoElement {
        let bridge = TEST_BRIDGE_R1_ABA.lock().unwrap().clone().unwrap();
        let snap = bridge.snapshot();
        let theme = signal(FrostTheme::Paper);
        provide_context(bridge.clone());
        let props = ShellProps {
            initial_snapshot: Some(snap),
            initial_work_panel_open: true,
            initial_right_route: RightPanelRoute::MatterDetail("#1".into()),
            shared_theme: Some(theme),
            subscribe_bridge: true,
            ..Default::default()
        };
        peer_shell_with_bridge(props, bridge)
    }

    let mut cfg =
        nsh_engine::EngineConfig::new(nsh_testing::windowed_root::<MatterCrossWsHarness>());
    cfg.environment.os = nsh_core::platform::Os::MacOs;
    cfg.viewport = nsh_core::geometry::Size::new(px(1280.0), px(820.0));
    let mut app = nsh_testing::Headless::start(cfg).unwrap();
    app.first_render().unwrap();
    app.wait_for("无法读取工作区 A 任务 #1").unwrap();

    // Switch A -> B and open `#1` in workspace B: must NOT inherit workspace A's `#1` error.
    bridge.send_ui_command(AppCommand::SelectWorkspace(ws_b));
    bridge.send_ui_command(AppCommand::SetRightPanelRoute(
        RightPanelRoute::MatterDetail("#1".into()),
    ));
    app.wait_for_gone(
        "无法读取工作区 A 任务 #1",
        std::time::Duration::from_millis(400),
    )
    .unwrap();
    assert!(!app.shows("无法读取工作区 A 任务 #1"));

    // Switch B -> A and reopen `#1` in workspace A: workspace A's `#1` error remains intact.
    bridge.send_ui_command(AppCommand::SelectWorkspace(ws_a));
    bridge.send_ui_command(AppCommand::SetRightPanelRoute(
        RightPanelRoute::MatterDetail("#1".into()),
    ));
    app.wait_for("无法读取工作区 A 任务 #1").unwrap();
}

#[test]
fn r2_gap_f3_bare_keys_rejected_alias_isolation_and_offline_detail_fallback() {
    let bridge = RuntimeBridge::new_isolated();
    let mut commands = bridge.test_worker();
    let ws_a = "ws-r2-f3-a".to_owned();
    let ws_b = "ws-r2-f3-b".to_owned();
    let mut snap = RuntimeSnapshot {
        ready: true,
        connected: true,
        generation: 1,
        locale: "zh-CN".into(),
        ..RuntimeSnapshot::default()
    };
    for (ws, bid, cid) in [
        (&ws_a, "bot-r2-f3-a", "conv-r2-f3-a"),
        (&ws_b, "bot-r2-f3-b", "conv-r2-f3-b"),
    ] {
        snap.bots.push(BotListItem {
            workspace_id: ws.clone(),
            bot_id: bid.into(),
            name: Some(bid.into()),
            logical_conversation_id: cid.into(),
            ..Default::default()
        });
        snap.conversations.insert(
            ws.clone(),
            crate::state::ConversationThreadState {
                logical_conversation_id: cid.into(),
                read: crate::state::reads::Window::ready(),
                messages: vec![crate::rpc::ConversationMessage {
                    id: format!("msg-{ws}"),
                    role: crate::rpc::ConversationRole::User,
                    content: format!("历史消息 {ws}"),
                    ..Default::default()
                }]
                .into(),
                ..Default::default()
            },
        );
    }
    // Negative controls: numeric bare keys ("1", "#1") and non-numeric unowned bare key must NEVER render.
    snap.matter_detail_errors
        .insert("1".into(), "裸数字1错态不应显示".into());
    snap.matter_detail_errors
        .insert("#1".into(), "裸井号1错态不应显示".into());
    snap.matter_detail_errors
        .insert("matter-unowned-bare".into(), "无归属裸键不应显示".into());
    // Coexistence control: bare key + workspace-scoped key -> ONLY properly owned scoped key renders.
    snap.matter_detail_errors
        .insert("matter-coexist".into(), "共存裸键不得采纳".into());
    snap.matter_detail_errors.insert(
        crate::state::reads::matter_detail_key(&ws_a, "matter-coexist"),
        "工作区A归属错态".into(),
    );
    // Same-number cross-workspace scoped errors under `#2`.
    snap.matter_detail_errors.insert(
        crate::state::reads::matter_detail_key(&ws_a, "#2"),
        "工作区A任务2失败".into(),
    );
    snap.matter_detail_errors.insert(
        crate::state::reads::matter_detail_key(&ws_b, "#2"),
        "工作区B任务2失败".into(),
    );
    // Cached detail for ws-a #1 (canonical UUID `m-a-1`).
    snap.matter_details.insert(
        "m-a-1".into(),
        crate::rpc::MatterDetailSnapshot {
            workspace_id: ws_a.clone(),
            matter_id: "m-a-1".into(),
            number: 1,
            revision: 3,
            title: "工作区A真实任务书".into(),
            ..Default::default()
        },
    );
    bridge.update_snapshot(|s| *s = snap.clone());

    static TEST_BRIDGE_R2_F3: std::sync::Mutex<Option<Arc<RuntimeBridge>>> =
        std::sync::Mutex::new(None);
    *TEST_BRIDGE_R2_F3.lock().unwrap() = Some(bridge.clone());

    #[component]
    fn R2F3Harness() -> impl IntoElement {
        let bridge = TEST_BRIDGE_R2_F3.lock().unwrap().clone().unwrap();
        let snap = bridge.snapshot();
        let theme = signal(FrostTheme::Paper);
        provide_context(bridge.clone());
        let props = ShellProps {
            initial_snapshot: Some(snap),
            initial_work_panel_open: true,
            initial_right_route: RightPanelRoute::MatterDetail("matter-unowned-bare".into()),
            shared_theme: Some(theme),
            subscribe_bridge: true,
            ..Default::default()
        };
        peer_shell_with_bridge(props, bridge)
    }

    let mut cfg = nsh_engine::EngineConfig::new(nsh_testing::windowed_root::<R2F3Harness>());
    cfg.environment.os = nsh_core::platform::Os::MacOs;
    cfg.viewport = nsh_core::geometry::Size::new(px(1280.0), px(820.0));
    let mut app = nsh_testing::Headless::start(cfg).unwrap();
    app.first_render().unwrap();

    // 1. Unowned non-numeric bare key must NOT display in ws-a.
    app.wait(std::time::Duration::from_millis(80)).unwrap();
    assert!(
        !app.shows("无归属裸键不应显示"),
        "F3/D3: unowned bare UUID key must never be treated as authoritative"
    );

    // 2. Coexistence of bare key and scoped key: ws-a renders ONLY scoped key; ws-b renders NEITHER.
    bridge.send_ui_command(AppCommand::SetRightPanelRoute(
        RightPanelRoute::MatterDetail("matter-coexist".into()),
    ));
    app.wait_for("工作区A归属错态").unwrap();
    assert!(!app.shows("共存裸键不得采纳"));

    bridge.send_ui_command(AppCommand::SelectWorkspace(ws_b.clone()));
    bridge.send_ui_command(AppCommand::SetRightPanelRoute(
        RightPanelRoute::MatterDetail("matter-coexist".into()),
    ));
    app.wait_for_gone("工作区A归属错态", std::time::Duration::from_millis(400))
        .unwrap();
    assert!(!app.shows("共存裸键不得采纳"));

    // 3. Bare numeric "1" & "#1" must NOT display in ws-b; ws-a cached detail #1 must NOT leak to ws-b.
    bridge.send_ui_command(AppCommand::SetRightPanelRoute(
        RightPanelRoute::MatterDetail("1".into()),
    ));
    app.wait(std::time::Duration::from_millis(80)).unwrap();
    assert!(!app.shows("裸数字1错态不应显示"));
    assert!(!app.shows("裸井号1错态不应显示"));
    assert!(!app.shows("#1 工作区A真实任务书"));

    // 4. Same-number alias "2" isolated across ws-b and ws-a.
    bridge.send_ui_command(AppCommand::SetRightPanelRoute(
        RightPanelRoute::MatterDetail("2".into()),
    ));
    app.wait_for("工作区B任务2失败").unwrap();
    assert!(!app.shows("工作区A任务2失败"));

    bridge.send_ui_command(AppCommand::SelectWorkspace(ws_a.clone()));
    bridge.send_ui_command(AppCommand::SetRightPanelRoute(
        RightPanelRoute::MatterDetail("2".into()),
    ));
    app.wait_for("工作区A任务2失败").unwrap();
    assert!(!app.shows("工作区B任务2失败"));

    // 5. Numeric alias "#1" and "1" in ws-a resolve ws-a's real cached detail without collapsing.
    bridge.send_ui_command(AppCommand::SetRightPanelRoute(
        RightPanelRoute::MatterDetail("#1".into()),
    ));
    app.wait_for("#1 工作区A真实任务书").unwrap();
    bridge.send_ui_command(AppCommand::SetRightPanelRoute(
        RightPanelRoute::MatterDetail("1".into()),
    ));
    app.wait_for("#1 工作区A真实任务书").unwrap();

    // 6. Offline MatterDetail reuses existing inline error feedback while preserving draft/selection/focus
    // and never resending user input on retry click.
    let draft = "离线详情保稿测试";
    app.type_text("id:message-editor", draft).unwrap();
    app.press_key("mod+a").unwrap();
    bridge.send_ui_command(AppCommand::SetRightPanelRoute(
        RightPanelRoute::MatterDetail("matter-offline-missing".into()),
    ));
    bridge.update_snapshot(|s| {
        s.connected = false;
        s.reconnecting = false;
    });
    app.wait_for("无法读取该任务书，请点击重试或返回列表。")
        .unwrap();
    assert!(
        app.shows("历史消息 ws-r2-f3-a"),
        "F3/F4: offline MatterDetail failure must leave main conversation history intact"
    );
    assert_eq!(
        app.screen().input_text("id:message-editor").unwrap(),
        Some(draft)
    );
    app.press_key("shift+x").unwrap();
    assert_eq!(
        app.screen().input_text("id:message-editor").unwrap(),
        Some("X")
    );
    while commands.try_recv().is_ok() {}
    app.press("id:matter-detail-retry").unwrap();
    assert!(
        app.shows("历史消息 ws-r2-f3-a"),
        "F3/F4: scoped MatterDetail retry must leave main conversation history intact"
    );
    let mut reload_count = 0usize;
    while let Ok(cmd) = commands.try_recv() {
        match cmd {
            AppCommand::LoadMatterDetail {
                workspace_id,
                matter_id,
            } if workspace_id == ws_a && matter_id == "matter-offline-missing" => {
                reload_count += 1;
            }
            AppCommand::SendBotMessage { .. }
            | AppCommand::RetryInput(..)
            | AppCommand::RetryBotTurn { .. }
            | AppCommand::AnswerDecisionGate { .. } => {
                panic!("MatterDetail offline retry must never resend user input: {cmd:?}");
            }
            _ => {}
        }
    }
    assert_eq!(reload_count, 1);
}

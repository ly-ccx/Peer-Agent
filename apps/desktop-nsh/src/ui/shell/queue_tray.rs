use super::*;

pub(super) fn exercise() {
    #[cfg(any(feature = "local-acceptance", feature = "local-daily"))]
    use crate::ui::queue_fixture::owner::QueueOwner;
    use std::sync::atomic::Ordering;

    let probe = crate::ui::runtime_fields::MountProbe::default();
    let bridge = RuntimeBridge::new_isolated();
    let ws = "ws-r45g".to_owned();
    let conv = "conv-r45g".to_owned();

    #[cfg(any(feature = "local-acceptance", feature = "local-daily"))]
    let owner = QueueOwner::new(&ws, &conv);
    #[cfg(any(feature = "local-acceptance", feature = "local-daily"))]
    let conv = owner.logical.clone();
    let mut snap = RuntimeSnapshot {
        generation: 1,
        ready: true,
        connected: true,
        locale: "zh-CN".into(),
        ..Default::default()
    };
    snap.bots.push(BotListItem {
        workspace_id: ws.clone(),
        bot_id: "bot-r45g".into(),
        name: Some("大皮".into()),
        path: "/tmp/Peer-Agent".into(),
        logical_conversation_id: conv.clone(),
        ..Default::default()
    });
    let sample_png = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+X2dIAAAAASUVORK5CYII=";
    snap.conversations.insert(
        ws.clone(),
        crate::state::ConversationThreadState {
            logical_conversation_id: conv.clone(),
            read: crate::state::reads::Window::ready(),
            live_turn: Some(crate::rpc::LiveTurnStreamState {
                turn_id: "turn-1".into(),
                reply_text: "正在分析第一问…".into(),
                finished: false,
                ..Default::default()
            }),
            draft_attachments: vec![crate::rpc::ComposerAttachmentPayload {
                id: "att-img-1".into(),
                name: "screen.png".into(),
                mime_type: "image/png".into(),
                size_bytes: peer_contract::AttachmentByteSize(Some(68)),
                kind: crate::rpc::AttachmentKind::Image,
                data_url: Some(sample_png.into()),
                ..Default::default()
            }],
            messages: vec![
                crate::rpc::ConversationMessage {
                    id: "u-1".into(),
                    role: crate::rpc::ConversationRole::User,
                    content: "问 1：请先梳理主聊防乱序链路".into(),
                    ..Default::default()
                },
                crate::rpc::ConversationMessage {
                    id: "a-1".into(),
                    role: crate::rpc::ConversationRole::Assistant,
                    content: "正在分析第一问…".into(),
                    streaming: true,
                    delivery_state: crate::rpc::DeliveryReceiptState::Responding,
                    ..Default::default()
                },
            ]
            .into(),
            ..Default::default()
        },
    );
    snap.bots[0].profile.registration_id = Some("fixture-registration".into());
    snap.access_revisions.insert(ws.clone(), 1);
    snap.access_policies
        .insert(ws.clone(), crate::rpc::WorkspaceAccessLevel::AskBeforeLocal);
    #[cfg(any(feature = "local-acceptance", feature = "local-daily"))]
    owner.mount(&mut snap);
    assert!(snap.capture_input_source(&ws).is_some());
    bridge.update_snapshot(|s| *s = snap.clone());
    #[cfg(any(feature = "local-acceptance", feature = "local-daily"))]
    owner.attach_queue_controls(&bridge, true);
    let mut inbox = bridge.test_worker();

    static TEST_BRIDGE_R45G: std::sync::Mutex<Option<Arc<RuntimeBridge>>> =
        std::sync::Mutex::new(None);
    static TEST_PROBE_R45G: std::sync::Mutex<Option<crate::ui::runtime_fields::MountProbe>> =
        std::sync::Mutex::new(None);
    *TEST_BRIDGE_R45G.lock().unwrap() = Some(bridge.clone());
    *TEST_PROBE_R45G.lock().unwrap() = Some(probe.clone());

    #[component]
    fn QueueTrayHarness() -> impl IntoElement {
        let bridge = TEST_BRIDGE_R45G.lock().unwrap().clone().expect("bridge");
        let probe = TEST_PROBE_R45G.lock().unwrap().clone().expect("probe");
        provide_context(probe);
        let snap = bridge.snapshot();
        let theme = signal(FrostTheme::Paper);
        provide_context(bridge.clone());
        let props = ShellProps {
            initial_snapshot: Some(snap),
            initial_work_panel_open: false,
            shared_theme: Some(theme),
            subscribe_bridge: true,
            ..Default::default()
        };
        peer_shell_with_bridge(props, bridge)
    }

    let mut cfg = nsh_engine::EngineConfig::new(nsh_testing::windowed_root::<QueueTrayHarness>());
    cfg.environment.os = nsh_core::platform::Os::MacOs;
    cfg.viewport = nsh_core::geometry::Size::new(px(1200.0), px(820.0));
    let mut app = nsh_testing::Headless::start(cfg).unwrap();
    app.first_render().unwrap();
    app.wait_for_gone("id:boot-overlay", std::time::Duration::from_secs(4))
        .expect("startup overlay released the controls");
    app.wait_for("问 1：请先梳理主聊防乱序链路").unwrap();

    let has_id = |app: &nsh_testing::Headless, id: &str| {
        app.screen().layout(id).unwrap().is_some_and(|l| !l.hidden)
    };

    // While running with empty draft: `[⏹]` stop is shown, `[↑]` send is NOT shown.
    assert!(has_id(&app, "id:composer-stop"));
    // The initial draft already contains an image.
    assert!(has_id(&app, "id:composer-send"));

    let mut offer = |app: &mut nsh_testing::Headless, text: &str| {
        app.type_text("id:message-editor", text).unwrap();
        app.wait_for("id:composer-send").unwrap();
        assert!(has_id(app, "id:composer-stop"));
        app.press("id:composer-send").unwrap();
        // A click has no authority over the draft or the reported order.
        assert_eq!(
            app.screen().input_text("id:message-editor").unwrap(),
            Some(text)
        );
        let mut seen = None;
        while let Ok(cmd) = inbox.try_recv() {
            match &cmd {
                crate::state::AppCommand::SendBotMessage { text: body, .. } => {
                    assert_eq!(body, text);
                    assert!(seen.replace(cmd).is_none());
                }
                crate::state::AppCommand::StopBotResponse { .. } => panic!("stopped turn 1"),
                _ => {}
            }
        }
        seen.expect("one request to the owner")
    };
    let first = offer(&mut app, "第一条带图追问");
    #[cfg(not(any(feature = "local-acceptance", feature = "local-daily")))]
    {
        let _ = first;
        app.wait(std::time::Duration::from_millis(100)).unwrap();
        assert_eq!(
            app.screen().input_text("id:message-editor").unwrap(),
            Some("第一条带图追问")
        );
        assert!(!has_id(&app, "id:queued-messages-tray"));
        assert_eq!(probe.composer_mounts.load(Ordering::SeqCst), 1);
    }
    #[cfg(any(feature = "local-acceptance", feature = "local-daily"))]
    {
        let qkey = crate::state::worker_queue::QueueTargetKey::main_chat(ws.clone(), conv.clone());
        for (i, text) in ["第一条带图追问", "第二条准备编辑", "第三条准备删除"]
            .into_iter()
            .enumerate()
        {
            let next;
            let cmd = if i == 0 {
                &first
            } else {
                next = offer(&mut app, text);
                &next
            };
            owner.project_command(
                &bridge,
                cmd,
                peer_store::matter::v11::DeliveryEngineKind::ClaudeCode,
            );
            app.wait_until(
                "matching queue receipt clears original",
                std::time::Duration::from_secs(2),
                |screen| matches!(screen.input_text("id:message-editor"), Ok(Some(""))),
            )
            .unwrap();
            app.wait_for(&format!("id:queued-row-{i}")).unwrap();
            app.wait_for_gone("id:composer-send", std::time::Duration::from_secs(1))
                .unwrap();
            assert!(has_id(&app, "id:composer-stop"));
            assert_eq!(bridge.worker_queues.get(&qkey).items[i].full_text, text);
        }
        assert!(has_id(&app, "id:queued-row-thumb"));
        let msgs_in_stream = bridge.snapshot().conversations[&ws].messages.clone();
        for queued_text in ["第一条带图追问", "第二条准备编辑", "第三条准备删除"]
        {
            assert!(
                !msgs_in_stream
                    .iter()
                    .any(|m| m.content.contains(queued_text)),
                "anti-reordering violation: `{queued_text}` appeared prematurely in display_rows!"
            );
        }

        // Verify 1:1 tray header + count 3 + subtitle + 28x28 thumbnail!
        assert!(app.shows("排队消息"));
        assert!(app.shows("智能体完成工作后发送"));
        assert!(has_id(&app, "id:queued-messages-count"));
        assert!(has_id(&app, "id:queued-row-thumb"));
        assert!(has_id(&app, "id:queued-row-0"));
        assert!(has_id(&app, "id:queued-row-1"));
        assert!(has_id(&app, "id:queued-row-2"));

        // Stream 30 live deltas while tray is open -> zero remount of ScrollView and Composer!
        for step in 1..=30u32 {
            bridge.update_snapshot(|s| {
                if let Some(c) = s.conversations.get_mut(&ws) {
                    let text = format!("正在分析第一问… 增量片段 #{step}");
                    if let Some(lt) = c.live_turn.as_mut() {
                        lt.reply_text = text.clone();
                    }
                    if let Some(last) = c.messages.find_mut(|m| m.id == "a-1") {
                        last.content = text;
                    }
                }
            });
            app.wait(std::time::Duration::from_millis(12)).unwrap();
        }
        assert_eq!(probe.center_scroll_mounts.load(Ordering::SeqCst), 1);
        assert_eq!(probe.composer_mounts.load(Ordering::SeqCst), 1);

        // Keep the old three-row setup as a prerequisite. No append or local
        // delete of an unproven optimistic entry, even without a reader.
        app.type_text("id:message-editor", "草稿不丢").unwrap();
        let before = bridge.worker_queues.get(&qkey);
        assert_eq!(before.items.len(), 3);
        assert_eq!(before.items[1].full_text, "第二条准备编辑");
        assert_eq!(before.items[2].full_text, "第三条准备删除");
        assert!(!has_id(&app, "id:queue-draft-blocked"));
        app.press("id:queued-row-1-edit").unwrap();
        app.wait_for("id:queue-draft-blocked").unwrap();
        assert_eq!(bridge.worker_queues.get(&qkey), before);
        assert_eq!(
            app.screen().input_text("id:message-editor").unwrap(),
            Some("草稿不丢")
        );
        let wait_count = |app: &mut nsh_testing::Headless, count: usize| {
            app.wait_until(
                "ordered tray receipt",
                std::time::Duration::from_secs(2),
                |_| {
                    let view = bridge.worker_queues.get(&qkey);
                    view.has_authoritative_projection() && view.items.len() == count
                },
            )
            .unwrap();
            assert_eq!(
                app.screen().input_text("id:message-editor").unwrap(),
                Some("草稿不丢")
            );
        };
        app.press("id:queued-row-2-delete").unwrap();
        wait_count(&mut app, 2);
        assert_eq!(bridge.worker_queues.get(&qkey).items, before.items[..2]);
        app.wait_for("id:queued-row-1-send-now").unwrap();
        app.press("id:queued-row-1-send-now").unwrap();
        app.wait_until(
            "prioritized after receipt",
            std::time::Duration::from_secs(2),
            |_| {
                let view = bridge.worker_queues.get(&qkey);
                view.items.first().is_some_and(|r| {
                    r.queue_id == before.items[1].queue_id && r.version > before.items[1].version
                })
            },
        )
        .unwrap();
        wait_count(&mut app, 2);
        // Priority is not an interrupt or an acknowledgement of delivery.
        let promoted = bridge.worker_queues.get(&qkey);
        assert_eq!(promoted.items[1], before.items[0]);
        assert_eq!(promoted.items[0].status, "queued");
        assert_eq!(bridge.snapshot().conversations[&ws].messages.len(), 2);
        assert!(has_id(&app, "id:queued-messages-tray"));
        assert!(!has_id(&app, "id:queued-row-0-interrupt-now"));
        for i in [1, 0] {
            let id = format!("id:queued-row-{i}-delete");
            app.wait_for(&id).unwrap();
            app.press(&id).unwrap();
            wait_count(&mut app, i);
        }
        app.wait_for_gone("id:queued-messages-tray", std::time::Duration::from_secs(2))
            .unwrap();
        // A later verified stream entry may only appear below the finished reply.
        bridge.update_snapshot(|s| {
            if let Some(c) = s.conversations.get_mut(&ws) {
                c.live_turn = None;
                if let Some(last) = c.messages.find_mut(|m| m.id == "a-1") {
                    last.content = "答 1：第一问已完成".into();
                    last.streaming = false;
                    last.delivery_state = crate::rpc::DeliveryReceiptState::default();
                }
                c.messages.push(crate::rpc::ConversationMessage {
                    id: "u-2".into(),
                    role: crate::rpc::ConversationRole::User,
                    content: "另一次已接收的输入".into(),
                    ..Default::default()
                });
            }
        });
        app.wait_for("答 1：第一问已完成").unwrap();
        assert!(!has_id(&app, "id:queued-messages-tray"));
        let final_msgs: Vec<String> = bridge.snapshot().conversations[&ws]
            .messages
            .iter()
            .map(|m| m.content.clone())
            .collect();
        assert_eq!(
            final_msgs,
            vec![
                "问 1：请先梳理主聊防乱序链路".to_owned(),
                "答 1：第一问已完成".to_owned(),
                "另一次已接收的输入".to_owned(),
            ]
        );
        assert_eq!(probe.center_scroll_mounts.load(Ordering::SeqCst), 1);
        assert_eq!(probe.composer_mounts.load(Ordering::SeqCst), 1);
    }
}

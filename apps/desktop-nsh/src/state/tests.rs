use super::*;

#[test]
fn default_history_follows_global_identity_beyond_prefetch_window() {
    let mut bots = vec![BotListItem::default(); 8];
    bots[7].profile.kind = crate::rpc::BotKind::Global;
    bots[7].workspace_id = "peer-workspace".into();
    assert_eq!(default_bot(&bots), Some(&bots[7]));
    assert_eq!(default_bot(&bots[..7]), Some(&bots[0]));
    assert!(default_bot(&[]).is_none());
}

#[tokio::test]
async fn ui_wake_enable_before_drain_prevents_lost_notify_waiters() {
    let bridge = RuntimeBridge::new_isolated();
    let wake = bridge.ui_wake();

    let notified = wake.notified();
    tokio::pin!(notified);
    notified.as_mut().enable();

    assert!(bridge.drain_ui_commands().is_empty());
    assert_eq!(bridge.snapshot().generation, 0);

    bridge.update_snapshot(|s| {
        s.connected = true;
        s.generation = 7;
        s.ready = true;
    });
    bridge.send_ui_command(AppCommand::SetTheme(FrostTheme::Obsidian));

    tokio::time::timeout(Duration::from_millis(500), notified)
        .await
        .expect("enabled waiter must wake immediately without losing notify_waiters()");

    assert_eq!(bridge.snapshot().generation, 7);
    assert_eq!(
        bridge.drain_ui_commands(),
        vec![AppCommand::SetTheme(FrostTheme::Obsidian)]
    );
}

#[tokio::test]
async fn ui_wake_enable_loop_delivers_all_concurrent_updates_from_worker_thread() {
    const TOTAL_UPDATES: u64 = 200;
    let bridge = RuntimeBridge::new_isolated();
    let wake = bridge.ui_wake();

    let producer_bridge = Arc::clone(&bridge);
    let producer = std::thread::spawn(move || {
        for seq in 1..=TOTAL_UPDATES {
            producer_bridge.update_snapshot(|s| {
                s.generation = seq;
                s.connected = true;
                s.ready = true;
            });
            producer_bridge.send_ui_command(AppCommand::SelectBot(seq as usize));
            if seq % 7 == 0 {
                std::thread::yield_now();
            }
        }
    });

    let received_commands = tokio::time::timeout(Duration::from_secs(3), async move {
        let mut count = 0usize;
        loop {
            let notified = wake.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();

            count += bridge.drain_ui_commands().len();
            let snap = bridge.snapshot();
            if snap.generation == TOTAL_UPDATES && count == TOTAL_UPDATES as usize {
                return count;
            }
            notified.await;
        }
    })
    .await
    .expect("consumer loop must observe final update without stalling on lost wakeup");

    producer.join().expect("producer thread must exit cleanly");
    assert_eq!(received_commands, TOTAL_UPDATES as usize);
}

async fn connect_test_rpc(
    engine: Arc<peer_core_rpc::CoreEngine>,
    home: &std::path::Path,
) -> PeerRpcClient {
    let (a, b) = tokio::io::duplex(1024 * 1024);
    let (r, w) = tokio::io::split(a);
    tokio::spawn(peer_core_rpc::serve_connection(engine, r, w));
    let (r, w) = tokio::io::split(b);
    PeerRpcClient::from_client(
        peer_core_rpc::LocalCoreClient::connect_io(
            r,
            w,
            peer_core_rpc::LocalCoreClientConfig::new(home).with_heartbeat_interval(None),
        )
        .await
        .unwrap(),
    )
}

#[tokio::test]
async fn first_read_positive_background_sync_failure_never_populates_matter_detail_errors() {
    let home = tempfile::tempdir().unwrap();
    let engine = peer_core_rpc::CoreEngine::new(
        peer_core_rpc::CoreServerConfig::new(env!("CARGO_PKG_VERSION"), home.path().into()),
        Default::default(),
        None,
    )
    .unwrap();
    let rpc = connect_test_rpc(engine.clone(), home.path()).await;
    let bridge = RuntimeBridge::new_isolated();
    bridge.update_snapshot(|s| {
        s.ready = true;
        s.connected = true;
        s.generation = 1;
        s.locale = "zh".into();
        s.bots.push(BotListItem {
            workspace_id: "ws-bg".into(),
            bot_id: "bot-bg".into(),
            ..Default::default()
        });
    });
    hydrate_matter_detail(
        &rpc,
        &bridge,
        "ws-bg",
        "matter-missing",
        HydrationOrigin::BackgroundSync,
    )
    .await;
    assert!(bridge.snapshot().matter_detail_errors.is_empty());
    rpc.shutdown(false).await.unwrap();
    engine.shutdown_and_drain().await;
}

#[tokio::test]
async fn first_read_reverse_control_current_user_open_failure_populates_matter_detail_errors() {
    let home = tempfile::tempdir().unwrap();
    let engine = peer_core_rpc::CoreEngine::new(
        peer_core_rpc::CoreServerConfig::new(env!("CARGO_PKG_VERSION"), home.path().into()),
        Default::default(),
        None,
    )
    .unwrap();
    let rpc = connect_test_rpc(engine.clone(), home.path()).await;
    let bridge = RuntimeBridge::new_isolated();
    bridge.update_snapshot(|s| {
        s.ready = true;
        s.connected = true;
        s.generation = 1;
        s.locale = "zh".into();
        s.bots.push(BotListItem {
            workspace_id: "ws-live".into(),
            bot_id: "bot-live".into(),
            ..Default::default()
        });
    });
    hydrate_matter_detail(&rpc, &bridge, "ws-live", "#1", HydrationOrigin::UserOpen).await;
    let snap = bridge.snapshot();
    assert_eq!(snap.matter_detail_errors.len(), 1);
    assert!(
        snap.matter_detail_errors
            .values()
            .any(|m| m.contains("无法读取该任务书"))
    );
    assert!(snap.command_error.is_none());
    rpc.shutdown(false).await.unwrap();
    engine.shutdown_and_drain().await;
}

#[tokio::test]
async fn first_read_gap_disconnected_or_unowned_user_open_failure_must_not_poison_errors() {
    let home = tempfile::tempdir().unwrap();
    let engine = peer_core_rpc::CoreEngine::new(
        peer_core_rpc::CoreServerConfig::new(env!("CARGO_PKG_VERSION"), home.path().into()),
        Default::default(),
        None,
    )
    .unwrap();
    let rpc = connect_test_rpc(engine.clone(), home.path()).await;
    let bridge = RuntimeBridge::new_isolated();
    bridge.update_snapshot(|s| {
        s.ready = true;
        s.connected = true;
        s.generation = 1;
        s.locale = "zh".into();
        s.bots.push(BotListItem {
            workspace_id: "ws-other".into(),
            bot_id: "bot-other".into(),
            ..Default::default()
        });
    });
    // Workspace not in current roster must never record a detail error.
    hydrate_matter_detail(&rpc, &bridge, "ws-removed", "#1", HydrationOrigin::UserOpen).await;
    assert!(
        bridge.snapshot().matter_detail_errors.is_empty(),
        "removed/unowned workspace UserOpen failure must not poison matter_detail_errors"
    );

    // Disconnected state must never admit or record a detail error.
    bridge.update_snapshot(|s| s.connected = false);
    hydrate_matter_detail(&rpc, &bridge, "ws-other", "#1", HydrationOrigin::UserOpen).await;
    assert!(
        bridge.snapshot().matter_detail_errors.is_empty(),
        "disconnected UserOpen failure must not poison matter_detail_errors"
    );
    rpc.shutdown(false).await.unwrap();
    engine.shutdown_and_drain().await;
}

#[tokio::test]
async fn first_read_gap_same_number_errors_must_isolate_workspaces_and_evict_removed_only() {
    let home = tempfile::tempdir().unwrap();
    let engine = peer_core_rpc::CoreEngine::new(
        peer_core_rpc::CoreServerConfig::new(env!("CARGO_PKG_VERSION"), home.path().into()),
        Default::default(),
        None,
    )
    .unwrap();
    let rpc = connect_test_rpc(engine.clone(), home.path()).await;
    let bridge = RuntimeBridge::new_isolated();
    bridge.update_snapshot(|s| {
        s.ready = true;
        s.connected = true;
        s.generation = 1;
        s.locale = "zh".into();
        s.bots.push(BotListItem {
            workspace_id: "ws-a".into(),
            bot_id: "bot-a".into(),
            ..Default::default()
        });
        s.bots.push(BotListItem {
            workspace_id: "ws-b".into(),
            bot_id: "bot-b".into(),
            ..Default::default()
        });
    });
    hydrate_matter_detail(&rpc, &bridge, "ws-a", "#1", HydrationOrigin::UserOpen).await;
    hydrate_matter_detail(&rpc, &bridge, "ws-b", "#1", HydrationOrigin::UserOpen).await;
    assert_eq!(
        bridge.snapshot().matter_detail_errors.len(),
        2,
        "same #1 alias across two workspaces must not collide into a single error key"
    );

    // Removing ws-a must evict only ws-a's error while keeping ws-b's error intact.
    bridge.update_snapshot(|s| {
        s.bots.retain(|b| b.workspace_id != "ws-a");
    });
    assert_eq!(
        bridge.snapshot().matter_detail_errors.len(),
        1,
        "removing ws-a must evict only ws-a's matter_detail_errors"
    );
    rpc.shutdown(false).await.unwrap();
    engine.shutdown_and_drain().await;
}

#[test]
fn first_read_gap_disconnect_and_reconnect_wake_stream_updates() {
    let bridge = RuntimeBridge::new_isolated();
    bridge.update_snapshot(|s| {
        s.ready = true;
        s.connected = true;
        s.generation = 1;
        s.bots.push(BotListItem {
            workspace_id: "ws-w".into(),
            bot_id: "bot-w".into(),
            ..Default::default()
        });
    });
    let mut rx = bridge.stream_updates.subscribe();
    while rx.try_recv().is_ok() {}

    bridge.update_snapshot(|s| {
        s.connected = false;
        s.reconnecting = true;
    });
    assert_eq!(
        rx.try_recv().ok().as_deref(),
        Some(""),
        "reconnecting transition must wake mounted worker_stream subscribers"
    );

    bridge.update_snapshot(|s| {
        s.connected = false;
        s.reconnecting = false;
    });
    assert_eq!(
        rx.try_recv().ok().as_deref(),
        Some(""),
        "disconnect transition must wake mounted worker_stream subscribers"
    );

    bridge.update_snapshot(|s| {
        s.connected = true;
        s.generation = 2;
    });
    assert_eq!(
        rx.try_recv().ok().as_deref(),
        Some(""),
        "reconnect/generation transition must wake mounted worker_stream subscribers"
    );

    bridge.update_snapshot(|s| {
        s.bots.clear();
    });
    assert_eq!(
        rx.try_recv().ok().as_deref(),
        Some(""),
        "bot removal must wake mounted worker_stream subscribers"
    );
}

#[tokio::test]
async fn r2_gap_f8_group_out_of_order_must_not_report_identity_mismatch() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().canonicalize().unwrap().join(".peer-agent");
    let root_a = home.parent().unwrap().join("grp-ws-a");
    let root_b = home.parent().unwrap().join("grp-ws-b");
    std::fs::create_dir_all(&root_a).unwrap();
    std::fs::create_dir_all(&root_b).unwrap();
    std::fs::create_dir_all(&home).unwrap();
    let (rpc, stop) = crate::state::test_daemon::start(&home).await;
    let created_a = rpc
        .inner()
        .request(
            "project.bot.create",
            serde_json::json!({"path": root_a, "startFamiliarize": false}),
        )
        .await
        .unwrap();
    let ws_a = created_a["workspaceId"]
        .as_str()
        .or_else(|| created_a["profile"]["workspaceId"].as_str())
        .unwrap()
        .to_owned();
    let created_b = rpc
        .inner()
        .request(
            "project.bot.create",
            serde_json::json!({"path": root_b, "startFamiliarize": false}),
        )
        .await
        .unwrap();
    let ws_b = created_b["workspaceId"]
        .as_str()
        .or_else(|| created_b["profile"]["workspaceId"].as_str())
        .unwrap()
        .to_owned();
    let created = rpc
        .create_group_chat(&CreateGroupChatRequest {
            operation_id: "r2-f8-group".into(),
            title: "F8 乱序区分".into(),
            description: None,
            member_bot_ids: vec![ws_a.clone(), ws_b],
            coordinator_bot_id: Some(ws_a),
        })
        .await
        .unwrap();
    assert!(
        created.ok,
        "group: {:?} {:?}",
        created.code, created.message
    );
    let gid = created.meta.expect("created group meta").id;

    let bridge = RuntimeBridge::new_isolated();
    bridge.update_snapshot(|s| {
        s.ready = true;
        s.connected = true;
        s.generation = 1;
        s.group_threads.entry(gid.clone()).or_default().latest_seq = 999;
    });

    hydrate_group_window(&rpc, &bridge, &gid, None).await;
    let snap = bridge.snapshot();
    let thread = snap.group_threads.get(&gid).expect("group thread present");
    assert_eq!(thread.read.head, reads::Read::Failed);
    assert!(
        thread.read.last_failure.is_some(),
        "F8: out-of-order group response must record a failure reason"
    );
    assert_ne!(
        thread.read.last_failure,
        Some(reads::ReadFailureReason::IdentityMismatch),
        "F8: stale latest_seq out-of-order group response must not be misclassified as IdentityMismatch"
    );

    rpc.shutdown(false).await.unwrap();
    stop.await;
}

#[test]
fn r2_f8_validate_group_window_distinguishes_out_of_order_from_identity_mismatch() {
    let stale_head = crate::rpc::GroupWindowResponse {
        ok: true,
        latest_seq: 4,
        events: vec![crate::rpc::GroupChatEventItem {
            group_id: "grp-1".into(),
            seq: 4,
            event_id: "ev-4".into(),
            ..Default::default()
        }],
        ..Default::default()
    };
    assert_eq!(
        validate_group_window("grp-1", false, 10, stale_head.clone()),
        Err(reads::ReadFailureReason::OutOfOrder)
    );
    // Paging older history (`prepend = true`) accepts older latest_seq when group_id matches.
    assert!(validate_group_window("grp-1", true, 10, stale_head).is_ok());

    let foreign_group = crate::rpc::GroupWindowResponse {
        ok: true,
        latest_seq: 12,
        events: vec![crate::rpc::GroupChatEventItem {
            group_id: "grp-other".into(),
            seq: 12,
            event_id: "ev-12".into(),
            ..Default::default()
        }],
        ..Default::default()
    };
    assert_eq!(
        validate_group_window("grp-1", false, 10, foreign_group.clone()),
        Err(reads::ReadFailureReason::IdentityMismatch)
    );
    assert_eq!(
        validate_group_window("grp-1", true, 10, foreign_group),
        Err(reads::ReadFailureReason::IdentityMismatch)
    );

    let fresh_head = crate::rpc::GroupWindowResponse {
        ok: true,
        latest_seq: 10,
        events: vec![crate::rpc::GroupChatEventItem {
            group_id: "grp-1".into(),
            seq: 10,
            event_id: "ev-10".into(),
            ..Default::default()
        }],
        ..Default::default()
    };
    assert!(validate_group_window("grp-1", false, 10, fresh_head).is_ok());
}

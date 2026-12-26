use super::*;

async fn publish(f: &Fixture) {
    let read = edits::Read::issue(&f.rpc, &f.bridge, true, false);
    let view = f.rpc.read_providers(read.source.connection).await;
    f.bridge.update_snapshot(|s| {
        assert!(read.directory(&f.rpc, s));
        edits::publish_directory(s, &view);
    });
}

#[tokio::test]
async fn returning_to_same_client_revokes_every_pre_detach_owner() {
    let mut peer = Peer::default();
    peer.read(vec![group(), other()], 1);
    peer.read(vec![group(), other()], 1);
    let mut a = Fixture::start(peer).await;
    let mut peer = Peer::default();
    peer.read(vec![other()], 1);
    let mut b = Fixture::start(peer).await;
    let (mut row, edit) = a.edit("pending");
    row.name = "my draft".into();
    let old = edit.source;
    let ticket = edits::Read::issue(&a.rpc, &a.bridge, true, false);
    let other = edits::Read::issue(&b.rpc, &a.bridge, true, false);
    assert_eq!(old.connection, other.source.connection);
    assert_ne!(old.client, other.source.client);
    publish(&a).await;
    let s = a.bridge.snapshot();
    assert!(!ticket.directory(&a.rpc, &s));
    assert!(!old.valid(&a.rpc, &s), "old ownership came back");
    assert!(!a.run(AppCommand::RemoveProvider(edit.clone())).await);
    assert!(
        !a.run(AppCommand::SaveProvider(
            Box::new(row.clone()),
            edit.clone()
        ))
        .await
    );
    assert!(
        !a.run(AppCommand::SaveChannelBudget {
            edit: edit.clone(),
            provider_id: "g".into(),
            monthly_limit: "99".into(),
            currency: "USD".into(),
            calibration_note: None
        })
        .await
    );
    let cmd = AppCommand::SetDefaultProviderModel {
        source: old,
        provider_id: "g".into(),
        group_id: "g".into(),
        expected: "select-only".into(),
    };
    handle_wave4_worker_command(&a.rpc, &a.bridge, cmd).await;
    assert_eq!(a.count(PROVIDER_SELECT), 0);
    let intent = Intent::bind(
        edit.original.as_ref().unwrap(),
        Some("g"),
        Change::CopyRow {
            destination: "dest-group-c".into(),
        },
    )
    .unwrap();
    a.bridge
        .update_snapshot(|s| assert!(!Writes::start(s, &edit, Some(&intent), false)));
    assert_eq!(row.name, "my draft");
    assert_eq!(a.bridge.snapshot().providers[0].name, "Original");
    assert_eq!(a.count(CLASSIC_USAGE_SAVE_CHANNEL_BUDGET), 0);
    a.check(0, 0);
    b.check(0, 0);
}

#[test]
fn same_item_press_does_not_sign_a_draft_with_refreshed_conditions() {
    use crate::ui::conversation_tests::{SERIAL, mount_with};
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let rt = tokio::runtime::Runtime::new().unwrap();
    let mut peer = Peer::default();
    let mut g = group();
    peer.read(vec![g.clone(), other()], 1);
    issue(&mut g, "silent", None, true);
    peer.read(vec![g.clone(), other()], 1);
    g.name = "External".into();
    issue(&mut g, "conflict", None, true);
    peer.replies
        .push_back((json!({"status":"rejected","reason":"stale"}), false));
    peer.read(vec![g.clone(), other()], 2);
    g.name = "Draft".into();
    peer.committed(edited(&g, Action::Rename, "reply", true));
    issue(&mut g, "published", None, true);
    peer.read(vec![g, other()], 3);
    let mut f = rt.block_on(Fixture::start(peer));
    let initial = f.bridge.snapshot();
    let (mut app, b, _) = mount_with(
        json!({"messages":[{"id":"r","kind":"agent_reply","content":"设置"}]}),
        1280.,
        f.bridge.clone(),
    );
    b.update_snapshot(|s| {
        s.providers = initial.providers;
        s.edits = initial.edits;
        s.generation = initial.generation;
        s.locale = "zh".into()
    });
    b.send_ui_command(AppCommand::OpenSettingsSection(
        crate::rpc::SettingsSection::Providers,
    ));
    app.wait_for("保存渠道").unwrap();
    let mut worker = b.test_worker();
    app.clear("provider-name").unwrap();
    app.type_text("provider-name", "Draft").unwrap();
    let field = app.screen().id("provider-name").unwrap();
    rt.block_on(publish(&f));
    app.wait(Duration::from_millis(120)).unwrap();
    app.press("Original").unwrap();
    assert_eq!(app.screen().id("provider-name").unwrap(), field);
    assert_eq!(
        app.screen().input_text("provider-name").unwrap(),
        Some("Draft")
    );
    app.press("保存渠道").unwrap();
    rt.block_on(handle_wave4_worker_command(
        &f.rpc,
        &b,
        worker.try_recv().unwrap(),
    ));
    app.wait(Duration::from_millis(120)).unwrap();
    assert_eq!(f.check(1, 0)[0]["target"], "g-n");
    assert_eq!(
        app.screen().input_text("provider-name").unwrap(),
        Some("Draft")
    );
    app.press("Destination").unwrap();
    app.press("External").unwrap();
    assert_eq!(
        app.screen().input_text("provider-name").unwrap(),
        Some("Draft")
    );
    app.press("保存渠道").unwrap();
    rt.block_on(handle_wave4_worker_command(
        &f.rpc,
        &b,
        worker.try_recv().unwrap(),
    ));
    app.wait(Duration::from_millis(120)).unwrap();
    assert_eq!(b.snapshot().providers[0].name, "Draft");
    assert_eq!(f.check(2, 1)[1]["target"], "conflict-group-n");
}

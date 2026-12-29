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

#[test]
fn native_menu_uses_the_opening_view_even_after_a_refresh() {
    use crate::ui::conversation_tests::{SERIAL, mount_with};
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let rt = tokio::runtime::Runtime::new().unwrap();
    let mut peer = Peer::default();
    let mut g = group();
    peer.read(vec![g.clone()], 1);
    issue(&mut g, "refreshed", None, true);
    peer.read(vec![g.clone()], 1);
    g.name = "External".into();
    peer.replies
        .push_back((json!({"status":"rejected","reason":"stale"}), false));
    peer.read(vec![g], 2);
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
    app.press("更多操作").unwrap();
    app.wait(Duration::from_millis(100)).unwrap();
    assert!(app.menu().is_some());
    rt.block_on(publish(&f));
    app.wait(Duration::from_millis(100)).unwrap();
    app.choose_menu_item("删除该渠道").unwrap();
    app.wait(Duration::from_millis(100)).unwrap();
    let cmd = worker.try_recv().unwrap();
    assert!(matches!(&cmd, AppCommand::RemoveProvider(_)));
    rt.block_on(handle_wave4_worker_command(&f.rpc, &b, cmd));
    app.wait(Duration::from_millis(100)).unwrap();
    assert_eq!(f.check(1, 0)[0]["target"], "g-c");
    assert_eq!(b.snapshot().providers[0].name, "External");
    assert_eq!(
        app.screen().input_text("provider-name").unwrap(),
        Some("Draft")
    );
}

#[tokio::test]
async fn late_reply_and_budget_do_not_cross_client_switches() {
    for method in [MUTATE_DIRECTORY, CLASSIC_USAGE_SAVE_CHANNEL_BUDGET] {
        let (start, started) = tokio::sync::oneshot::channel();
        let (resume, wait) = tokio::sync::oneshot::channel();
        let mut peer = Peer {
            hold: Some((method, start, wait)),
            ..Default::default()
        };
        let mut g = group();
        peer.read(vec![g.clone()], 1);
        g.name = "Saved".into();
        peer.committed(edited(&g, Action::Rename, "reply", true));
        peer.budgets.push_back(json!({"revision":"r1","periodKey":"p","config":{"enabled":true,"monthlyLimitUsd":"10"}}));
        peer.budgets.push_back(json!({"revision":"r2"}));
        let mut f = Fixture::start(peer).await;
        let mut other_peer = Peer::default();
        other_peer.read(vec![other()], 1);
        let mut b = Fixture::start(other_peer).await;
        f.bridge
            .update_snapshot(|s| s.providers[0].budget_revision = "r1".into());
        let (mut draft, edit) = f.edit("late");
        draft.name = "Saved".into();
        let cmd = if method == MUTATE_DIRECTORY {
            AppCommand::SaveProvider(Box::new(draft.clone()), edit)
        } else {
            AppCommand::SaveChannelBudget {
                edit,
                provider_id: "g".into(),
                monthly_limit: "50".into(),
                currency: "USD".into(),
                calibration_note: None,
            }
        };
        f.bridge.send_worker_command(cmd);
        let cmd = f.worker.try_recv().unwrap();
        let task = handle_wave4_worker_command(&f.rpc, &f.bridge, cmd);
        let switch = async {
            tokio::time::timeout(Duration::from_secs(1), started)
                .await
                .unwrap()
                .unwrap();
            edits::Read::issue(&b.rpc, &f.bridge, true, false);
            edits::Read::issue(&f.rpc, &f.bridge, true, false);
            f.bridge.update_snapshot(|s| {
                let mut shown = draft.clone();
                shown.name = "Refreshed".into();
                shown.budget_revision = "r3".into();
                s.providers = vec![shown];
            });
            resume.send(()).unwrap();
        };
        tokio::join!(task, switch);
        let s = f.bridge.snapshot();
        assert_eq!(s.providers[0].name, "Refreshed");
        assert_eq!(s.providers[0].budget_revision, "r3");
        assert!(s.settings_saved.is_none() && s.edits.providers.results.is_empty());
        assert_eq!(f.count(method), 1);
        assert_eq!(f.count(READ_DIRECTORY), 1);
        assert_eq!(draft.name, "Saved");
        let issued = usize::from(method == MUTATE_DIRECTORY);
        f.check(issued, issued);
        b.check(0, 0);
    }
}

#[tokio::test]
async fn actual_disconnect_keeps_an_unresolved_operation_and_never_reissues() {
    let mut peer = Peer::default();
    peer.read(vec![group()], 1);
    peer.replies.push_back((json!("cut"), true));
    let mut f = Fixture::start(peer).await;
    let (mut draft, edit) = f.edit("cut");
    draft.name = "Interrupted".into();
    let cmd = AppCommand::SaveProvider(Box::new(draft.clone()), edit);
    assert!(f.run(cmd.clone()).await);
    assert!(f.rpc.directory.lock().await.restricted());
    f.bridge.update_snapshot(|s| s.connected = false);
    assert!(!f.run(cmd.clone()).await);
    let mut restarted = Peer::default();
    restarted.read(vec![group()], 1);
    let mut next = Fixture::start(restarted).await;
    assert!(!next.run(cmd).await);
    assert_eq!(draft.name, "Interrupted");
    assert!(f.bridge.snapshot().settings_saved.is_none());
    assert_eq!(next.bridge.snapshot().providers[0].name, "Original");
    f.check(1, 1);
    next.check(0, 0);
}

async fn refreshed_read(case: &str) {
    let mut peer = Peer::default();
    let mut g = group();
    peer.read(vec![g.clone()], 1);
    peer.read(vec![g.clone()], 1);
    let view = peer.reads[1].as_mut().unwrap();
    match case {
        "missing-action" => view["actions"] = json!(["address"]),
        "headers" => peer.selections[1]["providers"][0]["customHeaders"] = json!({"A":"1","a":"2"}),
        "denied" | "isolation" => {
            g.conditions = Default::default();
            for r in &mut g.rows {
                r.conditions = Default::default()
            }
            *view = json!(DirectoryView::ReadOnly {
                version: Version::V1,
                reason: if case == "denied" {
                    Reason::Denied
                } else {
                    Reason::IsolationRequired
                },
                groups: vec![g]
            });
        }
        _ => {}
    }
    let mut f = Fixture::start(peer).await;
    let (mut draft, mut edit) = f.edit(case);
    publish(&f).await;
    if case == "missing-ref" {
        let frozen = edit.original.as_mut().unwrap();
        let copy = Arc::make_mut(frozen.catalog.as_mut().unwrap());
        assert_eq!(
            copy.groups[0].conditions.rename.take().as_deref(),
            Some("g-n")
        );
        assert_eq!(
            f.bridge.snapshot().edits.catalog.unwrap().groups[0]
                .conditions
                .rename
                .as_deref(),
            Some("g-n")
        );
    }
    draft.name = "Keep".into();
    if case == "missing-ref" {
        assert!(Intent::save(edit.original.as_ref().unwrap(), &draft).is_none());
        assert!(Intent::save(f.edit("valid").1.original.as_ref().unwrap(), &draft).is_some());
    }
    assert!(
        !f.run(AppCommand::SaveProvider(Box::new(draft.clone()), edit))
            .await
    );
    let s = f.bridge.snapshot();
    assert_eq!(s.providers.is_empty(), case == "denied");
    assert_eq!(draft.name, "Keep");
    assert!(s.command_error.is_some() && s.settings_saved.is_none());
    assert_eq!(
        f.count(PROVIDER_DIRECTORY_READ),
        if case == "denied" { 1 } else { 2 }
    );
    assert_eq!(f.count(READ_DIRECTORY), 2);
    f.check(0, 0);
    println!(
        "case={case} directory=2 selection={} writes=0 notifications=0 draft=Keep",
        f.count(PROVIDER_DIRECTORY_READ)
    );
}

#[tokio::test]
async fn missing_ability_lost_isolation_and_revocation_never_probe_a_write() {
    refreshed_read("missing-action").await;
}

#[tokio::test]
async fn refreshed_isolation_required() {
    refreshed_read("isolation").await;
}

#[tokio::test]
async fn refreshed_denied_view() {
    refreshed_read("denied").await;
}

#[tokio::test]
async fn frozen_leaf_is_not_reissued_by_a_refresh() {
    refreshed_read("missing-ref").await;
}

#[tokio::test]
async fn refreshed_ambiguous_headers() {
    refreshed_read("headers").await;
}

async fn malformed_full_read(case: &str) {
    let mut peer = Peer::default();
    peer.read(vec![group()], 1);
    let mut bad = group();
    match case {
        "missing-ref" => bad.conditions.rename = None,
        "group-address" => bad.conditions.address = None,
        "group-complete" => bad.conditions.complete = None,
        "row-rename" => bad.rows[1].conditions.rename = None,
        "row-address" => bad.rows[1].conditions.address = None,
        "row-complete" => bad.rows[1].conditions.complete = None,
        "duplicate" => bad.rows[1].conditions.rename = bad.conditions.rename.clone(),
        "read-only-ref" => {}
        _ => panic!(),
    }
    peer.read(vec![bad.clone()], 1);
    if case == "read-only-ref" {
        peer.reads[1] = Ok(json!(DirectoryView::ReadOnly {
            version: Version::V1,
            reason: Reason::IsolationRequired,
            groups: vec![bad]
        }));
    }
    println!("case={case} second={}", peer.reads[1].as_ref().unwrap());
    let mut f = Fixture::start(peer).await;
    let (mut draft, old) = f.edit("old");
    draft.name = "Keep".into();
    assert!(Intent::save(old.original.as_ref().unwrap(), &draft).is_some());
    let read = edits::Read::issue(&f.rpc, &f.bridge, true, false);
    let view = f.rpc.read_providers(read.source.connection).await;
    assert!(matches!(
        &view,
        Err(peer_core_rpc::LocalCoreError::Protocol { .. })
    ));
    f.bridge.update_snapshot(|s| {
        assert!(read.directory(&f.rpc, s));
        edits::publish_directory(s, &view)
    });
    let s = f.bridge.snapshot();
    assert_eq!(s.providers[0].name, "Original");
    assert!(
        s.edits.catalog.is_none()
            && s.edits.conditions.is_empty()
            && s.edits.routing_revision.is_empty()
    );
    let new = f.edit("new").1;
    for intent in [old, new] {
        assert!(
            !f.run(AppCommand::SaveProvider(Box::new(draft.clone()), intent))
                .await
        );
        assert_eq!(draft.name, "Keep");
        let s = f.bridge.snapshot();
        assert!(s.command_error.is_some() && s.settings_saved.is_none());
    }
    assert_eq!(f.count(READ_DIRECTORY), 2);
    assert_eq!(f.count(PROVIDER_DIRECTORY_READ), 1);
    f.check(0, 0);
    println!(
        "case={case} Protocol directory=2 selection=1 old+new writes=0 notifications=0 draft=Keep"
    );
}
#[tokio::test]
async fn malformed_missing_ref() {
    malformed_full_read("missing-ref").await;
}

#[tokio::test]
async fn malformed_group_address() {
    malformed_full_read("group-address").await;
}

#[tokio::test]
async fn malformed_group_complete() {
    malformed_full_read("group-complete").await;
}

#[tokio::test]
async fn malformed_row_rename() {
    malformed_full_read("row-rename").await;
}

#[tokio::test]
async fn malformed_row_address() {
    malformed_full_read("row-address").await;
}

#[tokio::test]
async fn malformed_row_complete() {
    malformed_full_read("row-complete").await;
}

#[tokio::test]
async fn malformed_duplicate() {
    malformed_full_read("duplicate").await;
}

#[tokio::test]
async fn malformed_read_only_ref() {
    malformed_full_read("read-only-ref").await;
}

#[test]
fn model_and_budget_receipts_preserve_the_other_inputs_and_next_edit() {
    use crate::ui::conversation_tests::{SERIAL, mount_with};
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let rt = tokio::runtime::Runtime::new().unwrap();
    let mut peer = Peer::default();
    let mut g = group();
    peer.read(vec![g.clone()], 1);
    g.rows.push(DirectoryRow {
        id: "new".into(),
        model: "new-model".into(),
        is_default: false,
        conditions: Default::default(),
    });
    issue(&mut g, "added", None, true);
    let mut reply = effects(Some(g.clone()));
    reply.added = vec!["new".into()];
    peer.committed(reply);
    issue(&mut g, "fresh", None, true);
    peer.read(vec![g.clone()], 2);
    issue(&mut g, "after-budget", None, true);
    peer.read(vec![g], 2);
    let view = |r: &str, amount: &str| json!({"revision":r,"periodKey":"p","config":{"enabled":true,"monthlyLimitUsd":amount}});
    peer.budgets.extend([
        view("r1", "10"),
        view("r1", "10"),
        json!({"revision":"r2"}),
        view("r2", "42"),
        view("r2", "42"),
    ]);
    let mut f = rt.block_on(Fixture::start(peer));
    let initial = f.bridge.snapshot();
    let (mut app, b, _) = mount_with(
        json!({"messages":[{"id":"r","kind":"agent_reply","content":"设置"}]}),
        1440.,
        f.bridge.clone(),
    );
    b.update_snapshot(|s| {
        s.providers = initial.providers;
        s.providers[0].budget_revision = "r1".into();
        s.edits = initial.edits;
        s.generation = initial.generation;
        s.locale = "zh".into()
    });
    b.send_ui_command(AppCommand::OpenSettingsSection(
        crate::rpc::SettingsSection::Providers,
    ));
    app.wait_for("保存渠道").unwrap();
    let mut worker = b.test_worker();
    app.type_text("provider-key", "synthetic").unwrap();
    app.type_text("add-channel-model", "new-model").unwrap();
    app.press("id:channel-add-model").unwrap();
    let cmd = worker.try_recv().unwrap();
    app.clear("add-channel-model").unwrap();
    app.type_text("add-channel-model", "later-model").unwrap();
    rt.block_on(handle_wave4_worker_command(&f.rpc, &b, cmd));
    app.wait(Duration::from_millis(110)).unwrap();
    assert_eq!(b.snapshot().providers[0].model_entries.len(), 3);
    assert_eq!(
        app.screen().input_text("add-channel-model").unwrap(),
        Some("later-model")
    );
    assert_eq!(
        app.screen().input_text("provider-key").unwrap(),
        Some("synthetic")
    );
    app.type_text("budget-limit", "42").unwrap();
    app.press("保存预算").unwrap();
    let cmd = worker.try_recv().unwrap();
    app.clear("budget-limit").unwrap();
    app.type_text("budget-limit", "88").unwrap();
    rt.block_on(handle_wave4_worker_command(&f.rpc, &b, cmd));
    app.wait(Duration::from_millis(110)).unwrap();
    assert_eq!(app.screen().input_text("budget-limit").unwrap(), Some("88"));
    assert_eq!(
        app.screen().input_text("add-channel-model").unwrap(),
        Some("later-model")
    );
    assert_eq!(
        app.screen().input_text("provider-key").unwrap(),
        Some("synthetic")
    );
    assert_eq!(b.snapshot().providers[0].budget_revision, "r2");
    assert_eq!(f.count(CLASSIC_USAGE_SAVE_CHANNEL_BUDGET), 1);
    assert!(!f.check(1, 1)[0].to_string().contains("synthetic"));
}

#[tokio::test]
async fn no_event_is_needed_and_a_read_cannot_synthesize_a_commit() {
    for case in ["committed", "unchanged", "stale", "sequence", "denied"] {
        let mut peer = Peer::default();
        let mut g = group();
        peer.read(vec![g.clone()], 1);
        g.base_url = "https://second.invalid/v1".into();
        let reply = match case {
            "committed" => json!(Reply::Committed {
                effects: Box::new(edited(&g, Action::Address, "confirmed", true))
            }),
            "unchanged" => json!({"status":"unchanged"}),
            "denied" => json!({"error":peer_contract::errors::CODE_UNAUTHORIZED}),
            _ => json!({"status":"rejected","reason":case}),
        };
        peer.replies.push_back((reply, false));
        issue(&mut g, "read", None, true);
        peer.read(vec![g.clone()], 2);
        let mut f = Fixture::start(peer).await;
        let (mut row, edit) = f.edit(case);
        row.base_url.clone_from(&g.base_url);
        assert!(
            f.run(AppCommand::SaveProvider(Box::new(row.clone()), edit))
                .await
        );
        let s = f.bridge.snapshot();
        assert_eq!(s.settings_saved.is_some(), case == "committed");
        assert_eq!(s.providers.is_empty(), case == "denied");
        assert_eq!(s.edits.uncertain, case == "sequence");
        assert_eq!(row.base_url, g.base_url);
        assert_eq!(f.check(1, 0)[0]["target"], "g-a");
    }
}

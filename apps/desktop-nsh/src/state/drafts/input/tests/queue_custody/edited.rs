//! Mounted editor and original command lane. The Actor and its scoped reads
//! run below the RPC gate. No client receives a capability in these tests.
use super::*;
use crate::ui::queue_fixture::owner::QueueOwner;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Exit {
    RefusedBeforeFrame,
    LostAnswer,
    LateList,
}

fn paste(app: &mut nsh_testing::Headless, name: &str, red: u8) -> String {
    let png = nsh_core::image::rgba_png(1, 1, &[red, 57, 53, 255]);
    let mut event = nsh_core::PasteEvent::new("");
    event
        .files
        .push(nsh_core::PastedFile::new(name, "image/png", png.clone()));
    app.paste(EDIT, &event).unwrap();
    format!(
        "data:image/png;base64,{}",
        base64::engine::general_purpose::STANDARD.encode(png)
    )
}

fn compose(app: &mut nsh_testing::Headless, b: &RuntimeBridge) -> Draft {
    let first = paste(app, "a.png", 1);
    let second = paste(app, "b.png", 2);
    app.type_text(EDIT, "  B  ").unwrap();
    app.wait_for(SEND).unwrap();
    let book = b.drafts.lock().unwrap();
    let original = book.read(&book.active.as_ref().unwrap().key).unwrap();
    assert_eq!(original.text, "  B  ");
    assert_eq!(original.files.len(), 2);
    assert_eq!(original.files[0].data_url.as_ref(), Some(&first));
    assert_eq!(original.files[1].data_url.as_ref(), Some(&second));
    original
}

fn change(
    app: &mut nsh_testing::Headless,
    b: &RuntimeBridge,
    key: &Key,
    original: &Draft,
    replace_image: bool,
) -> Draft {
    let mut expected = original.clone();
    if replace_image {
        app.press("label:移除 b.png").unwrap();
        let replacement = paste(app, "b.png", 3);
        let edited = b.drafts.lock().unwrap().read(key).unwrap();
        assert_eq!(edited.files.len(), 2);
        assert_ne!(edited.files[1].id, original.files[1].id);
        expected.files[1].id = edited.files[1].id.clone();
        expected.files[1].data_url = Some(replacement);
    } else {
        app.type_text(EDIT, "C").unwrap();
        expected.text.push('C');
    }
    expected
}

fn exercise(exit: Exit, replace_image: bool) {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let core = QueueOwner::new("w", "main");
    let b = bridge();
    b.update_snapshot(|s| core.mount(s));
    assert!(!b.has_rpc_client());
    let mut app = shell(&b);
    let mut rx = b.test_worker();
    let original = compose(&mut app, &b);
    app.press_key("Enter").unwrap();
    let cmd = one(&mut rx);
    let (id, src, text) = parts(&cmd);
    let binding = src.binding.as_ref().unwrap();
    let key = &binding.editor.key;
    assert_eq!(text, "  B  ");
    let AppCommand::SendBotMessage { attachments, .. } = &cmd else {
        unreachable!()
    };
    assert_eq!(attachments, &original.files);
    app.press(SEND).unwrap();
    assert!(drain(&mut rx).is_empty());

    // Withhold the result even when the original Actor has already committed.
    let answer = (exit != Exit::RefusedBeforeFrame).then(|| {
        assert!(send_check::claim(&b, &cmd));
        commit(
            &core.root,
            &core.registration,
            &core.logical,
            &cmd,
            "turn",
            DeliveryEngineKind::Peer,
            "complete",
            chrono::Utc::now().timestamp_millis(),
        )
    });
    let expected = change(&mut app, &b, key, &original, replace_image);
    let revision = b.drafts.lock().unwrap().revisions[key];
    assert!(revision > binding.revision);
    let check = |app: &nsh_testing::Headless| {
        assert_eq!(
            app.screen().input_text(EDIT).unwrap(),
            Some(expected.text.as_str())
        );
        let book = b.drafts.lock().unwrap();
        assert_eq!(book.revisions[key], revision);
        assert_eq!(book.read(key).as_ref(), Some(&expected));
        assert_eq!(book.submissions.len(), 1);
        let held = &book.submissions[id];
        assert_eq!(held.key, *key);
        assert_eq!(held.revision, binding.revision);
        assert_eq!(held.draft, original);
        assert_eq!(&held.handoff.as_ref().unwrap().source, src);
        assert!(!book.accepted.contains_key(key));
    };
    check(&app);
    if exit == Exit::RefusedBeforeFrame {
        b.update_snapshot(|s| *s.access_revisions.get_mut("w").unwrap() += 1);
        assert!(!send_check::claim(&b, &cmd));
        assert!(b.drafts.lock().unwrap().submissions[id].refused);
    }
    let read = || {
        read_queue_answer(
            &core.root,
            "w".into(),
            core.registration.clone(),
            core.logical.clone(),
            id.into(),
            Instant::now() + Duration::from_secs(5),
        )
        .unwrap()
    };
    assert_eq!(read(), answer);
    let target = QueueTargetKey::main_chat("w", &core.logical);
    let list = core.list(&QueueListRequest {
        workspace_id: "w".into(),
        target_kind: target.target_kind,
        target_id: core.logical.clone(),
    });
    assert!(list.ok);
    assert_eq!(list.items.len(), usize::from(answer.is_some()));
    if let Some(row) = list.items.first() {
        assert_eq!(row.queue_id, id);
        assert_eq!(row.version, 1);
        assert_eq!(row.full_text, text);
        assert_eq!(
            row.attachments,
            original
                .files
                .iter()
                .map(payload_to_queued_meta)
                .collect::<Vec<_>>()
        );
    }
    if exit == Exit::LateList {
        let rev = list.state_revision.unwrap();
        b.worker_queues.apply_list_response(list);
        let state = b.worker_queues.get(&target);
        assert!(state.has_authoritative_projection());
        let mut book = b.drafts.lock().unwrap();
        // Only the list has arrived. There is no direct submit payload.
        assert_eq!(book.receipt(src, id, None), Some(false));
        assert!(!book.queued_receipt(src, id, &state, rev));
    }
    check(&app);
    drop(app);
    let mut next = shell(&b);
    next.wait_for("label:移除 a.png").unwrap();
    next.wait_for("label:移除 b.png").unwrap();
    let active = b.drafts.lock().unwrap().active.clone().unwrap();
    assert_eq!(active.key, *key);
    assert_ne!(active, binding.editor);
    if exit == Exit::LateList {
        let state = b.worker_queues.get(&target);
        let mut book = b.drafts.lock().unwrap();
        assert!(!book.queued_receipt(src, id, &state, state.state_revision));
    }
    assert!(!b.clear_editor(&binding.editor, &original));
    assert!(!b.clear_editor(&active, &expected));
    assert!(!send_check::claim(&b, &cmd));
    b.send_worker_command(cmd.clone());
    assert!(drain(&mut rx).is_empty());
    assert_eq!(read(), answer);
    check(&next);
    let book = b.drafts.lock().unwrap();
    let held = &book.submissions[id];
    assert_eq!(held.refused, exit == Exit::RefusedBeforeFrame);
    let phase = if exit == Exit::LateList {
        Phase::Retained
    } else {
        Phase::Consuming
    };
    assert!(held.handoff.as_ref().unwrap().phase == phase);
    if !held.refused {
        assert!(book.blocked(key, &original));
    }
    eprintln!(
        "exit={exit:?} replace_image={replace_image} operation={id} revisions={}->{} answer={answer:?} remount=retained",
        binding.revision, revision
    );
}

#[test]
fn text_edit_keeps_both_images_and_original_across_remount() {
    for exit in [Exit::RefusedBeforeFrame, Exit::LostAnswer, Exit::LateList] {
        exercise(exit, false);
    }
}

#[test]
fn same_name_image_replacement_keeps_both_versions_across_remount() {
    for exit in [Exit::RefusedBeforeFrame, Exit::LostAnswer, Exit::LateList] {
        exercise(exit, true);
    }
}

#[test]
fn closed_inbox_keeps_unknown_original_when_only_second_image_changes() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let b = bridge();
    let mut app = shell(&b);
    let rx = b.test_worker();
    let original = compose(&mut app, &b);
    app.press(SEND).unwrap();
    let (id, key, revision) = {
        let book = b.drafts.lock().unwrap();
        assert_eq!(book.submissions.len(), 1);
        let (id, item) = book.submissions.iter().next().unwrap();
        assert!(item.handoff.as_ref().unwrap().phase == Phase::Submitted);
        assert_eq!(item.draft, original);
        (id.clone(), item.key.clone(), item.revision)
    };
    let current = change(&mut app, &b, &key, &original, true);
    assert!(b.snapshot().send_checks.is_empty());
    drop(rx);
    let mut next = b.test_worker();
    drop(app);
    let mut remount = shell(&b);
    remount.wait_for("label:移除 b.png").unwrap();
    assert_eq!(
        send_check::label(&b.snapshot(), "w", &id, false),
        Some(send_check::unknown(false))
    );
    assert!(drain(&mut next).is_empty());
    let book = b.drafts.lock().unwrap();
    assert_eq!(book.read(&key), Some(current));
    assert_eq!(book.submissions[&id].draft, original);
    assert_eq!(book.submissions[&id].revision, revision);
    assert!(book.blocked(&key, &original));
    eprintln!("closed inbox operation={id} revision={revision} unknown retained");
}

#[test]
fn lost_reader_hides_queued_original_without_releasing_either_editor_version() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let core = QueueOwner::new("w", "main");
    let b = bridge();
    b.update_snapshot(|s| core.mount(s));
    let mut app = shell(&b);
    let mut rx = b.test_worker();
    let original = compose(&mut app, &b);
    app.press_key("Enter").unwrap();
    let cmd = one(&mut rx);
    let (id, src, _) = parts(&cmd);
    let binding = src.binding.as_ref().unwrap();
    let key = &binding.editor.key;
    assert!(send_check::claim(&b, &cmd));
    let answer = commit(
        &core.root,
        &core.registration,
        &core.logical,
        &cmd,
        "turn",
        DeliveryEngineKind::Peer,
        "complete",
        chrono::Utc::now().timestamp_millis(),
    );
    let later = change(&mut app, &b, key, &original, true);
    let target = QueueTargetKey::main_chat("w", &core.logical);
    let req = QueueListRequest {
        workspace_id: "w".into(),
        target_kind: target.target_kind,
        target_id: core.logical.clone(),
    };
    let list = core.list(&req);
    assert_eq!(list.items[0].queue_id, id);
    assert_eq!(list.items[0].attachments.len(), 2);
    b.worker_queues.apply_list_response(list.clone());
    assert_eq!(b.worker_queues.get(&target).queued_count(), Some(1));
    b.update_snapshot(|s| {
        s.access_revisions.remove("w");
    });
    assert!(b.worker_queues.get(&target).items.is_empty());
    b.update_snapshot(|s| core.mount(s));
    assert!(!src.matches(&b.snapshot(), "w"));
    assert!(b.worker_queues.get(&target).items.is_empty());
    // Regranting the very same access revision cannot revive a delayed
    // notification. Only a new, complete scoped list can restore the row.
    let mut push = serde_json::to_value(&list).unwrap();
    push["revision"] = serde_json::json!(1);
    b.worker_queues
        .notification(serde_json::from_value(push).unwrap());
    assert!(b.worker_queues.get(&target).items.is_empty());
    let fresh = core.list(&req);
    assert_eq!(fresh, list);
    b.worker_queues.apply_list_response(fresh);
    assert_eq!(b.worker_queues.get(&target).items, list.items);
    assert_eq!(
        read_queue_answer(
            &core.root,
            "w".into(),
            core.registration.clone(),
            core.logical.clone(),
            id.into(),
            Instant::now() + Duration::from_secs(5)
        )
        .unwrap(),
        Some(answer)
    );
    let book = b.drafts.lock().unwrap();
    assert_eq!(book.read(key).as_ref(), Some(&later));
    assert_eq!(book.submissions[id].draft, original);
    assert_eq!(book.submissions[id].revision, binding.revision);
    assert!(book.blocked(key, &original));
    assert!(drain(&mut rx).is_empty());
}

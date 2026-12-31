//! The real shell and channel, stopping at the same claim as the worker loop.
//! The editor guard tests do not infer delivery. Separate transport and owner
//! fixtures below exercise the confirmed handoff.
use super::*;
use crate::ui::shell::{ShellProps, peer_shell_with_bridge};
use nsh_core::{
    geometry::{Size, px},
    prelude::*,
};
use std::sync::{Arc, Mutex};
use tokio::sync::mpsc::UnboundedReceiver;

static SHELL: Mutex<Option<Arc<RuntimeBridge>>> = Mutex::new(None);
static SERIAL: Mutex<()> = Mutex::new(());
const EDIT: &str = "id:message-editor";
const SEND: &str = "id:composer-send";

#[component]
fn BoundShell() -> impl IntoElement {
    peer_shell_with_bridge(
        ShellProps {
            initial_work_panel_open: false,
            subscribe_bridge: true,
            webview_available_override: Some(false),
            ..Default::default()
        },
        SHELL.lock().unwrap().take().unwrap(),
    )
}

fn bridge() -> Arc<RuntimeBridge> {
    let b = RuntimeBridge::new_isolated();
    b.update_snapshot(|s| {
        s.ready = true;
        s.connected = true;
        s.generation = 1;
        s.locale = "zh-CN".into();
        let mut bot = BotListItem {
            workspace_id: "w".into(),
            bot_id: "bot-w".into(),
            logical_conversation_id: "L".into(),
            ..Default::default()
        };
        bot.profile.registration_id = Some("r".into());
        s.bots.push(bot);
        s.access_revisions.insert("w".into(), 1);
        s.access_policies
            .insert("w".into(), WorkspaceAccessLevel::AskBeforeLocal);
        s.conversations.insert(
            "w".into(),
            ConversationThreadState {
                logical_conversation_id: "L".into(),
                read: reads::Window::ready(),
                ..Default::default()
            },
        );
    });
    b
}

fn shell(b: &Arc<RuntimeBridge>) -> nsh_testing::Headless {
    *SHELL.lock().unwrap() = Some(b.clone());
    let mut config = nsh_engine::EngineConfig::new(nsh_testing::windowed_root::<BoundShell>());
    config.environment.os = nsh_core::platform::Os::MacOs;
    config.environment.reduce_motion = true;
    config.viewport = Size::new(px(1200.), px(820.));
    let mut app = nsh_testing::Headless::start(config).unwrap();
    app.first_render().unwrap();
    app.wait_for(EDIT).unwrap();
    app
}

fn drain(rx: &mut UnboundedReceiver<AppCommand>) -> Vec<AppCommand> {
    let mut sends = Vec::new();
    while let Ok(cmd) = rx.try_recv() {
        if matches!(cmd, AppCommand::SendBotMessage { .. }) {
            sends.push(cmd);
        }
    }
    sends
}

fn one(rx: &mut UnboundedReceiver<AppCommand>) -> AppCommand {
    let mut commands = drain(rx);
    assert_eq!(commands.len(), 1);
    commands.pop().unwrap()
}

fn parts(cmd: &AppCommand) -> (&str, &ClickSource, &str) {
    let AppCommand::SendBotMessage {
        workspace_id,
        input_id,
        source: Some(src),
        text,
        ..
    } = cmd
    else {
        panic!("missing editor command")
    };
    assert_eq!(workspace_id, "w");
    assert_eq!(&src.binding.as_ref().unwrap().operation, input_id);
    (input_id, src, text)
}

fn text_only(cmd: &AppCommand) -> SubmitInputRequest {
    let (id, src, text) = parts(cmd);
    SubmitInputRequest {
        input_id: id.into(),
        workspace_id: src.origin.workspace.clone(),
        text: text.into(),
        surface: "desktop".into(),
        quote_refs: vec![],
        attachments: vec![],
        runtime_override: None,
        answer_to: None,
    }
}

fn body(text: &str) -> Draft {
    Draft {
        text: text.into(),
        ..Default::default()
    }
}

#[test]
fn bind744_shell_enter_button_two_late_preflights_keep_c() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let b = bridge();
    let mut app = shell(&b);
    let mut rx = b.test_worker();
    let key = b.drafts.lock().unwrap().active.clone().unwrap().key;
    app.type_text(EDIT, " A ").unwrap();
    app.wait_for(SEND).unwrap();
    app.press_key("Enter").unwrap();
    let a = one(&mut rx);
    assert_eq!(parts(&a).2, " A ");
    app.press(SEND).unwrap();
    assert!(drain(&mut rx).is_empty(), "double submit");
    app.type_text(EDIT, "B").unwrap();
    app.press(SEND).unwrap();
    let b_cmd = one(&mut rx);
    assert_ne!(parts(&a).0, parts(&b_cmd).0);
    assert_ne!(parts(&a).1.binding, parts(&b_cmd).1.binding);
    assert!(parts(&b_cmd).2.contains('B'));
    app.type_text(EDIT, "C").unwrap();
    let current = b.drafts.lock().unwrap().read(&key).unwrap();
    assert!(current.text.contains('C'));
    b.update_snapshot(|s| {
        s.access_revisions.insert("w".into(), 2);
    });
    for cmd in [&a, &b_cmd] {
        let (id, _, text) = parts(cmd);
        assert!(!send_check::claim(&b, cmd));
        let snapshot = b.snapshot();
        assert!(!snapshot.send_checks.contains_key(id));
        assert!(
            !snapshot.conversations["w"]
                .messages
                .iter()
                .any(|m| m.id == id)
        );
        let book = b.drafts.lock().unwrap();
        assert!(book.submissions[id].handoff.as_ref().unwrap().phase == Phase::Consuming);
        assert_eq!(book.submissions[id].draft, body(text));
        assert!(book.submissions[id].refused);
        assert_eq!(book.read(&key).as_ref(), Some(&current));
    }
    app.press(SEND).unwrap();
    app.wait_for("未发送。请先核对之前的消息，当前草稿未改动。")
        .unwrap();
    assert!(drain(&mut rx).is_empty());
    assert_eq!(
        app.screen().input_text(EDIT).unwrap(),
        Some(current.text.as_str())
    );
    let book = b.drafts.lock().unwrap();
    assert_eq!(book.submissions.len(), 2);
    assert!(book.blocked(&key, &current));
}

#[test]
fn bind744_shell_missing_then_closed_sender_keep_same_edit() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let b = bridge();
    let mut app = shell(&b);
    app.type_text(EDIT, " original ").unwrap();
    app.wait_for(SEND).unwrap();
    for closed in [false, true] {
        if closed {
            drop(b.test_worker());
        }
        b.update_snapshot(|s| s.command_error = None);
        app.press(SEND).unwrap();
        assert_eq!(
            b.snapshot().command_error.as_deref(),
            Some(send_check::unsupported(true))
        );
        assert_eq!(app.screen().input_text(EDIT).unwrap(), Some(" original "));
        assert!(b.snapshot().send_checks.is_empty());
        let book = b.drafts.lock().unwrap();
        assert!(book.submissions.is_empty());
        assert_eq!(
            book.read(&book.active.as_ref().unwrap().key),
            Some(body(" original "))
        );
    }
    let mut rx = b.test_worker();
    app.press(SEND).unwrap();
    let cmd = one(&mut rx);
    assert!(send_check::claim(&b, &cmd));
    assert!(!send_check::claim(&b, &cmd));
}

#[test]
fn bind744_shell_focus_only_then_remount_cannot_clear() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let b = bridge();
    let mut app = shell(&b);
    let mut rx = b.test_worker();
    app.type_text(EDIT, "unchanged").unwrap();
    app.wait_for(SEND).unwrap();
    app.press(SEND).unwrap();
    let cmd = one(&mut rx);
    let (id, source, _) = parts(&cmd);
    assert!(send_check::claim(&b, &cmd));
    // NSH focuses the Input before iterating characters. Leave the draft untouched.
    app.type_text(EDIT, "").unwrap();
    app.press_key("mod+a").unwrap();
    let binding = source.binding.as_ref().unwrap();
    assert_eq!(
        b.drafts.lock().unwrap().revisions[&binding.editor.key],
        binding.revision
    );
    drop(app);
    let mut next = shell(&b);
    let mut book = b.drafts.lock().unwrap();
    assert!(!book.owns(&binding.editor));
    assert_eq!(
        book.receipt(source, id, Some(&text_only(&cmd))),
        Some(false)
    );
    assert!(!book.clear(&binding.editor, &body("unchanged"), source));
    assert_eq!(next.screen().input_text(EDIT).unwrap(), Some("unchanged"));
    let active = book.active.clone().unwrap();
    assert_eq!(active.key, binding.editor.key);
    assert_eq!(book.revisions[&active.key], binding.revision);
    assert!(!book.clear(&active, &body("unchanged"), source));
    assert!(book.blocked(&active.key, &body("unchanged")));
    drop(book);
    next.wait_for(SEND).unwrap();
    next.press(SEND).unwrap();
    assert!(drain(&mut rx).is_empty());
}

fn mounted(b: &RuntimeBridge) -> Editor {
    let mut book = b.drafts.lock().unwrap();
    let key = book.bot("w", "r", Some("L".into()));
    book.mount(&key)
}

fn point(b: &RuntimeBridge, editor: &Editor) -> EditPoint {
    b.edit_point(editor, b.snapshot().capture_input_source("w").unwrap())
        .unwrap()
}

fn edit(b: &RuntimeBridge, editor: &Editor, draft: Draft) {
    let mut book = b.drafts.lock().unwrap();
    assert!(book.owns(editor));
    book.save(editor.key.clone(), draft);
}

fn send(b: &RuntimeBridge, editor: &Editor, id: &str, text: &str) -> AppCommand {
    let mut rx = b.test_worker();
    edit(b, editor, body(text));
    assert!(b.submit_editor(point(b, editor), id.into(), body(text)));
    one(&mut rx)
}

#[test]
fn bind744_no_edit_preflight_then_fresh_success_is_single_use() {
    let b = bridge();
    let e = mounted(&b);
    let first = send(&b, &e, "first", " raw ");
    b.update_snapshot(|s| s.generation += 1);
    assert!(!send_check::claim(&b, &first));
    assert_eq!(b.drafts.lock().unwrap().read(&e.key), Some(body(" raw ")));
    let fresh = send(&b, &e, "fresh", " raw ");
    assert!(send_check::claim(&b, &fresh));
    let (id, src, _) = parts(&fresh);
    let mut book = b.drafts.lock().unwrap();
    assert_eq!(book.receipt(src, id, Some(&text_only(&fresh))), Some(true));
    assert_eq!(book.read(&e.key), Some(body(" raw ")));
    assert!(!book.clear(&e, &body("raw"), src));
    assert!(book.clear(&e, &body(" raw "), src));
    assert!(!book.clear(&e, &body(" raw "), src));
    assert_eq!(book.read(&e.key), None);
}

#[test]
fn bind744_edit_back_ime_and_stale_point_are_not_current() {
    for ime in [false, true] {
        let b = bridge();
        let e = mounted(&b);
        let cmd = send(&b, &e, "a", "same");
        let stale = point(&b, &e);
        assert!(send_check::claim(&b, &cmd));
        if ime {
            let mut book = b.drafts.lock().unwrap();
            book.composition(&e, true);
            book.composition(&e, false);
        } else {
            edit(&b, &e, body("different"));
            edit(&b, &e, body("same"));
        }
        let (id, src, _) = parts(&cmd);
        assert_eq!(
            b.drafts
                .lock()
                .unwrap()
                .receipt(src, id, Some(&text_only(&cmd))),
            Some(false)
        );
        assert!(!b.submit_editor(stale, "stale".into(), body("same")));
        let mut book = b.drafts.lock().unwrap();
        assert!(!book.clear(&e, &body("same"), src));
        assert!(book.blocked(&e.key, &body("same")));
        drop(book);
        assert_eq!(b.drafts.lock().unwrap().read(&e.key), Some(body("same")));
    }
}

#[test]
fn bind744_revocation_aba_sibling_and_first_real_target() {
    let b = bridge();
    let provisional = {
        let mut book = b.drafts.lock().unwrap();
        let key = book.bot("w", "r", None);
        book.mount(&key)
    };
    edit(&b, &provisional, body("provisional"));
    let old = point(&b, &provisional);
    b.update_snapshot(|s| {
        s.access_revisions.remove("w");
    });
    assert!(b.snapshot().capture_input_source("w").is_none());
    b.update_snapshot(|s| {
        s.access_revisions.insert("w".into(), 1);
    });
    assert!(!b.unchanged(&old, false));
    let before = point(&b, &provisional);
    b.update_snapshot(|s| s.bots[0].logical_conversation_id = "other".into());
    let sibling = b.snapshot().capture_input_source("w").unwrap();
    assert!(b.edit_point(&provisional, sibling).is_none());
    b.update_snapshot(|s| s.bots[0].logical_conversation_id = "L".into());
    assert!(!b.submit_editor(before, "stale".into(), body("provisional")));
    let mut rx = b.test_worker();
    assert!(b.submit_editor(point(&b, &provisional), "fresh".into(), body("provisional")));
    assert!(send_check::claim(&b, &one(&mut rx)));
}

#[test]
fn bind744_unknown_and_queued_do_not_supply_clearance() {
    let b = bridge();
    let e = mounted(&b);
    let a = send(&b, &e, "unknown", "first");
    assert!(send_check::claim(&b, &a));
    for id in [None, Some("other"), Some("unknown")] {
        let reply = crate::rpc::SubmitInputResponse {
            input_id: id.map(str::to_owned),
            code: Some("INVALID_INPUT".into()),
            ..Default::default()
        };
        assert_eq!(send_check::accepted(&reply, "unknown"), None);
    }
    let next = send(&b, &e, "queue", "next");
    assert!(send_check::claim(&b, &next));
    let (id, src, _) = parts(&next);
    let reply = crate::rpc::SubmitInputResponse {
        ok: true,
        input_id: Some(id.into()),
        status: Some("queued_for_next_turn".into()),
        ..Default::default()
    };
    assert_eq!(send_check::accepted(&reply, id), Some(true));
    let mut book = b.drafts.lock().unwrap();
    assert_eq!(book.receipt(src, id, None), Some(false));
    assert_eq!(book.receipt(src, id, Some(&text_only(&next))), None);
    assert!(book.blocked(&e.key, &body("third")));
    assert!(!book.clear(&e, &body("next"), src));
    assert_eq!(book.submissions["unknown"].draft, body("first"));
}

fn file(id: &str, text: &str) -> ComposerAttachmentPayload {
    ComposerAttachmentPayload {
        id: id.into(),
        name: "same.txt".into(),
        kind: AttachmentKind::Text,
        mime_type: "text/plain".into(),
        text: Some(text.into()),
        size_bytes: peer_contract::AttachmentByteSize(Some(1)),
        ..Default::default()
    }
}

#[test]
fn bind744_consumer_checks_order_bytes_quote_and_command_identity() {
    let b = bridge();
    let e = mounted(&b);
    let mut d = body("  original  ");
    d.files = vec![file("one", "a"), file("two", "b")];
    edit(&b, &e, d.clone());
    let q = QuoteReference {
        message_id: "q".into(),
        excerpt: "original".into(),
        ..Default::default()
    };
    assert!(b.select_quote(point(&b, &e), &q));
    d.quote = Some(q);
    let mut rx = b.test_worker();
    assert!(b.submit_editor(point(&b, &e), "quoted".into(), d.clone()));
    let actual = one(&mut rx);
    for change in 0..5 {
        let mut wrong = actual.clone();
        let AppCommand::SendBotMessage {
            quote,
            attachments,
            text,
            input_id,
            ..
        } = &mut wrong
        else {
            unreachable!()
        };
        match change {
            0 => attachments.swap(0, 1),
            1 => attachments[0].text = Some("z".into()),
            2 => quote.as_mut().unwrap().excerpt.clear(),
            3 => *text = text.trim().into(),
            _ => *input_id = "other".into(),
        }
        assert!(!send_check::claim(&b, &wrong));
    }
    assert!(send_check::claim(&b, &actual));
    d.files.swap(0, 1);
    edit(&b, &e, d.clone());
    let mut book = b.drafts.lock().unwrap();
    assert_eq!(
        book.receipt(parts(&actual).1, "quoted", Some(&text_only(&actual))),
        Some(false)
    );
    assert_eq!(book.read(&e.key), Some(d));
}

#[test]
fn bind744_stage_occurrence_survives_typing_not_removal_and_reselection() {
    let b = bridge();
    let e = mounted(&b);
    let raw = ComposerAttachmentPayload {
        id: "one".into(),
        name: "same.bin".into(),
        kind: AttachmentKind::File,
        size_bytes: peer_contract::AttachmentByteSize(Some(1)),
        local_path: Some("selection".into()),
        ..Default::default()
    };
    let add = || {
        b.append_files(point(&b, &e), &[], std::slice::from_ref(&raw))
            .unwrap()
            .pop()
            .unwrap()
            .unwrap()
    };
    let old = add();
    edit(&b, &e, body("changed"));
    let current = add();
    let mut typed = body("later text");
    typed.files.push(raw.clone());
    edit(&b, &e, typed.clone());
    let mut staged = raw.clone();
    staged.local_path = None;
    staged.draft_blob_digest = Some("a".repeat(64));
    let mut book = b.drafts.lock().unwrap();
    assert!(!book.staged(&current, &typed.files, &staged));
    staged.blob_digest = Some("b".repeat(64));
    assert!(!book.staged(&old, &typed.files, &staged));
    assert!(book.staged(&current, &typed.files, &staged));
    assert!(!book.staged(&current, &typed.files, &staged));
    typed.files[0] = staged;
    assert_eq!(book.read(&e.key), Some(typed.clone()));
    drop(book);
    b.update_snapshot(|s| {
        s.access_revisions.insert("w".into(), 2);
    });
    assert!(!b.submit_editor(point(&b, &e), "borrowed".into(), typed));
}

#[test]
fn bind744_first_rejected_before_second_and_then_full() {
    let b = bridge();
    let e = mounted(&b);
    for (id, original, later) in [("a", "A", "B"), ("b", "B", "C")] {
        let command = send(&b, &e, id, original);
        edit(&b, &e, body(later));
        b.update_snapshot(|s| s.edits.source.attachment += 1);
        assert!(!send_check::claim(&b, &command));
        let book = b.drafts.lock().unwrap();
        assert!(book.submissions[id].refused);
        assert!(book.submissions[id].handoff.as_ref().unwrap().phase == Phase::Consuming);
        assert_eq!(book.submissions[id].draft, body(original));
        assert_eq!(book.read(&e.key), Some(body(later)));
    }
    let mut rx = b.test_worker();
    assert!(!b.submit_editor(point(&b, &e), "c".into(), body("C")));
    assert!(drain(&mut rx).is_empty());
    let book = b.drafts.lock().unwrap();
    assert_eq!(book.submissions.len(), 2);
    assert_eq!(book.submissions["a"].draft, body("A"));
    assert_eq!(book.submissions["b"].draft, body("B"));
    assert_eq!(book.read(&e.key), Some(body("C")));
}

#[test]
fn bind744_missing_sender_replay_cannot_withdraw_submitted_command() {
    let b = bridge();
    let e = mounted(&b);
    let cmd = send(&b, &e, "original", "kept");
    *b.worker_tx.lock().unwrap() = None;
    b.send_worker_command(cmd.clone());
    assert!(send_check::claim(&b, &cmd));
    b.send_worker_command(cmd.clone());
    let mut book = b.drafts.lock().unwrap();
    assert!(!book.settle("original", false));
    assert!(book.awaiting_bot("w", "original"));
    assert_eq!(book.read(&e.key), Some(body("kept")));
    assert_eq!(
        book.receipt(parts(&cmd).1, "original", Some(&text_only(&cmd))),
        Some(true)
    );
}

#[test]
fn bind744_unmounted_stage_and_callback_have_no_successor_right() {
    let b = bridge();
    let e = mounted(&b);
    let raw = ComposerAttachmentPayload {
        id: "original".into(),
        local_path: Some("path".into()),
        kind: AttachmentKind::File,
        ..Default::default()
    };
    let stage = b
        .append_files(point(&b, &e), &[], &[raw])
        .unwrap()
        .pop()
        .unwrap()
        .unwrap();
    let stale = point(&b, &e);
    let mut book = b.drafts.lock().unwrap();
    assert!(book.pending(&stage));
    book.unmount(&e);
    assert!(!book.pending(&stage));
    let next = book.mount(&e.key);
    let revision = book.revisions[&next.key];
    book.change(&e);
    book.unmount(&e);
    assert!(book.owns(&next));
    assert_eq!(book.revisions[&next.key], revision);
    assert_eq!(book.read(&next.key).unwrap().files, vec![stage.original]);
    drop(book);
    assert!(!b.unchanged(&stale, false));
}

#[test]
fn bind744_stale_layout_must_not_resolve_a_provisional_editor() {
    let b = bridge();
    let bot = b.snapshot().bots[0].clone();
    let provisional = b.drafts.lock().unwrap().bot("w", "r", None);
    b.drafts
        .lock()
        .unwrap()
        .save(provisional.clone(), body("first"));
    let mut stale = bot.clone();
    stale.logical_conversation_id = "other".into();
    let sibling = b.layout_key(&stale, Some("other".into())).unwrap();
    assert_ne!(sibling, provisional);
    assert_eq!(b.drafts.lock().unwrap().read(&sibling), None);
    assert_eq!(
        b.layout_key(&bot, Some("L".into())),
        Some(provisional.clone())
    );
    assert_eq!(
        b.drafts.lock().unwrap().read(&provisional),
        Some(body("first"))
    );
    assert_ne!(b.layout_key(&bot, None), Some(provisional));
}

#[test]
fn proof744_receipt_before_remount_does_not_rearm_unchanged_row() {
    let b = bridge();
    let e = mounted(&b);
    let cmd = send(&b, &e, "a", " same ");
    assert!(send_check::claim(&b, &cmd));
    let (id, src, _) = parts(&cmd);
    let mut book = b.drafts.lock().unwrap();
    assert_eq!(book.receipt(src, id, Some(&text_only(&cmd))), Some(true));
    assert!(book.blocked(&e.key, &body(" same ")));
    book.unmount(&e);
    let next = book.mount(&e.key);
    assert!(book.owns(&next));
    assert!(!book.clear(&e, &body(" same "), src));
    assert_eq!(book.read(&next.key), Some(body(" same ")));
    assert!(book.blocked(&next.key, &body(" same ")));
    assert!(!book.clear(&next, &body(" same "), src));
    drop(book);
    let mut rx = b.test_worker();
    assert!(!b.submit_editor(point(&b, &next), "repeat".into(), body(" same ")));
    b.send_worker_command(cmd.clone());
    assert!(drain(&mut rx).is_empty());
}

#[test]
fn proof744_unrelated_text_cannot_replace_binary_slot() {
    let b = bridge();
    let e = mounted(&b);
    let raw = ComposerAttachmentPayload {
        id: "one".into(),
        name: "one.bin".into(),
        kind: AttachmentKind::File,
        mime_type: "application/octet-stream".into(),
        size_bytes: peer_contract::AttachmentByteSize(Some(1)),
        local_path: Some("/fixture/one.bin".into()),
        ..Default::default()
    };
    let stage = b
        .append_files(point(&b, &e), &[], std::slice::from_ref(&raw))
        .unwrap()
        .pop()
        .unwrap()
        .unwrap();
    let mut other = file("one", "z");
    other.draft_blob_digest = Some("a".repeat(64));
    let mut book = b.drafts.lock().unwrap();
    assert!(book.pending(&stage));
    assert!(!book.staged(&stage, std::slice::from_ref(&raw), &other));
    assert_eq!(book.read(&e.key).unwrap().files, vec![raw]);
}

#[test]
fn proof744_closed_after_enqueue_needs_reconciliation() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let b = bridge();
    let mut app = shell(&b);
    let rx = b.test_worker();
    assert!(rx.is_empty());
    app.type_text(EDIT, "A").unwrap();
    app.wait_for(SEND).unwrap();
    app.press(SEND).unwrap();
    // Prediction cancellation shares this lane. Count submissions and
    // checks, leaving the actual command in the inbox until Drop.
    assert!(!rx.is_empty());
    assert!(b.snapshot().send_checks.is_empty());
    let id = {
        let book = b.drafts.lock().unwrap();
        assert_eq!(book.submissions.len(), 1);
        let (id, item) = book.submissions.iter().next().unwrap();
        assert!(item.handoff.as_ref().unwrap().phase == Phase::Submitted);
        assert!(!item.refused);
        id.clone()
    };
    drop(rx);
    let mut next = b.test_worker();
    app.press(SEND).unwrap();
    assert!(drain(&mut next).is_empty());
    assert_eq!(app.screen().input_text(EDIT).unwrap(), Some("A"));
    let s = b.snapshot();
    assert!(s.send_checks.contains_key(&id));
    assert_eq!(s.send_checks.len(), 1);
    assert_eq!(
        send_check::label(&s, "w", &id, false),
        Some(send_check::unknown(false))
    );
    assert!(b.drafts.lock().unwrap().awaiting_bot("w", &id));
}

#[test]
fn proof744_unclaimed_command_keeps_original_scope_after_switch() {
    let b = bridge();
    let e = mounted(&b);
    let rx = b.test_worker();
    edit(&b, &e, body("before"));
    let original = b.snapshot();
    let query = send_check::identity(&original, "w", "one").unwrap();
    assert!(b.submit_editor(point(&b, &e), "one".into(), body("before")));
    assert_eq!(rx.len(), 1);
    b.update_snapshot(|s| s.bots[0].logical_conversation_id = "sibling".into());
    drop(rx);
    let now = b.snapshot();
    assert_ne!(send_check::identity(&now, "w", "one"), Some(query.clone()));
    assert!(now.send_checks["one"].tracks(&query));
    assert!(b.drafts.lock().unwrap().awaiting_bot("w", "one"));
}

#[test]
fn proof744_ime_command_preserves_text() {
    assert_ime_send(
        Some("你好"),
        "你好",
        "，验证 IME 护栏",
        "你好，验证 IME 护栏",
    );
}

#[test]
fn proof744_ime_return_can_commit_raw_pinyin() {
    assert_ime_send(None, "nihao", "，验证 IME 护栏", "nihao，验证 IME 护栏");
}

#[test]
fn proof744_ime_cancel_discards_only_preedit() {
    assert_ime_send(Some(""), "", "你好，验证 IME 护栏", "你好，验证 IME 护栏");
}

fn assert_ime_send(candidate: Option<&str>, committed: &str, typed: &str, expected: &str) {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let b = bridge();
    let mut app = shell(&b);
    let mut rx = b.test_worker();
    app.compose(EDIT, "nihao").unwrap();
    // Return commits the current marked text. An empty update cancels composition.
    if let Some(selection) = candidate {
        app.compose(EDIT, selection).unwrap();
    }
    if candidate != Some("") {
        app.submit(EDIT).unwrap();
    }
    assert!(drain(&mut rx).is_empty());
    assert!(b.drafts.lock().unwrap().submissions.is_empty());
    assert_eq!(app.screen().input_text(EDIT).unwrap(), Some(committed));
    std::thread::sleep(std::time::Duration::from_millis(80));
    app.type_text(EDIT, typed).unwrap();
    app.submit(EDIT).unwrap();
    let command = one(&mut rx);
    assert_eq!(parts(&command).2, expected);
    assert!(send_check::claim(&b, &command));
    assert!(!send_check::claim(&b, &command));
    assert!(drain(&mut rx).is_empty());
}

#[test]
fn proof744_edited_after_receipt_can_start_new_intent() {
    let b = bridge();
    let e = mounted(&b);
    let command = send(&b, &e, "one", " raw ");
    assert!(send_check::claim(&b, &command));
    let (id, source, _) = parts(&command);
    let mut book = b.drafts.lock().unwrap();
    assert_eq!(
        book.receipt(source, id, Some(&text_only(&command))),
        Some(true)
    );
    book.composition(&e, true);
    assert!(!book.clear(&e, &body(" raw "), source));
    book.composition(&e, false);
    assert!(book.blocked(&e.key, &body(" raw ")));
    drop(book);
    let mut rx = b.test_worker();
    edit(&b, &e, body(" "));
    assert!(!b.submit_editor(point(&b, &e), "space".into(), body(" ")));
    assert!(!b.unchanged(&point(&b, &e), true));
    edit(&b, &e, body(" raw "));
    assert!(!b.drafts.lock().unwrap().clear(&e, &body(" raw "), source));
    assert!(b.submit_editor(point(&b, &e), "two".into(), body(" raw ")));
    let next = one(&mut rx);
    assert_eq!(parts(&next).0, "two");
    assert_ne!(parts(&next).1.binding, source.binding);
    assert!(send_check::claim(&b, &next));
}

#[test]
fn proof744_partial_positive_retains_each_original() {
    for kind in ["unread", "quote", "inline"] {
        let b = bridge();
        let e = mounted(&b);
        let mut d = body(" raw ");
        if kind == "inline" {
            d.files.push(file("x", "A"));
        }
        edit(&b, &e, d.clone());
        if kind == "quote" {
            let q = QuoteReference {
                message_id: "q".into(),
                excerpt: " text ".into(),
                ..Default::default()
            };
            assert!(b.select_quote(point(&b, &e), &q));
            assert!(b.selected_quote(&point(&b, &e), &q));
            d.quote = Some(q);
        }
        let mut rx = b.test_worker();
        assert!(b.submit_editor(point(&b, &e), "one".into(), d.clone()));
        let cmd = one(&mut rx);
        assert!(send_check::claim(&b, &cmd));
        let (id, source, _) = parts(&cmd);
        let mut book = b.drafts.lock().unwrap();
        assert_eq!(
            book.receipt(source, id, (kind != "unread").then_some(&text_only(&cmd))),
            Some(false)
        );
        assert!(book.submissions[id].handoff.as_ref().unwrap().phase == Phase::Retained);
        assert!(!book.clear(&e, &d, source));
        assert_eq!(book.receipt(source, id, Some(&text_only(&cmd))), None);
        assert!(book.blocked(&e.key, &d));
        assert_eq!(book.read(&e.key), Some(d));
    }
}

#[test]
fn proof744_revoked_shell_masks_then_rebinds_without_replay() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let b = bridge();
    let mut app = shell(&b);
    let mut rx = b.test_worker();
    app.type_text(EDIT, "sensitive").unwrap();
    app.wait_for(SEND).unwrap();
    let editor = b.drafts.lock().unwrap().active.clone().unwrap();
    let stale = point(&b, &editor);
    let generation = b.snapshot().generation;
    b.update_snapshot(|s| {
        s.access_revisions.remove("w");
    });
    app.wait_for_gone(SEND, std::time::Duration::from_secs(2))
        .unwrap();
    assert!(
        app.screen()
            .layout(EDIT)
            .unwrap()
            .is_none_or(|field| field.hidden)
    );
    assert_eq!(
        b.drafts.lock().unwrap().read(&editor.key),
        Some(body("sensitive"))
    );
    b.update_snapshot(|s| {
        s.access_revisions.insert("w".into(), 1);
    });
    app.wait_for(SEND).unwrap();
    assert_eq!(b.snapshot().generation, generation);
    assert_eq!(app.screen().input_text(EDIT).unwrap(), Some("sensitive"));
    assert!(!b.submit_editor(stale, "old".into(), body("sensitive")));
    assert!(drain(&mut rx).is_empty());
    app.press(SEND).unwrap();
    let cmd = one(&mut rx);
    assert_eq!(parts(&cmd).2, "sensitive");
    assert!(send_check::claim(&b, &cmd));
}

mod pending_quote;
mod queue_custody;

#[cfg(any(feature = "local-daily", feature = "local-acceptance"))]
#[tokio::test]
async fn direct_image_receipt_clears_only_the_complete_submitted_version() {
    use base64::{Engine, engine::general_purpose::STANDARD};
    use sha2::{Digest, Sha256};
    let bytes = vec![0xa5u8; 309_141];
    let url = format!("data:image/png;base64,{}", STANDARD.encode(&bytes));
    let digest = format!("{:x}", Sha256::digest(&bytes));
    let file = ComposerAttachmentPayload {
        id: "upload".into(),
        kind: AttachmentKind::Image,
        mime_type: "image/png".into(),
        data_url: Some(url.clone()),
        name: "image.png".into(),
        size_bytes: peer_contract::AttachmentByteSize(Some(bytes.len() as u64)),
        ..Default::default()
    };
    for mode in [
        "blob",
        "inline",
        "not-found",
        "changed",
        "bad-size",
        "wrong-digest",
        "new-text",
        "new-image",
        "ime",
        "reordered",
        "other-target",
        "quote",
        "duplicate",
        "missing",
    ] {
        let b = bridge();
        let e = mounted(&b);
        let mut d = body(" 这些消息你看得到吗 ");
        d.files = vec![
            file.clone(),
            ComposerAttachmentPayload {
                id: "other".into(),
                ..file.clone()
            },
        ];
        edit(&b, &e, d.clone());
        let mut rx = b.test_worker();
        assert!(b.submit_editor(point(&b, &e), "input".into(), d.clone()));
        let cmd = one(&mut rx);
        assert!(send_check::claim(&b, &cmd));
        let (id, src, _) = parts(&cmd);
        let input = SubmitInputRequest {
            input_id: id.into(),
            workspace_id: "w".into(),
            text: d.text.clone(),
            surface: "desktop".into(),
            attachments: d.files.clone(),
            quote_refs: vec![],
            runtime_override: None,
            answer_to: None,
        };
        let mut row = ConversationMessage {
            id: "evt".into(),
            input_id: Some(id.into()),
            content: d.text.clone(),
            role: ConversationRole::User,
            attachments: d.files.clone(),
            ..Default::default()
        };
        let first = &mut row.attachments[0];
        if mode != "inline" {
            first.data_url = None;
            first.blob_digest = Some(digest.clone());
        }
        let mut live = d.clone();
        match mode {
            "bad-size" => first.size_bytes = peer_contract::AttachmentByteSize(Some(123)),
            "wrong-digest" => first.blob_digest = Some("f".repeat(64)),
            "quote" => row.quote = Some(Default::default()),
            "new-text" => live.text.push('!'),
            "new-image" => live.files[0].id = "replacement".into(),
            "reordered" => row.attachments.reverse(),
            "missing" => row.attachments.clear(),
            _ => {}
        }
        let mut page = ReadConversationResponse {
            ok: true,
            logical_conversation_id: Some(if mode == "other-target" { "L2" } else { "L" }.into()),
            messages: vec![row],
            ..Default::default()
        };
        if mode == "duplicate" {
            page.messages.push(page.messages[0].clone());
        }
        if live != d {
            edit(&b, &e, live.clone())
        }
        let ok = send_check::original::verified(&page, "L", &input, |_, _| async {
            match mode {
                "not-found" => None,
                "changed" => Some(format!(
                    "data:image/png;base64,{}",
                    STANDARD.encode(vec![0x5au8; bytes.len()])
                )),
                _ => Some(url.clone()),
            }
        })
        .await;
        assert_eq!(
            ok,
            matches!(mode, "inline" | "blob" | "new-text" | "new-image" | "ime"),
            "{mode}"
        );
        let mut book = b.drafts.lock().unwrap();
        if mode == "ime" {
            book.composition(&e, true)
        }
        let accepted = book.receipt(src, id, ok.then_some(&input)).unwrap();
        let clear = accepted && book.clear(&e, &live, src);
        assert_eq!(clear, matches!(mode, "inline" | "blob"), "{mode}");
        assert_eq!(
            book.read(&e.key).unwrap_or_default(),
            if clear { Draft::default() } else { live },
            "{mode}"
        );
        assert!(!book.clear(&e, &d, src));
        assert!(drain(&mut rx).is_empty());
    }
}

mod accepted_image;

#[tokio::test]
async fn direct_quote_acknowledges_only_the_full_original() {
    let mut request = SubmitInputRequest {
        input_id: "submitted".into(),
        text: " original ".into(),
        quote_refs: vec!["parent".into(), "quoted text".into()],
        workspace_id: "w".into(),
        surface: "desktop".into(),
        attachments: vec![],
        runtime_override: None,
        answer_to: None,
    };
    let mut page = ReadConversationResponse {
        ok: true,
        logical_conversation_id: Some("L".into()),
        messages: vec![ConversationMessage {
            id: "evt".into(),
            input_id: Some(request.input_id.clone()),
            role: ConversationRole::User,
            content: request.text.clone(),
            quote: Some(QuoteReference {
                message_id: "parent".into(),
                excerpt: "quoted text".into(),
                sender_name: String::new(),
            }),
            ..Default::default()
        }],
        ..Default::default()
    };
    for (refs, expected) in [
        (vec!["parent", "quoted text"], true),
        (vec!["other", "quoted text"], false),
        (vec!["parent", "different"], false),
        (vec!["parent", "quoted text", "another"], false),
        (vec![], false),
    ] {
        request.quote_refs = refs.into_iter().map(str::to_owned).collect();
        assert_eq!(
            send_check::original::verified(&page, "L", &request, |_, _| async { None }).await,
            expected
        );
    }
    page.messages[0].quote = None;
    request.quote_refs = vec!["parent".into(), "quoted text".into()];
    assert!(!send_check::original::verified(&page, "L", &request, |_, _| async { None }).await);
}

#[test]
fn direct_quote_only_retires_unchanged_revision_and_same_reference() {
    for mode in [
        "same",
        "new-text",
        "new-quote",
        "ime",
        "wrong-id",
        "wrong-text",
        "wrong-quote",
    ] {
        let b = bridge();
        let e = mounted(&b);
        let mut d = body(" original ");
        edit(&b, &e, d.clone());
        let q = QuoteReference {
            message_id: "parent".into(),
            excerpt: "quoted text".into(),
            sender_name: "Me".into(),
        };
        assert!(b.select_quote(point(&b, &e), &q));
        d.quote = Some(q);
        let mut rx = b.test_worker();
        assert!(b.submit_editor(point(&b, &e), "submission".into(), d.clone()));
        let cmd = one(&mut rx);
        assert!(send_check::claim(&b, &cmd));
        let (id, src, _) = parts(&cmd);
        let mut request = text_only(&cmd);
        request.quote_refs = vec!["parent".into(), "quoted text".into()];
        match mode {
            "new-text" => {
                d.text.push('!');
                edit(&b, &e, d.clone());
            }
            "new-quote" => {
                let new = QuoteReference {
                    message_id: "other".into(),
                    ..d.quote.clone().unwrap()
                };
                assert!(b.select_quote(point(&b, &e), &new));
                d.quote = Some(new);
            }
            "ime" => b.drafts.lock().unwrap().composition(&e, true),
            "wrong-id" => request.input_id = "unrelated".into(),
            "wrong-text" => request.text = "other".into(),
            "wrong-quote" => request.quote_refs[0] = "other".into(),
            _ => {}
        }
        let mut book = b.drafts.lock().unwrap();
        let clear = book.receipt(src, id, Some(&request)).unwrap() && book.clear(&e, &d, src);
        assert_eq!(clear, mode == "same", "{mode}");
        assert_eq!(
            book.read(&e.key).unwrap_or_default(),
            if clear { Draft::default() } else { d },
            "{mode}"
        );
    }
}

#[test]
fn selected_folders_stage_in_reverse_after_removing_an_earlier_chip_and_send_once() {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();
    let (rpc, _wire) = rt.block_on(crate::state::worker_queue::stop_regression::view_reader(
        true,
        &[],
    ));
    let _context = rt.enter();
    let b = bridge();
    b.attach_reader(&rpc);
    b.update_snapshot(|s| s.edits.source = crate::state_wave4::edits::Source::of(&rpc, s));
    let e = mounted(&b);
    let mut rx = b.test_worker();
    let pick = |id: &str| ComposerAttachmentPayload {
        id: id.into(),
        kind: AttachmentKind::Folder,
        mime_type: "inode/directory".into(),
        name: "actorcore".into(),
        size_bytes: peer_contract::AttachmentByteSize(Some(0)),
        local_path: Some(format!("/{id}/actorcore")),
        ..Default::default()
    };
    let selected = vec![pick("old"), pick("one"), pick("two")];
    let stages = b.append_files(point(&b, &e), &[], &selected).unwrap();
    assert!(stages.iter().all(Option::is_some));
    let mut d = body("你看看呢？");
    d.files = selected[1..].to_vec();
    edit(&b, &e, d.clone());
    assert!(!b.submit_editor(point(&b, &e), "pending".into(), d.clone()));
    assert!(drain(&mut rx).is_empty());
    {
        let mut book = b.drafts.lock().unwrap();
        assert!(!book.pending(stages[0].as_ref().unwrap()));
        for i in [1, 0] {
            let mut staged = d.files[i].clone();
            staged.local_path = None;
            staged.blob_digest = Some(["a", "b"][i].repeat(64));
            let stage = stages[i + 1].as_ref().unwrap();
            assert!(!book.staged(stage, &d.files, &staged));
            staged.draft_blob_digest = Some(["c", "d"][i].repeat(64));
            assert!(book.staged(stage, &d.files, &staged));
            assert!(!book.pending(stage));
            d.files[i] = staged;
        }
    }
    assert!(!needs_staging(&d.files));
    assert!(b.submit_editor(point(&b, &e), "chosen".into(), d.clone()));
    let command = one(&mut rx);
    let AppCommand::SendBotMessage { attachments, .. } = &command else {
        unreachable!()
    };
    assert_eq!(attachments, &d.files);
    assert!(send_check::claim(&b, &command));
    let mut input = text_only(&command);
    input.attachments = attachments.clone();
    let mut book = b.drafts.lock().unwrap();
    assert_eq!(
        book.receipt(parts(&command).1, "chosen", Some(&input)),
        Some(true)
    );
    drop(book);
    assert!(b.clear_editor(&e, &d));
    assert!(b.drafts.lock().unwrap().read(&e.key).is_none());
    assert!(!b.clear_editor(&e, &d));
}

mod selected_folders;

#[test]
fn bot_access_menu_explains_existing_tasks_without_granting_or_editing() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let b = bridge();
    let mut app = shell(&b);
    let mut inbox = b.test_worker();
    app.type_text(EDIT, "未发送的草稿").unwrap();
    app.press("label:每次询问").unwrap();
    app.wait(std::time::Duration::from_millis(50)).unwrap();
    let items = app.menu().unwrap();
    assert_eq!(items.iter().filter(|r| !r.disabled).count(), 4);
    assert!(
        items
            .iter()
            .any(|r| r.label.contains("已派发的任务保留原授权") && r.disabled)
    );
    assert!(
        items
            .iter()
            .any(|r| r.label.starts_with("完全访问") && r.label.contains("凭据"))
    );
    app.close_menu().unwrap();
    assert!(drain(&mut inbox).is_empty());
    app.press(SEND).unwrap();
    assert_eq!(parts(&one(&mut inbox)).2, "未发送的草稿");
}

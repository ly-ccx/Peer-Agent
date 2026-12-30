use super::*;
use crate::rpc::{BotListItem, MatterDetailSnapshot, MatterRunItem, WorkspaceAccessLevel};

fn source(task: bool) -> (RuntimeSnapshot, Target, Draft) {
    let mut s = RuntimeSnapshot {
        connected: true,
        generation: 7,
        ..Default::default()
    };
    let mut bot = BotListItem {
        workspace_id: "w".into(),
        ..Default::default()
    };
    bot.profile.registration_id = Some("registration".into());
    let mut target = Target {
        workspace: "w".into(),
        session: "session".into(),
        epoch: 4,
        task: None,
    };
    if task {
        let run = MatterRunItem {
            run_id: "run".into(),
            session_id: "session".into(),
            follow_up_epoch: 4,
            state: "running".into(),
            ..Default::default()
        };
        s.matter_details.insert(
            "m".into(),
            MatterDetailSnapshot {
                workspace_id: "w".into(),
                matter_id: "m".into(),
                status: "in_progress".into(),
                runs: vec![run],
                ..Default::default()
            },
        );
        target.task = Some(("m".into(), "run".into()));
    } else {
        bot.active_workers
            .push(peer_contract::common::ActiveWorkerRow {
                session_id: "session".into(),
                is_standalone: true,
                follow_up_epoch: 4,
                ..Default::default()
            });
    }
    s.bots.push(bot);
    s.access_revisions.insert("w".into(), 1);
    s.access_policies
        .insert("w".into(), WorkspaceAccessLevel::AskBeforeLocal);
    let mut draft = Draft {
        mode: Mode::Worker,
        expanded: true,
        text: "  exact  ".into(),
        ..Default::default()
    };
    draft.mount();
    (s, target, draft)
}

#[test]
fn bind744_worker_original_target_edit_back_and_late_refusal() {
    for task in [true, false] {
        let (s, mut target, mut draft) = source(task);
        let instance = draft.instance;
        target.epoch += 1;
        assert!(
            draft
                .reserve_worker(instance, &target, &s, "bad".into(), true)
                .is_none()
        );
        target.epoch -= 1;
        let original = draft
            .reserve_worker(instance, &target, &s, "first".into(), true)
            .unwrap();
        assert_eq!(
            original.request.target_id,
            if task { "run" } else { "session" }
        );
        assert_eq!(original.request.text, "  exact  ");
        assert!(original.request.attachments.is_empty());
        assert_eq!(original.request.expected_epoch, Some(4));
        assert!(
            draft
                .reserve_worker(instance, &target, &s, "double".into(), true)
                .is_none()
        );
        draft.edit("edited".into());
        draft.edit("  exact  ".into());
        draft.worker_reply(&original, &WorkerReply::Unsupported, true);
        assert!(draft.status.is_empty() && draft.op.is_empty());
        assert_eq!(draft.originals.len(), 1);
        draft.edit("second".into());
        let next = draft
            .reserve_worker(instance, &target, &s, "next".into(), true)
            .unwrap();
        draft.worker_reply(&original, &WorkerReply::Unknown, true);
        assert!(draft.pending);
        assert_eq!(draft.op, "next");
        draft.worker_reply(&next, &WorkerReply::Unsupported, true);
        assert_eq!(draft.text, "second");
        assert_eq!(draft.originals.len(), 1);
        assert!(Arc::ptr_eq(&draft.originals[0], &original));
    }
}

#[test]
fn bind744_worker_remount_mode_and_unknown_leave_original() {
    for task in [true, false] {
        let (s, target, mut draft) = source(task);
        let instance = draft.instance;
        let original = draft
            .reserve_worker(instance, &target, &s, "first".into(), false)
            .unwrap();
        let mut unchanged = draft.clone();
        unchanged.worker_reply(&original, &WorkerReply::Unknown, false);
        assert_eq!(unchanged.op, "first");
        assert_eq!(unchanged.originals.len(), 1);
        assert_eq!(unchanged.text, "  exact  ");
        draft.mode = Mode::Note;
        draft.worker_reply(&original, &WorkerReply::Unsupported, false);
        assert_eq!(draft.mode, Mode::Note);
        assert_eq!(draft.op, "first");
        draft.mode = Mode::Worker;
        draft.mount();
        draft.worker_reply(&original, &WorkerReply::Unsupported, false);
        assert_eq!(draft.text, "  exact  ");
        assert_eq!(draft.originals.len(), 1);
        assert_eq!(draft.op, "first");
    }
}

#[cfg(feature = "local-acceptance")]
#[test]
fn worker_reserves_ordered_inline_original_and_retains_it_after_replacement() {
    use crate::ui::composer::attachments::attachments_from_paste;

    let image = |red| {
        let mut ev = nsh_core::PasteEvent::new("");
        ev.files.push(nsh_core::PastedFile::new(
            "same.png",
            "image/png",
            nsh_core::image::rgba_png(1, 1, &[red, 7, 23, 255]),
        ));
        attachments_from_paste(&ev, "worker").0.remove(0)
    };
    for task in [true, false] {
        let (s, target, mut draft) = source(task);
        let instance = draft.instance;
        draft.edit(String::new());
        let (a, b, c) = (image(1), image(2), image(3));
        let mut incomplete = b.clone();
        incomplete.size_bytes.0 = Some(1);
        assert!(!draft.append_images(vec![a.clone(), incomplete]));
        let mut truncated = b.clone();
        let mut png = nsh_core::image::rgba_png(1, 1, &[2, 7, 23, 255]);
        png.pop();
        truncated.size_bytes.0 = Some(png.len() as u64);
        let data = crate::ui::bot_settings::encode_base64(&png);
        truncated.data_url = Some(format!("data:image/png;base64,{data}"));
        assert!(!draft.append_images(vec![a.clone(), truncated]));
        assert!(!draft.append_images(vec![a.clone(), a.clone()]));
        assert!(draft.empty());
        assert!(draft.append_images(vec![a.clone(), b.clone()]));
        for text in ["", "  原文 \n "] {
            let mut row = draft.clone();
            row.edit(text.into());
            let original = row
                .reserve_worker(instance, &target, &s, "B".into(), true)
                .unwrap();
            let req = &original.request;
            assert_eq!(req.operation_id, "B");
            assert_eq!(req.text, text);
            assert_eq!(req.expected_epoch, Some(target.epoch));
            assert_eq!(original.session, target.session);
            assert_eq!(original.revision, row.revision);
            let parts = [&a, &b].map(crate::state::worker_queue::payload_to_queued_meta);
            assert_eq!(req.attachments, parts);
            row.worker_reply(&original, &WorkerReply::Unknown, true);
            assert_eq!(row.op, "B");
            assert!(
                row.reserve_worker(instance, &target, &s, "retry".into(), true)
                    .is_none()
            );
            row.remove_image(1);
            assert!(row.append_images(vec![c.clone()]));
            row.worker_reply(&original, &WorkerReply::Unsupported, true);
            assert!(row.revision > original.revision);
            assert_eq!(row.text, text);
            assert_eq!(row.files.as_slice(), [a.clone(), c.clone()]);
            assert_eq!(row.originals[0].request.attachments, parts);
            row.remove_image(1);
            assert!(row.append_images(vec![b.clone()]));
            assert!(
                row.reserve_worker(instance, &target, &s, "retry".into(), true)
                    .is_none()
            );
            assert_eq!(row.originals.len(), 1);
        }
    }
}

#[cfg(all(
    feature = "local-daily",
    target_os = "macos",
    not(feature = "local-acceptance")
))]
#[test]
fn confirmed_continuation_only_consumes_its_unchanged_original() {
    use peer_contract::delivery_receipt::ContinuationReceipt;
    let (mut s, t, mut draft) = source(true);
    s.edits.source = crate::state_wave4::edits::Source {
        client: 1,
        connection: 2,
        generation: 7,
        attachment: 3,
    };
    s.bots[0].logical_conversation_id = "L".into();
    let run = &mut s.matter_details.get_mut("m").unwrap().runs[0];
    run.state = "settled".into();
    run.is_read_only = true;
    let input = draft
        .reserve_worker(draft.instance, &t, &s, "confirmed".into(), true)
        .unwrap();
    let origin = input.continuation.clone().unwrap();
    assert_eq!(origin.key.run_id, "run");
    assert_eq!(origin.key.logical_conversation_id, "L");
    assert_eq!(origin.key.epoch, "4");
    let receipt = ContinuationReceipt {
        original: origin,
        reserved_run_id: "successor".into(),
        reserved_epoch: "5".into(),
        queue_seq: "1".into(),
    };
    let mut mismatched = receipt.clone();
    mismatched.original.key.registration_id = "other".into();
    assert!(!draft.worker_reply(&input, &WorkerReply::Reserved(Box::new(mismatched)), true));
    let saved = WorkerReply::Reserved(Box::new(receipt));
    let mut edited = draft.clone();
    edited.edit("new text".into());
    edited.edit(draft.text.clone());
    assert!(!edited.worker_reply(&input, &saved, true));
    assert_eq!(edited.text, "  exact  ");
    let mut replaced = draft.clone();
    replaced.mount();
    assert!(!replaced.worker_reply(&input, &saved, true));
    assert_eq!(replaced.text, "  exact  ");
    let mut refused = draft.clone();
    assert!(!refused.worker_reply(&input, &WorkerReply::NotReserved(Refusal::Report), true));
    assert!(!refused.pending && refused.op.is_empty() && refused.status.contains("未核清"));
    assert_eq!(refused.text, "  exact  ");
    let mut unknown = draft.clone();
    assert!(!unknown.worker_reply(&input, &WorkerReply::Unknown, true));
    assert!(!unknown.op.is_empty() && !unknown.empty());
    assert!(
        unknown
            .reserve_worker(unknown.instance, &t, &s, "again".into(), true)
            .is_none()
    );
    assert!(draft.worker_reply(&input, &saved, true));
    assert!(
        draft.empty()
            && draft.originals.is_empty()
            && !draft.pending
            && draft.status.contains("受理")
    );
    assert!(!draft.worker_reply(&input, &saved, true));
    s.matter_details
        .get_mut("m")
        .unwrap()
        .runs
        .push(MatterRunItem {
            session_id: "session".into(),
            run_id: "successor".into(),
            follow_up_epoch: 5,
            state: "running".into(),
            ..Default::default()
        });
    assert!(
        !t.matches(&s),
        "a stale editor must not submit to a new physical run"
    );
}

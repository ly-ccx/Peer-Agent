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

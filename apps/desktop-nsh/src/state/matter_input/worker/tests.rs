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

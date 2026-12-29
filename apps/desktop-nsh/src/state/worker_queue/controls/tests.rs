use super::*;
use crate::rpc::BotListItem;
use crate::state_wave4::edits::Source;

fn ready() -> (RuntimeSnapshot, QueueTargetKey, QueueTargetState) {
    let mut s = RuntimeSnapshot {
        connected: true,
        generation: 3,
        ..Default::default()
    };
    s.edits.source = Source {
        client: 1,
        connection: 2,
        generation: 3,
        attachment: 1,
    };
    let mut bot = BotListItem {
        workspace_id: "w".into(),
        logical_conversation_id: "L".into(),
        ..Default::default()
    };
    bot.profile.registration_id = Some("registered".into());
    s.bots.push(bot);
    s.access_policies
        .insert("w".into(), WorkspaceAccessLevel::AskBeforeLocal);
    s.access_revisions.insert("w".into(), 1);
    let key = QueueTargetKey::main_chat("w", "L");
    let state = QueueTargetState {
        slot_phase: Phase::StreamingOrTools,
        active_turn_id: Some("turn".into()),
        state_revision: 7,
        head_state: "running".into(),
        items: (1..=2)
            .map(|seq| QueuedMessageItem {
                full_text: format!("  原文 {seq}\n"),
                seq,
                version: 1,
                priority_rank: 0,
                target_kind: Kind::MainChat,
                target_id: "L".into(),
                status: "queued".into(),
                queue_id: format!("message-{seq}"),
                ..Default::default()
            })
            .collect(),
        ..Default::default()
    };
    (s, key, state)
}

fn press(f: &Frame, state: &QueueTargetState, action: Action) -> Arc<Press> {
    let row = &state.items[0];
    let editor = (action == Action::WithdrawToEdit).then(|| TrayEditor {
        instance: "first".into(),
        revision: 24,
    });
    let req = f
        .freeze(state, row, action, "pressed".into(), editor)
        .unwrap();
    Arc::new(Press {
        started: Default::default(),
        frame: f.clone(),
        req,
        original: (action == Action::WithdrawToEdit).then(|| row.clone()),
    })
}

#[test]
fn old_row_cannot_select_a_new_one_and_resume_requires_the_paused_head() {
    let (mut s, key, mut state) = ready();
    let frame = Frame::select(&s, &key, &state).unwrap();
    let mut row = state.items[0].clone();
    row.full_text.push(' ');
    assert!(
        frame
            .freeze(&state, &row, Action::Cancel, "a".into(), None)
            .is_none()
    );
    row = state.items[0].clone();
    assert!(
        frame
            .freeze(&state, &row, Action::ResumeQueue, "b".into(), None)
            .is_none()
    );
    state.state_revision += 1;
    assert!(
        frame
            .freeze(&state, &row, Action::SendNow, "c".into(), None)
            .is_none()
    );
    state.active_turn_id = None;
    state.slot_phase = Phase::Idle;
    state.drain_policy = Policy::PausedAfterStop;
    state.drain_pause_reason = Some("stopped".into());
    let paused = Frame::select(&s, &key, &state).unwrap();
    assert!(
        paused
            .freeze(
                &state,
                &state.items[1],
                Action::ResumeQueue,
                "d".into(),
                None
            )
            .is_none()
    );
    assert!(
        paused
            .freeze(&state, &row, Action::ResumeQueue, "d".into(), None)
            .unwrap()
            .valid()
    );
    assert!(
        paused
            .freeze(&state, &row, Action::SendNow, "e".into(), None)
            .is_none()
    );
    let mut gap = state.clone();
    gap.needs_refresh = true;
    assert!(Frame::select(&s, &key, &gap).is_none());
    let mut claimed = state.clone();
    claimed.items[0].status = "claimed".into();
    assert!(Frame::select(&s, &key, &claimed).is_none());
    s.access_policies
        .insert("w".into(), WorkspaceAccessLevel::ReadOnly);
    assert!(Frame::select(&s, &key, &state).is_none());
}

#[test]
fn a_failed_preparation_after_resume_does_not_look_like_a_success_or_conflict() {
    let (s, key, mut state) = ready();
    state.active_turn_id = None;
    state.slot_phase = Phase::Idle;
    state.drain_policy = Policy::PausedAfterStop;
    state.drain_pause_reason = Some("stopped".into());
    let frame = Frame::select(&s, &key, &state).unwrap();
    let press = press(&frame, &state, Action::ResumeQueue);
    let answer = TrayReceipt {
        original: press.req.clone(),
        state_revision: 9,
        version: 2,
        priority_rank: 0,
        remaining: 1,
    };
    state.state_revision = 9;
    state.slot_phase = Phase::Preparing;
    state.drain_policy = Policy::Auto;
    state.drain_pause_reason = None;
    state.items[0].version = 2;
    state.items[0].status = "claimed".into();
    assert!(press.confirms(&answer, &state));
    assert!(!press.returned_after_resume(&answer, &state));
    state.state_revision += 1;
    state.slot_phase = Phase::Idle;
    state.drain_policy = Policy::PausedAfterFailure;
    state.drain_pause_reason = Some("runtime_unavailable".into());
    state.items[0].version += 1;
    state.items[0].status = "queued".into();
    assert!(!press.confirms(&answer, &state));
    assert!(press.returned_after_resume(&answer, &state));
    let later = Frame::select(&s, &key, &state).unwrap();
    assert!(
        later
            .freeze(
                &state,
                &state.items[0],
                Action::ResumeQueue,
                "new-explicit-press".into(),
                None
            )
            .is_some()
    );
    let mut uncertain = state.clone();
    uncertain.slot_phase = Phase::RecoveryBlocked;
    assert!(Frame::select(&s, &key, &uncertain).is_none());
    uncertain.slot_phase = Phase::Idle;
    uncertain.drain_pause_reason = None;
    let no_reason = Frame::select(&s, &key, &uncertain).unwrap();
    assert!(
        no_reason
            .freeze(
                &uncertain,
                &uncertain.items[0],
                Action::ResumeQueue,
                "missing-reason".into(),
                None
            )
            .is_none()
    );
    state.items[0].full_text.push('x');
    assert!(!press.returned_after_resume(&answer, &state));
}

#[test]
fn the_next_worker_turn_cannot_accept_a_late_transfer_from_the_same_session() {
    let (mut s, _, mut state) = ready();
    let key = QueueTargetKey::standalone_worker("w", "same");
    s.bots[0]
        .active_workers
        .push(peer_contract::common::ActiveWorkerRow {
            session_id: "same".into(),
            is_standalone: true,
            ..Default::default()
        });
    for item in &mut state.items {
        item.target_kind = key.target_kind;
        item.target_id = key.target_id.clone();
    }
    let frame = Frame::select(&s, &key, &state).unwrap();
    let old = press(&frame, &state, Action::WithdrawToEdit);
    let store = WorkerQueueStore::new();
    assert!(store.reserve(old.clone()).is_some());
    let receipt = TrayReceipt {
        original: old.req.clone(),
        remaining: 1,
        state_revision: 8,
        version: 2,
        priority_rank: 0,
    };
    let mut after = state.clone();
    after.items.remove(0);
    after.state_revision = 8;
    assert!(old.confirms(&receipt, &after));
    after.current_epoch = 1;
    assert!(!old.confirms(&receipt, &after));
    state.active_turn_id = Some("other".into());
    assert!(
        frame
            .freeze(&state, &state.items[0], Action::Cancel, "old".into(), None)
            .is_none()
    );
    state.active_turn_id = frame.active_turn.clone();
    state.current_epoch = 1;
    assert!(Frame::select(&s, &key, &state).is_none());
    s.bots[0].active_workers[0].follow_up_epoch = 1;
    assert!(!Frame::current_target(&s, &key, &frame.source, frame.epoch));
    assert!(
        frame
            .freeze(&state, &state.items[0], Action::Cancel, "old".into(), None)
            .is_none()
    );
    let fresh = press(
        &Frame::select(&s, &key, &state).unwrap(),
        &state,
        Action::Cancel,
    );
    assert!(store.reserve(fresh.clone()).is_some());
    assert!(store.finish(&old));
    assert!(store.owns(&fresh));
}

#[test]
fn a_registration_change_never_moves_a_reservation_or_gives_the_old_key_another_write() {
    let (mut s, key, state) = ready();
    let store = WorkerQueueStore::new();
    let first = press(
        &Frame::select(&s, &key, &state).unwrap(),
        &state,
        Action::WithdrawToEdit,
    );
    assert!(store.reserve(first.clone()).is_some());
    assert!(first.start_once());
    assert!(!first.start_once());
    s.bots[0].profile.registration_id = Some("different".into());
    let second = press(
        &Frame::select(&s, &key, &state).unwrap(),
        &state,
        Action::Cancel,
    );
    assert!(!first.same_subject(&second.frame.source));
    assert!(store.reserve(second.clone()).is_some());
    assert!(store.finish(&second));
    assert!(store.owns(&first));
    assert!(!first.start_once());
}

#[test]
fn exact_receipt_and_current_list_required_and_a_late_reader_cannot_claim_again() {
    let (s, key, state) = ready();
    let frame = Frame::select(&s, &key, &state).unwrap();
    let store = WorkerQueueStore::new();
    for action in [Action::SendNow, Action::WithdrawToEdit, Action::Cancel] {
        let p = press(&frame, &state, action);
        let newer = press(&frame, &state, action);
        assert!(store.reserve(p.clone()).is_some());
        assert!(store.reserve(newer.clone()).is_none());
        let mut changed = state.clone();
        changed.state_revision += 1;
        let rank = if action == Action::SendNow {
            changed.items[0].version = 2;
            changed.items[0].priority_rank = 1000;
            1000
        } else {
            changed.items.remove(0);
            0
        };
        let answer = TrayReceipt {
            original: p.req.clone(),
            version: 2,
            priority_rank: rank,
            state_revision: 8,
            remaining: changed.items.len() as u32,
        };
        assert!(p.confirms(&answer, &changed));
        assert!(!p.confirms(&answer, &state));
        let mut other = answer.clone();
        other.original.key.operation_id.push('x');
        assert!(!p.confirms(&other, &changed));
        let mut other = answer.clone();
        other.original.key.registration_id.push('x');
        assert!(!p.confirms(&other, &changed));
        if let Some(row) = p.original() {
            assert_eq!(row.full_text, "  原文 1\n");
            let mut wrong = answer.clone();
            wrong.original.editor.as_mut().unwrap().revision += 1;
            assert!(!p.confirms(&wrong, &changed));
        }
        assert!(!store.finish(&newer));
        assert!(store.finish(&p));
        assert!(store.reserve(newer.clone()).is_some());
        assert!(!store.finish(&p));
        assert!(store.finish(&newer));
    }
}

use super::{Fence, Operation, Run, seed_run};
use crate::matter::v11::*;
use rusqlite::Connection;

fn stopping_followup(db: &Connection, sender: DeliverySenderKind) -> EnqueueDeliveryCmd {
    sync_delivery_head(
        db,
        &SyncHeadCmd {
            scope: "ws1".into(),
            target_kind: DeliveryTargetKind::MatterRun,
            target_id: "r1".into(),
            matter_id: Some("m1".into()),
            run_id: Some("r1".into()),
            session_id: Some("s1".into()),
            state: DeliveryHeadState::Stopping,
            engine_kind: DeliveryEngineKind::Peer,
            supports_mid_turn_steer: true,
            active_turn_id: None,
            pending_approval: false,
            superseded_by_run_id: None,
            now_ms: 1_100,
        },
    )
    .unwrap();

    EnqueueDeliveryCmd {
        delivery_id: "d1".into(),
        scope: "ws1".into(),
        target_kind: DeliveryTargetKind::MatterRun,
        target_id: "r1".into(),
        matter_id: Some("m1".into()),
        run_id: Some("r1".into()),
        session_id: Some("s1".into()),
        sender_kind: sender,
        sender_ref: "owner:desktop".into(),
        intent: DeliveryIntent::Followup,
        body_text: "first queued".into(),
        attachments_json: "[]".into(),
        engine_kind: DeliveryEngineKind::Peer,
        supports_mid_turn_steer: true,
        ack_unknown_risk: false,
        interrupt_requested: false,
        write_mode: false,
        claim_owner: "host-1".into(),
        claim_ttl_ms: 30_000,
        now_ms: 1_200,
    }
}

fn confirm_cancel(k: &mut super::MatterKernelV10) {
    use crate::matter::v10::{HostTermination, TerminationKind};
    let run = Run {
        matter: "m1",
        run: "r1",
        epoch: 0,
        version: 1,
    };
    let op = |key| Operation {
        fence: Fence {
            workspace: "ws1",
            owner: "host-1",
            generation: 1,
            now: 1300,
        },
        key,
    };
    let proof = HostTermination {
        session: "s1",
        attempt: 1,
        kind: TerminationKind::WorkerCancelled { lease_token: 1 },
        failure_code: Some("user_cancelled"),
        checkout_failure: None,
        receipt_digest: &"a".repeat(64),
    };
    k.record_termination(op("proof"), run, proof).unwrap();
    k.terminate_without_report(op("cancel"), run, "proof", proof)
        .unwrap();
}

#[test]
fn empty_cancel_admits_only_explicit_followup_in_a_fresh_epoch() {
    for sender in [
        DeliverySenderKind::User,
        DeliverySenderKind::ParentBot,
        DeliverySenderKind::System,
    ] {
        let dir = tempfile::tempdir().unwrap();
        let (mut k, _) = seed_run(dir.path());
        let mut cmd = stopping_followup(k.db_ref(), sender);
        let actor = crate::matter::v10::actor_for(dir.path()).unwrap();
        confirm_cancel(&mut k);
        let snapshot = || {
            actor
                .read_projected_slot_snapshot("ws1", DeliveryTargetKind::MatterRun, "r1")
                .unwrap()
        };
        let before = snapshot();
        assert_eq!(before.slot.slot_phase, ExecutionSlotPhase::Idle);
        assert_eq!(before.slot.drain_policy, QueueDrainPolicy::Auto);
        assert_eq!(before.head.unwrap().state, DeliveryHeadState::Settled);
        cmd.now_ms = 1500;
        let outcome = actor.enqueue_or_resume_delivery(cmd).unwrap();
        if sender == DeliverySenderKind::System {
            assert!(matches!(
                outcome,
                EnqueueDeliveryOutcome::QueuedForNextTurn { .. }
            ));
            assert_eq!(
                snapshot().slot.drain_policy,
                QueueDrainPolicy::PausedAfterStop
            );
            continue;
        }
        assert!(matches!(
            outcome,
            EnqueueDeliveryOutcome::ResumedInPlaceClaimed { new_epoch: 1, .. }
        ));
        let next = snapshot();
        assert_eq!(next.slot.slot_phase, ExecutionSlotPhase::Preparing);
        assert_eq!(next.head.as_ref().unwrap().current_epoch, 1);
        actor
            .reconcile_startup_slots(Some("ws1".into()), "next".into(), 1550)
            .unwrap();
        assert_eq!(snapshot(), next);
    }
}

#[test]
fn settled_worker_stop_pauses_existing_queue_until_explicit_resume() {
    let dir = tempfile::tempdir().unwrap();
    let (mut k, _) = seed_run(dir.path());
    let cmd = stopping_followup(k.db_ref(), DeliverySenderKind::User);
    let actor = crate::matter::v10::actor_for(dir.path()).unwrap();
    actor.enqueue_or_resume_delivery(cmd.clone()).unwrap();
    let read = || {
        actor
            .read_projected_slot_snapshot("ws1", cmd.target_kind, "r1")
            .unwrap()
    };
    // Neither the press nor a restart can provide terminal evidence.
    actor
        .reconcile_startup_slots(Some("ws1".into()), "restart".into(), 1250)
        .unwrap();
    assert_eq!(read().slot.slot_phase, ExecutionSlotPhase::Stopping);
    confirm_cancel(&mut k);
    let snapshot = read();
    assert_eq!(snapshot.head.unwrap().state, DeliveryHeadState::Settled);
    assert_eq!(snapshot.slot.slot_phase, ExecutionSlotPhase::Idle);
    assert_eq!(
        snapshot.slot.drain_policy,
        QueueDrainPolicy::PausedAfterStop
    );
    assert_eq!(snapshot.items.len(), 1);
    let mut next = cmd.clone();
    next.delivery_id = "second".into();
    next.body_text = "second message".into();
    next.now_ms = 1400;
    assert!(matches!(
        actor.enqueue_or_resume_delivery(next).unwrap(),
        EnqueueDeliveryOutcome::QueuedForNextTurn { .. }
    ));
    let drain = || {
        actor.try_settle_or_continue(SettleOrContinueCmd {
            scope: "ws1".into(),
            target_kind: cmd.target_kind,
            target_id: "r1".into(),
            claim_owner: "host-1".into(),
            claim_ttl_ms: 30000,
            now_ms: 1600,
            max_batch: 2,
        })
    };
    assert!(drain().is_err());
    assert_eq!(read().items.len(), 2);
    actor
        .apply_queue_action(QueueActionCmd {
            scope: "ws1".into(),
            target_kind: cmd.target_kind,
            target_id: "r1".into(),
            claim_owner: "host-1".into(),
            claim_ttl_ms: 30000,
            now_ms: 1500,
            action: QueueActionKind::ResumeQueue,
        })
        .unwrap();
    let SettleOrContinueOutcome::ContinueWithClaimed { claimed, head } = drain().unwrap() else {
        panic!("explicit resume must admit queued work")
    };
    assert_eq!(head.current_epoch, 1);
    assert!(claimed.iter().all(|r| r.target_epoch == 1));
    assert_eq!(read().slot.slot_phase, ExecutionSlotPhase::Preparing);
    assert_eq!(
        claimed
            .iter()
            .map(|r| r.delivery_id.as_str())
            .collect::<Vec<_>>(),
        ["d1", "second"]
    );
}

#[test]
fn followup_stop_needs_its_own_epoch_receipt() {
    let dir = tempfile::tempdir().unwrap();
    let (mut k, _) = seed_run(dir.path());
    let mut cmd = stopping_followup(k.db_ref(), DeliverySenderKind::User);
    confirm_cancel(&mut k);
    let actor = crate::matter::v10::actor_for(dir.path()).unwrap();
    cmd.now_ms = 1400;
    actor.enqueue_or_resume_delivery(cmd).unwrap();
    let db = k.db_ref();
    mark_deliveries_delivered(
        db,
        &["d1".into()],
        DeliveryMode::ResumedInPlace,
        Some("new-turn"),
        1500,
    )
    .unwrap();
    set_slot_phase(
        db,
        "ws1",
        DeliveryTargetKind::MatterRun,
        "r1",
        ExecutionSlotPhase::Stopping,
        None,
        None,
        None,
        None,
        None,
        DeliveryEngineKind::Peer,
        true,
        1600,
    )
    .unwrap();
    let read = || {
        actor
            .read_projected_slot_snapshot("ws1", DeliveryTargetKind::MatterRun, "r1")
            .unwrap()
    };
    actor
        .reconcile_startup_slots(Some("ws1".into()), "host".into(), 1650)
        .unwrap();
    assert_eq!(read().slot.slot_phase, ExecutionSlotPhase::Stopping);
    let receipt = WorkerEpochResultRow {
        result_id: "res-e1".into(),
        scope: "ws1".into(),
        matter_id: "m1".into(),
        run_id: "r1".into(),
        session_id: "s1".into(),
        target_epoch: 1,
        triggered_by: "user_direct_followup".into(),
        source_delivery_ids_json: r#"["d1"]"#.into(),
        evidence_digest: "b".repeat(64),
        execution_outcome: "cancelled".into(),
        report_artifact_path: None,
        report_artifact_sha256: None,
        delivery_mode: DeliveryMode::ResumedInPlace,
        parent_notified: false,
        ended_at: 1700,
    };
    actor.record_worker_epoch_result(receipt.clone()).unwrap();
    let done = read();
    assert_eq!(done.slot.slot_phase, ExecutionSlotPhase::Idle);
    assert_eq!(
        done.head.as_ref().unwrap().state,
        DeliveryHeadState::Settled
    );
    actor.record_worker_epoch_result(receipt).unwrap();
    assert_eq!(read(), done);
}

#[test]
fn settled_worker_stop_recovers_parent_followup_without_replaying_it() {
    let dir = tempfile::tempdir().unwrap();
    let (mut k, _) = seed_run(dir.path());
    let run = Run {
        matter: "m1",
        run: "r1",
        epoch: 0,
        version: 1,
    };
    k.retain_unknown_execution(
        Operation {
            fence: Fence {
                workspace: "ws1",
                owner: "host-1",
                generation: 1,
                now: 1050,
            },
            key: "interrupted-reader",
        },
        run,
    )
    .unwrap();
    let db = k.db_ref();
    let cmd = stopping_followup(db, DeliverySenderKind::ParentBot);
    let actor = crate::matter::v10::actor_for(dir.path()).unwrap();
    assert!(matches!(
        actor.enqueue_or_resume_delivery(cmd.clone()).unwrap(),
        EnqueueDeliveryOutcome::QueuedForNextTurn { .. }
    ));
    let read = || read_scheduler_slot(db, "ws1", DeliveryTargetKind::MatterRun, "r1").unwrap();
    let slot = read();
    assert_eq!(slot.slot_phase, ExecutionSlotPhase::Idle);
    assert_eq!(slot.drain_policy, QueueDrainPolicy::PausedAfterFailure);
    assert_eq!(
        get_delivery_head(db, "ws1", cmd.target_kind, "r1")
            .unwrap()
            .unwrap()
            .state,
        DeliveryHeadState::Settled
    );
    // Restore the pair written by the old build. A different workspace cannot repair it.
    db.execute_batch("UPDATE worker_scheduler_slots SET slot_phase='stopping', drain_policy='auto', pause_reason=NULL;
            UPDATE worker_delivery_heads SET state='stopping';").unwrap();
    let restart = |scope: &str| {
        actor
            .reconcile_startup_slots(Some(scope.into()), "next".into(), 2000)
            .unwrap()
    };
    // Ignore obsolete results, live turns, outstanding approvals and recovery gates.
    for (set, restore) in [
        (
            "UPDATE worker_delivery_heads SET current_epoch=1",
            "UPDATE worker_delivery_heads SET current_epoch=0",
        ),
        (
            "UPDATE worker_delivery_heads SET session_id='other'",
            "UPDATE worker_delivery_heads SET session_id='s1'",
        ),
        (
            "UPDATE worker_scheduler_slots SET active_turn_id='live'",
            "UPDATE worker_scheduler_slots SET active_turn_id=NULL",
        ),
        (
            "UPDATE worker_delivery_heads SET pending_approval=1",
            "UPDATE worker_delivery_heads SET pending_approval=0",
        ),
        (
            "UPDATE worker_delivery_heads SET state='effect_unknown'",
            "UPDATE worker_delivery_heads SET state='stopping'",
        ),
        (
            "UPDATE worker_delivery_heads SET superseded_by_run_id='next'",
            "UPDATE worker_delivery_heads SET superseded_by_run_id=NULL",
        ),
        (
            "UPDATE worker_deliveries SET delivery_status='claimed', claim_owner='other', claim_lease_until=3000",
            "UPDATE worker_deliveries SET delivery_status='queued', claim_owner=NULL, claim_lease_until=NULL",
        ),
    ] {
        db.execute_batch(set).unwrap();
        restart("ws1");
        assert_eq!(read().slot_phase, ExecutionSlotPhase::Stopping, "{set}");
        db.execute_batch(restore).unwrap();
    }
    restart("other");
    assert_eq!(read().slot_phase, ExecutionSlotPhase::Stopping);
    assert!(restart("ws1").is_empty());
    let restored = read();
    assert_eq!(restored.slot_phase, ExecutionSlotPhase::Idle);
    assert_eq!(restored.drain_policy, QueueDrainPolicy::PausedAfterFailure);
    restart("ws1");
    assert_eq!(read().state_revision, restored.state_revision);
    assert_eq!(
        get_delivery_by_id(db, "d1")
            .unwrap()
            .unwrap()
            .delivery_status,
        DeliveryStatus::Queued
    );
}

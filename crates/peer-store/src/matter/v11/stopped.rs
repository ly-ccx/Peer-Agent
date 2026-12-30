//! Keep the delivery projection of an ended Matter Worker in sync with its
//! durable result. Mutation requires the existing writer transaction.
use super::{
    DeliveryHeadState, DeliveryTargetKind, ExecutionSlotPhase, QueueDrainPolicy,
    WorkerDeliveryHead, WorkerSchedulerSlot, count_queued_for_target, get_delivery_head,
    read_scheduler_slot, set_slot_phase,
};
use crate::matter::v10::Result;
use rusqlite::{Connection, OptionalExtension, params};

const WORKER: DeliveryTargetKind = DeliveryTargetKind::MatterRun;

/// A missing turn id alone is not proof of a stop. Require the result for
/// exactly this run, session and epoch, with no outstanding delivery or lease.
pub(super) fn stopped_worker(
    db: &Connection,
    head: &WorkerDeliveryHead,
) -> Result<Option<(QueueDrainPolicy, WorkerSchedulerSlot)>> {
    if head.target_kind != WORKER
        || head.run_id.is_none()
        || (head.run_id.as_ref() != Some(&head.target_id)
            && head.session_id.as_ref() != Some(&head.target_id))
        || head.active_turn_id.is_some()
        || head.pending_approval
        || head.superseded_by_run_id.is_some()
        || matches!(
            head.state,
            DeliveryHeadState::EffectUnknown | DeliveryHeadState::Superseded
        )
    {
        return Ok(None);
    }
    let outcome: Option<String> = db.query_row(
        "SELECT COALESCE(t.execution_outcome,e.execution_outcome) FROM matter_runs r
         LEFT JOIN matter_results t
           ON t.workspace_id=r.scope AND t.matter_id=r.matter_id AND t.run_id=r.run_id
          AND t.session_id=r.session_id AND t.epoch=r.epoch AND t.attempt_no=r.attempt_no AND t.epoch=?5
         LEFT JOIN worker_epoch_results e
           ON e.scope=r.scope AND e.matter_id=r.matter_id AND e.run_id=r.run_id
          AND e.session_id=r.session_id AND e.target_epoch=?5 AND e.target_epoch>r.epoch
         WHERE r.scope=?1 AND r.matter_id=?2 AND r.run_id=?3 AND r.session_id=?4
           AND r.state='settled' AND r.ended_at IS NOT NULL
           AND COALESCE(t.execution_outcome,e.execution_outcome) IN ('cancelled','interrupted')
           AND NOT EXISTS (SELECT 1 FROM matter_run_leases WHERE run_id=?3 AND state='active')
           AND NOT EXISTS (SELECT 1 FROM worker_deliveries WHERE scope=?1 AND target_kind='matter_run'
                 AND target_id=?6 AND delivery_status='claimed')
           AND NOT EXISTS (SELECT 1 FROM worker_fences WHERE scope=?1 AND run_id=?3 AND fenced=1)",
        params![head.scope, head.matter_id, head.run_id, head.session_id, head.current_epoch, head.target_id],
        |r| r.get(0),
    ).optional()?;
    let Some(outcome) = outcome else {
        return Ok(None);
    };
    let slot = read_scheduler_slot(db, &head.scope, WORKER, &head.target_id)?;
    if slot.slot_phase == ExecutionSlotPhase::RecoveryBlocked || slot.active_turn_id.is_some() {
        return Ok(None);
    }
    let policy = if outcome == "cancelled" {
        QueueDrainPolicy::PausedAfterStop
    } else {
        QueueDrainPolicy::PausedAfterFailure
    };
    Ok(Some((policy, slot)))
}

pub(crate) fn reconcile_stopped_worker(
    db: &Connection,
    scope: &str,
    run: &str,
    now: i64,
) -> Result<()> {
    if !super::has_scheduler_slots_table(db)? {
        return Ok(());
    }
    let Some(head) = get_delivery_head(db, scope, WORKER, run)? else {
        return Ok(());
    };
    let Some((policy, slot)) = stopped_worker(db, &head)? else {
        return Ok(());
    };
    let (policy, reason) = if count_queued_for_target(db, scope, WORKER, run)? == 0 {
        (QueueDrainPolicy::Auto, None)
    } else if slot.drain_policy != QueueDrainPolicy::Auto {
        (slot.drain_policy, slot.pause_reason.as_deref())
    } else if policy == QueueDrainPolicy::PausedAfterStop {
        (policy, Some("stopped_by_user"))
    } else {
        (policy, Some("interrupted"))
    };
    if head.state != DeliveryHeadState::Settled
        || slot.slot_phase != ExecutionSlotPhase::Idle
        || slot.drain_policy != policy
        || slot.pause_reason.as_deref() != reason
    {
        set_slot_phase(
            db,
            scope,
            WORKER,
            run,
            ExecutionSlotPhase::Idle,
            None,
            Some(false),
            Some(policy),
            Some(reason),
            None,
            head.engine_kind,
            head.supports_mid_turn_steer,
            now,
        )?;
    }
    Ok(())
}

/// Called only after the new epoch and its delivery claims are committed to
/// this transaction. Never reuse the cancelled turn id or its pause policy.
pub(super) fn prepare_resumed_worker(
    db: &Connection,
    head: &WorkerDeliveryHead,
    now: i64,
) -> Result<()> {
    set_slot_phase(
        db,
        &head.scope,
        WORKER,
        &head.target_id,
        ExecutionSlotPhase::Preparing,
        None,
        Some(false),
        Some(QueueDrainPolicy::Auto),
        Some(None),
        None,
        head.engine_kind,
        head.supports_mid_turn_steer,
        now,
    )?;
    Ok(())
}

pub(super) fn recover_stopped_workers(
    db: &Connection,
    scope: Option<&str>,
    now: i64,
) -> Result<()> {
    if !super::has_scheduler_slots_table(db)? {
        return Ok(());
    }
    let mut stmt = db.prepare(
        "SELECT h.scope,h.target_id FROM worker_delivery_heads h
         LEFT JOIN worker_scheduler_slots s USING(scope,target_kind,target_id)
         WHERE h.target_kind='matter_run' AND (?1 IS NULL OR h.scope=?1)
           AND (h.state='stopping' OR s.slot_phase='stopping')",
    )?;
    let targets = stmt
        .query_map([scope], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for (scope, run) in targets {
        reconcile_stopped_worker(db, &scope, &run, now)?;
    }
    Ok(())
}

/// A read never cancels or redispatches a legacy claim. Until reconciled the
/// claimed text stays visible, and the physical run supplies the actual epoch.
pub(super) fn project_missing_launch(
    db: &Connection,
    head: &mut WorkerDeliveryHead,
    slot: &mut WorkerSchedulerSlot,
    rows: &[super::WorkerDeliveryRow],
) -> Result<()> {
    if head.current_epoch <= 0
        || head.active_turn_id.is_some()
        || !rows.iter().any(|row| {
            row.delivery_status == super::DeliveryStatus::Claimed
                && row.target_epoch == head.current_epoch
                && row.run_id == head.run_id
                && row.acked_turn_id.is_none()
        })
    {
        return Ok(());
    }
    let prior=db.query_row("SELECT r.epoch,c.resume_json->>'$.workerRuntimeSelection.binding.kind'
        FROM authorized_run_slots r JOIN worker_checkpoints c USING(run_id)
        JOIN worker_plan_heads p USING(run_id,plan_id)
        WHERE r.scope=?1 AND r.matter_id=?2 AND r.run_id=?3 AND r.session_id=?4
          AND r.state='settled' AND r.epoch<?5
          AND NOT EXISTS(SELECT 1 FROM worker_epoch_results e WHERE e.run_id=r.run_id AND e.target_epoch>=?5)",
        params![head.scope,head.matter_id,head.run_id,head.target_id,head.current_epoch],
        |r|Ok((r.get::<_,i64>(0)?,r.get::<_,Option<String>>(1)?))).optional()?;
    if let Some((epoch, engine)) = prior {
        head.current_epoch = epoch;
        head.state = DeliveryHeadState::Settled;
        head.pending_approval = false;
        if let Some(engine) = engine {
            head.engine_kind = super::DeliveryEngineKind::parse(&engine)?;
        }
        head.supports_mid_turn_steer = false;
        slot.slot_phase = ExecutionSlotPhase::RecoveryBlocked;
        slot.drain_policy = QueueDrainPolicy::PausedAfterFailure;
        slot.pause_reason = Some("worker_delivery_unconfirmed".into());
        slot.active_turn_id = None;
        slot.has_visible_text = false;
    }
    Ok(())
}

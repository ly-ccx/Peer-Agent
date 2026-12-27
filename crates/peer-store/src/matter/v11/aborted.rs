//! A skipped foreground tick may retire an empty preparation, but it never
//! owns queue advancement. Only the normal completion may claim or wake.
use super::{
    DeliveryHeadState, DeliveryTargetKind, ExecutionSlotPhase, QueueDrainPolicy,
    WorkerDeliveryHead, WorkerSchedulerSlot, get_delivery_head, read_scheduler_slot,
    set_slot_phase,
};
use crate::matter::v10::{ActorError, ActorErrorKind, Durability, Error, MatterActor, Result};
use rusqlite::{Connection, OptionalExtension, params};
use std::sync::{Arc, Weak};

const MAIN: DeliveryTargetKind = DeliveryTargetKind::MainChat;

/// An observation cannot be fabricated by callers or moved to a reopened store.
pub struct AbortedPreparation {
    actor: Weak<MatterActor>,
    observed: Preparation,
}

#[derive(PartialEq, Eq)]
struct Preparation {
    slot: WorkerSchedulerSlot,
    head: WorkerDeliveryHead,
    writer: String,
    generation: i64,
    bot: String,
    occupied: bool,
}

fn observe(
    db: &Connection,
    scope: &str,
    logical: &str,
    writer: &str,
    epoch: &str,
    now: i64,
) -> Result<Option<Preparation>> {
    let slot = read_scheduler_slot(db, scope, MAIN, logical)?;
    if slot.slot_phase != ExecutionSlotPhase::Preparing
        || slot.state_revision <= 0
        || slot.drain_policy != QueueDrainPolicy::Auto
        || slot.pause_reason.is_some()
        || slot.has_visible_text
        || epoch.is_empty()
        || slot.owner_epoch.as_deref() != Some(epoch)
        || slot
            .active_turn_id
            .as_deref()
            .is_some_and(|id| id.trim().is_empty())
    {
        return Ok(None);
    }
    let Some(head) = get_delivery_head(db, scope, MAIN, logical)? else {
        return Ok(None);
    };
    if head.active_turn_id != slot.active_turn_id
        || head.state != DeliveryHeadState::Running
        || head.pending_approval
        || head.superseded_by_run_id.is_some()
    {
        return Ok(None);
    }
    let Some((generation,bot)) = db.query_row(
        "SELECT w.generation,l.bot_id FROM workspace_writer w JOIN logical_conversations l USING(workspace_id)
         WHERE w.workspace_id=?1 AND l.logical_conversation_id=?2 AND w.owner=?3
           AND w.mode='active' AND w.lease_until>?4",
        params![scope,logical,writer,now],|row|Ok((row.get(0)?,row.get(1)?))
    ).optional()? else {return Ok(None)};
    // Even an expired claim belongs to reconciliation. A pending user row
    // must not transiently become Idle/Auto or be sent by a cancelled tick.
    let occupied = super::scheduler::has_parent_claim(db, scope, logical)? || db.prepare(
            "SELECT 1 FROM worker_deliveries
               WHERE scope=?1 AND target_kind='main_chat' AND target_id=?2
                 AND delivery_status IN ('queued','claimed')
             UNION ALL SELECT 1 FROM turn_attempts
               WHERE logical_conversation_id=?2 AND attempt_kind='foreground'
                 AND superseded_by_attempt_id IS NULL AND state NOT IN ('answered','failed','cancelled')"
        )?.exists(params![scope,logical])?;
    Ok(Some(Preparation {
        occupied,
        slot,
        head,
        generation,
        bot,
        writer: writer.to_owned(),
    }))
}

impl Preparation {
    fn retire(self, db: &Connection) -> Result<()> {
        let now = chrono::Utc::now().timestamp_millis();
        let scope = &self.slot.scope;
        let logical = &self.slot.target_id;
        let epoch = self.slot.owner_epoch.as_deref().ok_or(Error::Fenced)?;
        if observe(db, scope, logical, &self.writer, epoch, now)?.as_ref() != Some(&self) {
            return Err(Error::Fenced);
        }
        set_slot_phase(
            db,
            scope,
            MAIN,
            logical,
            ExecutionSlotPhase::Idle,
            None,
            Some(false),
            None,
            None,
            Some(epoch),
            self.head.engine_kind,
            self.head.supports_mid_turn_steer,
            now,
        )?;
        Ok(())
    }
}

impl MatterActor {
    pub fn observe_aborted_preparation(
        self: &Arc<Self>,
        scope: &str,
        logical: &str,
        writer: &str,
        epoch: &str,
    ) -> std::result::Result<Option<AbortedPreparation>, ActorError> {
        let actor = Arc::downgrade(self);
        let [scope, logical, writer, epoch] = [scope, logical, writer, epoch].map(str::to_owned);
        let observed = self.observe(move |kernel| {
            observe(
                kernel.db_ref(),
                &scope,
                &logical,
                &writer,
                &epoch,
                chrono::Utc::now().timestamp_millis(),
            )
        })?;
        Ok(observed.map(|observed| AbortedPreparation { actor, observed }))
    }

    pub fn clear_aborted_preparation(
        self: &Arc<Self>,
        request: AbortedPreparation,
    ) -> std::result::Result<bool, ActorError> {
        // The skipped tick is the reason for cleanup. A missing turn ID
        // by itself never authorizes retirement. Known occupied snapshots
        // need no write, even if that work has since moved on.
        if request.observed.occupied || !request.actor.ptr_eq(&Arc::downgrade(self)) {
            return Ok(false);
        }
        // A successful empty write would advance the Actor sequence. Fence
        // inside the savepoint and translate only that refusal after rollback.
        match self.write(Durability::Strong, move |db| {
            request
                .observed
                .retire(db)
                .map_err(ActorError::from_kernel)?;
            Ok((true, false))
        }) {
            Err(e) if e.kind == ActorErrorKind::Fenced => Ok(false),
            other => other,
        }
    }
}

#[cfg(test)]
mod tests;

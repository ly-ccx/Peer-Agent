//! ADR 176 §2.2, 177 §4.1. One writer decides the outcome of *this* lease
//! and the ownership of the lane in the same transaction. The host gets the
//! committed ticket, never a request to sample the lane again.
use super::*;
use crate::matter::v11::{
    self, DeliveryEngineKind, DeliveryTargetKind::MainChat, ExecutionSlotPhase,
    FinalizeAndAdvanceCmd, FinalizeAndAdvanceOutcome, FinalizeTurnDisposition as Disposition,
};

/// Owned by one scheduler job. Not cloneable or persisted. Its identity
/// survives model preparation, sealing, and a possible late runner exit.
pub struct MainChatEnd {
    scope: String,
    bot: String,
    logical: String,
    owner: String,
    generation: i64,
    epoch: String,
    attempt: String,
    lease: i64,
    failure: Option<String>,
    decision: Option<Box<FinalizeAndAdvanceOutcome>>,
}

impl MainChatEnd {
    pub fn new(f: Fence, bot: &str, logical: &str, epoch: &str, a: &ClaimedTurnAttempt) -> Self {
        Self {
            scope: f.workspace.into(),
            bot: bot.into(),
            logical: logical.into(),
            owner: f.owner.into(),
            generation: f.generation,
            epoch: epoch.into(),
            attempt: a.attempt_id.clone(),
            lease: a.lease_generation,
            failure: None,
            decision: None,
        }
    }

    /// Only used when the kernel itself recorded a failure. In particular
    /// no runner return value can override a committed unknown or stop.
    pub fn failure_code(&mut self, code: &str) {
        self.failure.get_or_insert_with(|| code.to_owned());
    }

    pub fn committed(&self) -> bool {
        self.decision.is_some()
    }

    pub fn needs_reconciliation(&self) -> bool {
        matches!(self.decision.as_deref(), Some(FinalizeAndAdvanceOutcome::Idle { slot, .. })
            if slot.slot_phase == ExecutionSlotPhase::RecoveryBlocked
                && slot.pause_reason.as_deref() == Some(&format!("effect_unknown:{}", self.attempt)))
    }

    pub fn into_decision(self) -> Option<FinalizeAndAdvanceOutcome> {
        self.decision.map(|v| *v)
    }

    fn decide(
        &self,
        db: &Connection,
        f: Fence,
        attempt: &str,
    ) -> Result<FinalizeAndAdvanceOutcome> {
        if db.is_autocommit()
            || self.committed()
            || attempt != self.attempt
            || self.scope != f.workspace
            || self.owner != f.owner
            || self.generation != f.generation
            || self.epoch.trim().is_empty()
        {
            return Err(Error::Fenced);
        }
        f.check(db)?;
        let (state, turn, failure, engine, unsealed, input) = db.query_row(
            "SELECT a.state,a.model_turn_id,a.failure_cause_code,i.binding_json->>'$.binding.kind',
                    a.timeline_message_id IS NULL,a.input_id
             FROM turn_attempts a JOIN logical_conversations l USING(logical_conversation_id)
             JOIN input_admissions i USING(logical_conversation_id,input_id)
             WHERE l.workspace_id=?1 AND l.bot_id=?2 AND a.logical_conversation_id=?3
               AND a.attempt_id=?4 AND a.lease_generation=?5 AND a.attempt_kind='foreground'
               AND a.lease_owner IS NULL AND a.lease_until IS NULL
               AND a.superseded_by_attempt_id IS NULL AND i.input_ref=a.input_ref",
            params![self.scope,self.bot,self.logical,self.attempt,self.lease],
            |r| Ok((r.get::<_,String>(0)?,r.get::<_,Option<String>>(1)?,
                   r.get::<_,Option<String>>(2)?,r.get::<_,String>(3)?,r.get::<_,bool>(4)?,r.get::<_,String>(5)?)),
        ).optional()?.ok_or(Error::Fenced)?;
        let slot = v11::read_scheduler_slot(db, &self.scope, MainChat, &self.logical)?;
        if slot.active_turn_id.is_some() && !owns_turn(&slot, turn.as_deref(), &input) {
            return Err(Error::Fenced);
        }
        let disposition = match state.as_str() {
            "effect_unknown" => Disposition::EffectUnknown {
                code: format!("effect_unknown:{attempt}"),
            },
            "cancelled" => Disposition::StoppedByUser,
            "answered" | "waiting_children" => Disposition::Completed,
            "failed" if slot.slot_phase == ExecutionSlotPhase::Stopping => {
                Disposition::StoppedByUser
            }
            "failed" => Disposition::Failed {
                code: self
                    .failure
                    .clone()
                    .or(failure)
                    .unwrap_or_else(|| "execution_failed".into()),
            },
            _ => return Err(Error::Fenced),
        };
        // The old parent lease itself prohibits a new dispatch. Release
        // or freeze that exact lease *before* choosing a successor. A
        // sealed reply can only be recovered by its indexed receipt.
        if unsealed {
            let reason = match &disposition {
                Disposition::StoppedByUser => Some("stopped_by_user"),
                Disposition::Failed { code } | Disposition::EffectUnknown { code } => {
                    Some(code.as_str())
                }
                Disposition::Completed => None,
            };
            if let Some(reason) = reason {
                MatterKernelV10::reconcile_failed_wake_in_tx(
                    db,
                    f,
                    &self.logical,
                    attempt,
                    reason,
                )?;
            }
        }
        let engine_kind = DeliveryEngineKind::parse(&engine)?;
        let outcome = finish(db, f, &self.logical, &self.epoch, engine_kind, disposition)?;
        record_reservation(db, f, &self.bot, &outcome)?;
        Ok(outcome)
    }
}

// Direct admission reserves the lane before the provider has a turn id.
// Never clear another input's reservation on a preparation failure.
fn owns_turn(slot: &v11::WorkerSchedulerSlot, turn: Option<&str>, input: &str) -> bool {
    slot.active_turn_id.as_deref() == turn
        || (turn.is_none()
            && matches!(
                slot.slot_phase,
                ExecutionSlotPhase::Preparing | ExecutionSlotPhase::Stopping
            )
            && slot
                .active_turn_id
                .as_deref()
                .and_then(|id| id.strip_prefix("input-"))
                == Some(input))
}

fn finish(
    db: &Connection,
    f: Fence,
    logical: &str,
    epoch: &str,
    engine: DeliveryEngineKind,
    disposition: Disposition,
) -> Result<FinalizeAndAdvanceOutcome> {
    v11::scheduler::finalize_finished_attempt(
        db,
        &FinalizeAndAdvanceCmd {
            scope: f.workspace.to_owned(),
            target_kind: MainChat,
            target_id: logical.to_owned(),
            engine_kind: engine,
            supports_mid_turn_steer: engine.default_mid_turn_steer(),
            owner_epoch: epoch.into(),
            claim_owner: format!("main_chat:{epoch}"),
            claim_ttl_ms: 120_000,
            now_ms: f.now,
            max_batch: 1,
            disposition,
        },
    )
}

/// Called inside lease recovery or a fenced startup write. Release only
/// the matching foreground slot, never a successor or an independent worker.
/// This path can retain work or block for proof, never dispatch an input.
pub(super) fn close_interrupted(
    db: &Connection,
    f: Fence,
    attempt: &str,
    startup_epoch: Option<&str>,
) -> Result<()> {
    if !v11::has_v11_schema(db)? {
        return Ok(());
    }
    let row=db.query_row(
        "SELECT a.logical_conversation_id,a.model_turn_id,a.state,a.failure_cause_code,a.input_id
         FROM turn_attempts a JOIN logical_conversations l USING(logical_conversation_id)
         WHERE l.workspace_id=? AND a.attempt_id=? AND a.attempt_kind='foreground'
           AND a.state IN ('failed','cancelled','effect_unknown') AND a.superseded_by_attempt_id IS NULL",
        params![f.workspace,attempt],
        |r|Ok((r.get::<_,String>(0)?,r.get::<_,Option<String>>(1)?,
               r.get::<_,String>(2)?,r.get::<_,Option<String>>(3)?,r.get::<_,String>(4)?))).optional()?;
    let Some((logical, turn, state, failure, input)) = row else {
        return Ok(());
    };
    let slot = v11::read_scheduler_slot(db, f.workspace, MainChat, &logical)?;
    let Some(epoch) = slot
        .owner_epoch
        .as_deref()
        .or(startup_epoch)
        .filter(|e| !e.trim().is_empty())
    else {
        return Ok(());
    };
    if !slot.slot_phase.is_busy()
        || slot.slot_phase == ExecutionSlotPhase::AwaitingApproval
        || !owns_turn(&slot, turn.as_deref(), &input)
        || (turn.is_none()
            && !matches!(
                slot.slot_phase,
                ExecutionSlotPhase::Preparing | ExecutionSlotPhase::Stopping
            ))
        || v11::has_unclaimed_dual_retention(db, f.workspace, &logical)?
        || v11::scheduler::has_claim(db, f.workspace, &logical)?
    {
        return Ok(());
    }
    let Some(head) = v11::get_delivery_head(db, f.workspace, MainChat, &logical)? else {
        return Ok(());
    };
    if head.active_turn_id != slot.active_turn_id
        || head.pending_approval
        || head.superseded_by_run_id.is_some()
    {
        return Ok(());
    }
    let disposition = if state == "effect_unknown" {
        Disposition::EffectUnknown {
            code: format!("effect_unknown:{attempt}"),
        }
    } else if !v11::scheduler::can_advance(db, f.workspace, &logical)? {
        return Ok(());
    } else if state == "cancelled" || slot.slot_phase == ExecutionSlotPhase::Stopping {
        Disposition::StoppedByUser
    } else {
        Disposition::Failed {
            code: failure.unwrap_or_else(|| "interrupted".to_owned()),
        }
    };
    let outcome = finish(db, f, &logical, epoch, head.engine_kind, disposition)?;
    if matches!(outcome, FinalizeAndAdvanceOutcome::ClaimedNextUser { .. }) {
        return Err(Error::Conflict);
    }
    Ok(())
}

/// Keep the outcome private through COMMIT. A replay of write_tx skips the
/// mutation closure and therefore cannot publish a second dispatch.
pub(super) struct PendingEnd<'a> {
    job: Option<&'a mut MainChatEnd>,
    decision: Option<Box<FinalizeAndAdvanceOutcome>>,
}

impl<'a> PendingEnd<'a> {
    pub(super) fn new(job: Option<&'a mut MainChatEnd>) -> Self {
        Self {
            job,
            decision: None,
        }
    }
    pub(super) fn prepare(&mut self, db: &Connection, f: Fence, attempt: &str) -> Result<()> {
        if let Some(end) = &self.job {
            self.decision = Some(Box::new(end.decide(db, f, attempt)?));
        }
        Ok(())
    }
    pub(super) fn committed(self) {
        if let (Some(job), Some(decision)) = (self.job, self.decision) {
            job.decision = Some(decision);
        }
    }
}

pub(super) fn commit(
    tx: rusqlite::Transaction<'_>,
    c: ForegroundExecution,
    end: Option<&mut MainChatEnd>,
) -> Result<()> {
    let mut pending = PendingEnd::new(end);
    pending.prepare(&tx, c.fence, c.attempt)?;
    if pending.decision.is_some() {
        c.fence.advance(&tx)?;
    }
    tx.commit()?;
    pending.committed();
    Ok(())
}
mod startup;
pub(super) use startup::{check_reservation_writer, record_reservation};

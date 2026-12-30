//! A committed reservation can outlive the task which would deliver it.
//! Only the scoped desktop route has a single receiver: D09 changes the
//! exact claimed row and admits the input together, *before* model launch.
//! Pin that reservation in the existing operation journal. A legacy claim,
//! elapsed time or missing attempt alone never proves non-delivery.
use super::*;
use v11::{
    DeliveryStatus, QueueDrainPolicy, WorkerDeliveryHead, WorkerDeliveryRow, WorkerSchedulerSlot,
};

const METHOD: &str = "desktop-main-chat-reservation";
const PRINCIPAL: &str = "system:queue";

fn key(row: &WorkerDeliveryRow) -> Result<String> {
    Ok(hash(&serde_json::to_vec(&(
        METHOD,
        &row.target_id,
        &row.delivery_id,
        row.version,
    ))?))
}

// Retain only an identity and digest, not a second copy of any user input.
fn fingerprint(
    db: &Connection,
    bot: &str,
    writer: &str,
    slot: &WorkerSchedulerSlot,
    head: &WorkerDeliveryHead,
    row: &WorkerDeliveryRow,
) -> Result<Option<String>> {
    let current = foreground::head(db, &row.scope, bot, &row.target_id)?;
    let Some(runtime) = current.runtime else {
        return Ok(None);
    };
    let mut digest = Sha256::new();
    serde_json::to_writer(
        &mut digest,
        &(
            METHOD,
            bot,
            writer,
            slot,
            head,
            row,
            current.generation,
            current.boundary_id,
            runtime,
        ),
    )?;
    Ok(Some(format!("{:x}", digest.finalize())))
}

fn reservation(db: &Connection, row: &WorkerDeliveryRow) -> Result<Option<(String, String)>> {
    Ok(db
        .query_row(
            "SELECT fingerprint,receipt_json FROM control_operations
        WHERE scope=? AND principal=? AND operation_id=? AND method=?
        AND state='committed' AND subject_id=?",
            params![row.scope, PRINCIPAL, key(row)?, METHOD, row.target_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?)
}

// Slot ownership may not have been reconciled yet when the workspace
// writer changes. Neither an old admission nor its rollback may win then.
pub(in crate::matter::v10) fn check_reservation_writer(
    db: &Connection,
    row: &WorkerDeliveryRow,
    now: i64,
) -> Result<()> {
    let Some((_, writer)) = reservation(db, row)? else {
        return Ok(());
    };
    let (owner, generation) =
        serde_json::from_str::<(String, i64)>(&writer).map_err(|_| Error::Fenced)?;
    Fence {
        workspace: &row.scope,
        owner: &owner,
        generation,
        now,
    }
    .check(db)
}

pub(in crate::matter::v10) fn record_reservation(
    db: &Connection,
    f: Fence,
    bot: &str,
    outcome: &FinalizeAndAdvanceOutcome,
) -> Result<()> {
    let FinalizeAndAdvanceOutcome::ClaimedNextUser {
        slot,
        head,
        claimed,
    } = outcome
    else {
        return Ok(());
    };
    let [row] = &claimed[..] else {
        return Err(Error::Corrupt);
    };
    if !actor::send_record::original_desktop_row(db, bot, row, slot.state_revision)? {
        return Ok(());
    }
    let writer = serde_json::to_string(&(f.owner, f.generation))?;
    let Some(digest) = fingerprint(db, bot, &writer, slot, head, row)? else {
        return Ok(());
    };
    one(db.execute(
        "INSERT INTO control_operations(scope,principal,operation_id,method,
        fingerprint,state,subject_id,receipt_json,updated_at_ms)
        VALUES(?,?,?,?,?,'committed',?,?,?)",
        params![
            f.workspace,
            PRINCIPAL,
            key(row)?,
            METHOD,
            digest,
            row.target_id,
            writer,
            f.now
        ],
    )?)
}

fn proved_unadmitted(
    db: &Connection,
    f: Fence,
    bot: &str,
    logical: &str,
    epoch: &str,
    slot: &WorkerSchedulerSlot,
) -> Result<Option<WorkerDeliveryRow>> {
    if slot.slot_phase != ExecutionSlotPhase::Preparing
        || slot.drain_policy != QueueDrainPolicy::Auto
        || slot.pause_reason.is_some()
        || slot.has_visible_text
        || slot.active_turn_id.is_some()
        || slot
            .owner_epoch
            .as_deref()
            .is_none_or(|s| s.is_empty() || s == epoch)
        || !v11::scheduler::may_advance_tray(db, f.workspace, logical)?
        || v11::has_unclaimed_dual_retention(db, f.workspace, logical)?
    {
        return Ok(None);
    }
    let snap = v11::read_projected_slot_snapshot(db, f.workspace, MainChat, logical)?;
    let Some(head) = &snap.head else {
        return Ok(None);
    };
    let mut claims = snap
        .items
        .iter()
        .filter(|r| r.delivery_status == DeliveryStatus::Claimed);
    let Some(row) = claims.next() else {
        return Ok(None);
    };
    if claims.next().is_some()
        || row.ack_unknown_risk
        || row.interrupt_requested
        || row.delivery_mode == Some(v11::DeliveryMode::SteeredLive)
        || row.acked_turn_id.is_some()
        || row.linked_event_id.is_some()
        || row.coalesced_into_id.is_some()
        || row.claim_lease_until.is_none_or(|until| until <= f.now)
        || head.pending_approval
        || head.superseded_by_run_id.is_some()
        || head.session_id.as_deref() != Some(logical)
    {
        return Ok(None);
    }
    match actor::send_record::verify_tray_rows(db, bot, &snap) {
        Ok(()) => {}
        Err(Error::Fenced) => return Ok(None),
        Err(err) => return Err(err),
    }
    let Some((prior, writer)) = reservation(db, row)? else {
        return Ok(None);
    };
    let Ok((owner, generation)) = serde_json::from_str::<(String, i64)>(&writer) else {
        return Ok(None);
    };
    if owner.is_empty()
        || generation <= 0
        || generation >= f.generation
        || fingerprint(db, bot, &writer, slot, head, row)?.as_ref() != Some(&prior)
        || db
            .prepare(
                "SELECT 1 FROM input_admissions WHERE logical_conversation_id=?1 AND input_id=?2
          UNION ALL SELECT 1 FROM turn_attempts WHERE logical_conversation_id=?1 AND input_id=?2
          UNION ALL SELECT 1 FROM timeline_outbox WHERE target_logical_conversation_id=?1
          AND entity_kind='input' AND (entity_id=?3 OR payload_json->>'input'=?2)",
            )?
            .exists(params![
                logical,
                row.delivery_id,
                hash(&serde_json::to_vec(&(logical, &row.delivery_id))?)
            ])?
    {
        return Ok(None);
    }
    Ok(Some(row.clone()))
}

impl MatterKernelV10 {
    /// Acquire the successor in the same startup write as reconciliation.
    /// A repeated scan in this daemon cannot publish the reservation twice.
    pub fn recover_main_chat_startup(
        &mut self,
        f: Fence,
        bot: &str,
        logical: &str,
        epoch: &str,
    ) -> Result<Option<FinalizeAndAdvanceOutcome>> {
        let db = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        f.check(&db)?;
        if epoch.trim().is_empty() || !db.prepare(
            "SELECT 1 FROM logical_conversations WHERE workspace_id=? AND bot_id=? AND logical_conversation_id=?"
        )?.exists(params![f.workspace,bot,logical])? {return Err(Error::Fenced)}
        let before = db.total_changes();
        let slot = v11::read_scheduler_slot(&db, f.workspace, MainChat, logical)?;
        // Older writers persisted the exit before releasing the slot. An
        // authenticated stop or failure takes precedence over a zombie reset.
        if slot.owner_epoch.as_deref() != Some(epoch)
            && slot.slot_phase.is_busy()
            && let Some(turn) = slot.active_turn_id.as_deref()
        {
            let mut stmt = db.prepare(
                "SELECT attempt_id FROM turn_attempts
                WHERE logical_conversation_id=?1 AND attempt_kind='foreground'
                AND (model_turn_id=?2 OR (model_turn_id IS NULL AND 'input-'||input_id=?2))
                AND superseded_by_attempt_id IS NULL LIMIT 2",
            )?;
            let ids = stmt
                .query_map(params![logical, turn], |r| r.get::<_, String>(0))?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            match &ids[..] {
                [id] => close_interrupted(&db, f, id, Some(epoch))?,
                [] => {}
                _ => return Err(Error::Fenced),
            }
        }
        let prior = proved_unadmitted(&db, f, bot, logical, epoch, &slot)?;
        if let Some(row) = &prior {
            Self::return_unadmitted(&db, row, ClaimReturn::Restart(epoch), f.now)?;
        }
        let ready =
            v11::scheduler::startup_slots(&db, Some(f.workspace), Some(logical), epoch, f.now)?;
        let result = if prior.is_some() || !ready.is_empty() {
            let head = v11::get_delivery_head(&db, f.workspace, MainChat, logical)?
                .ok_or(Error::Corrupt)?;
            let next = v11::finalize_and_advance(
                &db,
                &FinalizeAndAdvanceCmd {
                    scope: f.workspace.into(),
                    target_kind: MainChat,
                    target_id: logical.into(),
                    engine_kind: head.engine_kind,
                    supports_mid_turn_steer: head.supports_mid_turn_steer,
                    owner_epoch: epoch.into(),
                    claim_owner: format!("main_chat:{epoch}"),
                    claim_ttl_ms: 120_000,
                    now_ms: f.now,
                    max_batch: 1,
                    disposition: Disposition::Completed,
                },
            )?;
            if let Some(row) = prior
                && !matches!(&next, FinalizeAndAdvanceOutcome::ClaimedNextUser {claimed, ..}
                    if claimed.len()==1 && claimed[0].delivery_id==row.delivery_id)
            {
                return Err(Error::Conflict);
            }
            record_reservation(&db, f, bot, &next)?;
            Some(next)
        } else {
            None
        };
        if db.total_changes() != before {
            f.advance(&db)?;
        }
        db.commit()?;
        Ok(result)
    }
}

//! Scoped tray mutations use the original writer and its control record.
//! A lookup returns the first answer and never a runnable claim.
use super::hash;
use crate::matter::{
    MatterQuery, MatterRead, MatterStore, MatterStoreError as E, MatterStoreResult as Stored,
    MatterWrite, v11,
};
use peer_protocol::delivery_receipt::{
    QueueDrainPolicyWire as Drain, QueuedAttachmentMeta, TrayAction, TrayChange, TrayKey,
    TrayReceipt, WorkerDeliveryTargetKind as Target, tray_digest,
};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use v11::{
    DeliveryStatus as Status, DeliveryTargetKind as Kind, ExecutionSlotPhase as Phase,
    WorkerDeliveryRow as Row,
};

mod proof;
mod returned;
pub(super) use proof::History;
use proof::Record;
pub(super) use returned::record_return;

const OWNER: &str = "owner:desktop";

fn kind(target: Target) -> Kind {
    match target {
        Target::MainChat => Kind::MainChat,
        Target::MatterRun => Kind::MatterRun,
        Target::StandaloneWorker => Kind::StandaloneWorker,
    }
}

fn material(row: &Row) -> Stored<String> {
    if row.body_sha256 != v11::body_sha256_hex(&row.body_text) {
        return Err(E::Invalid);
    }
    if row.target_kind == Kind::MainChat
        && row.sender_ref == OWNER
        && let Some(original) =
            peer_protocol::delivery_receipt::MainChatOriginal::decode(&row.attachments_json)
    {
        if row.body_text.trim().is_empty() && original.attachments.is_empty() {
            return Err(E::Invalid);
        }
        return Ok(peer_protocol::delivery_receipt::original_tray_digest(
            &row.body_text,
            &original,
        ));
    }
    let parts: Vec<QueuedAttachmentMeta> = serde_json::from_str(&row.attachments_json)?;
    if parts.len() > 100
        || (row.body_text.trim().is_empty() && parts.is_empty())
        || parts.iter().any(|p| {
            p.kind != "image"
                || p.id.is_empty()
                || p.path.is_some()
                || p.size_bytes.is_none_or(|n| n == 0)
                || p.data_url.as_deref().is_none_or(str::is_empty)
        })
    {
        return Err(E::Invalid);
    }
    Ok(tray_digest(&row.body_text, &parts))
}

impl MatterQuery<Option<TrayReceipt>> {
    pub fn original_tray_change(key: TrayKey) -> Self {
        Self::new(move |r| r.tray_answer(&key))
    }
}

impl MatterRead<'_> {
    fn tray_answer(&self, key: &TrayKey) -> Stored<Option<TrayReceipt>> {
        if !key.valid()
            || self.scope != key.workspace_id
            || self.version != 10
            || !self.is_registered_parent(&key.registration_id, &key.logical_conversation_id)?
            || !self
                .db
                .prepare("SELECT 1 FROM caller WHERE bot=?")?
                .exists([&key.registration_id])?
        {
            return Err(E::SessionOwned);
        }
        let stored: Option<(String, String, String, String, String)> = self
            .db
            .query_row(
                "SELECT method,subject_id,state,fingerprint,receipt_json FROM control_operations
             WHERE scope=? AND principal=? AND operation_id=?",
                params![self.scope, OWNER, key.operation_id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
            )
            .optional()?;
        let Some((method, target, state, fp, raw)) = stored else {
            return Ok(None);
        };
        if method != key.action.method() || target != key.target_id || state != "committed" {
            return Err(E::OperationConflict);
        }
        let record = Record::parse(&raw, &fp)?;
        if !record.answer.matches(key) {
            return Err(E::OperationConflict);
        }
        if key.action == TrayAction::WithdrawToEdit {
            // The receipt points at the retained row. A receipt without
            // that exact whole material cannot hand a draft to an editor.
            let original = &record.answer.original;
            let row = v11::get_delivery_by_id(self.db, &original.queue_id)
                .map_err(|_| E::Unavailable)?
                .ok_or(E::NotFound)?;
            if row.scope != self.scope
                || row.target_kind != kind(key.target_kind)
                || row.target_id != key.target_id
                || row.delivery_status != Status::Cancelled
                || row.claim_owner.is_some()
                || row.claim_lease_until.is_some()
                || row.acked_turn_id.is_some()
                || row.coalesced_into_id.is_some()
                || row.version != record.answer.version as i64
                || row.seq != original.seq as i64
                || row.priority_rank != original.priority_rank
                || material(&row)? != original.content_sha256
            {
                return Err(E::Invalid);
            }
            History::read(
                self.db,
                self.scope,
                row.target_kind,
                &row.target_id,
                &key.registration_id,
            )?
            .version(&row)?;
        }
        Ok(Some(record.answer))
    }

    fn tray_snapshot(&self, key: &TrayKey) -> Stored<v11::ProjectedSlotSnapshot> {
        let reg = key.registration_id.clone();
        let target = key.target_id.clone();
        match key.target_kind {
            Target::MainChat => {
                let snap =
                    v11::read_projected_slot_snapshot(self.db, self.scope, Kind::MainChat, &target)
                        .map_err(|_| E::Unavailable)?;
                super::actor::send_record::verify_tray_rows(self.db, &reg, &snap)
                    .map_err(|_| E::Invalid)?;
                Ok(snap)
            }
            Target::MatterRun => {
                let snap =
                    MatterQuery::scoped_matter_queue(reg.clone(), target).in_snapshot(self)?;
                let mid = snap
                    .head
                    .as_ref()
                    .and_then(|h| h.matter_id.as_deref())
                    .ok_or(E::Invalid)?;
                if self.matter_logical_parent(&reg, mid)? != key.logical_conversation_id {
                    return Err(E::SessionOwned);
                }
                Ok(snap)
            }
            Target::StandaloneWorker => {
                let snap = MatterQuery::scoped_standalone_queue(reg, target).in_snapshot(self)?;
                self.check_standalone_parent(&key.target_id, &key.logical_conversation_id)?;
                Ok(snap)
            }
        }
    }
}

impl MatterStore {
    /// Hold the authenticated sender, current permission and original
    /// registration through COMMIT. Replays can never acquire a second turn.
    pub fn change_tray<G>(
        &self,
        request: &TrayChange,
        owner_epoch: &str,
        pin: impl FnOnce() -> Option<G>,
    ) -> Stored<(TrayReceipt, Option<Row>)> {
        if !request.valid() || owner_epoch.is_empty() || self.registration.is_none() {
            return Err(E::Invalid);
        }
        self.pinned_command(
            &request.key.workspace_id,
            || pin().ok_or(E::SessionOwned),
            |tx| tx.commit_tray_change(request, owner_epoch),
            |_| {},
        )
    }
}

impl MatterWrite<'_> {
    fn commit_tray_change(
        &self,
        req: &TrayChange,
        owner_epoch: &str,
    ) -> Stored<(TrayReceipt, Option<Row>)> {
        let key = &req.key;
        if let Some(answer) = self.tray_answer(key)? {
            if &answer.original != req {
                return Err(E::OperationConflict);
            }
            return Ok((answer, None));
        }
        let db = self.db;
        let scope = self.scope;
        let kind = kind(key.target_kind);
        let id = &key.target_id;
        if db
            .prepare(
                "SELECT 1 FROM worker_deliveries WHERE delivery_id=?1 UNION ALL
            SELECT 1 FROM input_admissions WHERE input_id=?1 UNION ALL
            SELECT 1 FROM matter_idempotency WHERE scope=?2 AND operation_id=?1",
            )?
            .exists(params![key.operation_id, scope])?
        {
            return Err(E::OperationConflict);
        }
        let snap = self.tray_snapshot(key)?;
        let head = snap.head.as_ref().ok_or(E::NotFound)?;
        let slot = &snap.slot;
        let policy = match req.drain_policy {
            Drain::Auto => v11::QueueDrainPolicy::Auto,
            Drain::PausedAfterStop => v11::QueueDrainPolicy::PausedAfterStop,
            Drain::PausedAfterFailure => v11::QueueDrainPolicy::PausedAfterFailure,
        };
        if !db.prepare("SELECT 1 FROM worker_scheduler_slots WHERE scope=? AND target_kind=? AND target_id=? AND state_revision=? AND state_revision>0")?
            .exists(params![scope,kind.as_str(),id,slot.state_revision])?
            || slot.state_revision!=req.state_revision as i64 || head.current_epoch!=req.epoch as i64
            || slot.active_turn_id!=req.active_turn_id || slot.drain_policy!=policy
            || slot.pause_reason!=req.pause_reason || head.version<=0 || head.pending_approval
            || head.superseded_by_run_id.is_some()
            || matches!(head.state,v11::DeliveryHeadState::EffectUnknown | v11::DeliveryHeadState::Superseded)
            || matches!(slot.slot_phase,Phase::Stopping|Phase::RecoveryBlocked|Phase::AwaitingApproval|Phase::Preparing)
            || (kind==Kind::MainChat && slot.owner_epoch.as_deref().is_some_and(|v|v!=owner_epoch)) {
            return Err(E::SessionOwned);
        }
        let row = snap
            .items
            .iter()
            .find(|r| r.delivery_id == req.queue_id)
            .ok_or(E::NotFound)?;
        if row.delivery_status != Status::Queued
            || row.version != req.version as i64
            || row.seq != req.seq as i64
            || row.priority_rank != req.priority_rank
            || row.claim_owner.is_some()
            || row.claim_lease_until.is_some()
            || row.acked_turn_id.is_some()
            || row.coalesced_into_id.is_some()
            || row.target_kind != kind
            || row.target_id != *id
            || material(row)? != req.content_sha256
        {
            return Err(E::OperationConflict);
        }
        let now = chrono::Utc::now().timestamp_millis();
        let mut claim = None;
        match key.action {
            TrayAction::Cancel | TrayAction::WithdrawToEdit => {
                if db.execute("UPDATE worker_deliveries SET delivery_status='cancelled',version=version+1,updated_at=?
                  WHERE scope=? AND target_kind=? AND target_id=? AND delivery_id=? AND delivery_status='queued'
                  AND version=? AND claim_owner IS NULL",params![now,scope,kind.as_str(),id,req.queue_id,row.version])?!=1 {
                    return Err(E::OperationConflict)
                }
                v11::reset_drain_policy_if_empty(db, scope, kind, id, now)
                    .map_err(|_| E::Invalid)?;
            }
            TrayAction::SendNow => {
                if slot.slot_phase != Phase::StreamingOrTools
                    || head.state != v11::DeliveryHeadState::Running
                    || head.active_turn_id != req.active_turn_id
                    || snap
                        .items
                        .iter()
                        .any(|r| r.delivery_status != Status::Queued)
                    || (head.supports_mid_turn_steer
                        && head.engine_kind == v11::DeliveryEngineKind::Codex)
                {
                    return Err(E::SessionOwned);
                }
                let rank = snap
                    .items
                    .iter()
                    .map(|r| r.priority_rank)
                    .max()
                    .ok_or(E::NotFound)?
                    .checked_add(10)
                    .ok_or(E::Invalid)?
                    .max(1000);
                if db.execute("UPDATE worker_deliveries SET priority_rank=?,version=version+1,updated_at=?
                  WHERE scope=? AND target_kind=? AND target_id=? AND delivery_id=? AND delivery_status='queued'
                  AND version=? AND claim_owner IS NULL",params![rank,now,scope,kind.as_str(),id,req.queue_id,row.version])?!=1 {
                    return Err(E::OperationConflict)
                }
                v11::bump_slot_revision(db, scope, kind, id, now).map_err(|_| E::Invalid)?;
            }
            TrayAction::ResumeQueue => {
                if kind != Kind::MainChat
                    || slot.slot_phase != Phase::Idle
                    || snap.items.first() != Some(row)
                    || snap
                        .items
                        .iter()
                        .any(|r| r.delivery_status != Status::Queued)
                {
                    return Err(E::SessionOwned);
                }
                v11::resume_queue_policy(db, scope, kind, id, now).map_err(|_| E::SessionOwned)?;
                let out = v11::finalize_and_advance(
                    db,
                    &v11::FinalizeAndAdvanceCmd {
                        scope: scope.into(),
                        target_kind: kind,
                        target_id: id.clone(),
                        engine_kind: head.engine_kind,
                        supports_mid_turn_steer: head.supports_mid_turn_steer,
                        owner_epoch: owner_epoch.into(),
                        claim_owner: format!("main_chat:{owner_epoch}"),
                        claim_ttl_ms: 120_000,
                        now_ms: now,
                        max_batch: 1,
                        disposition: v11::FinalizeTurnDisposition::Completed,
                    },
                )
                .map_err(|_| E::SessionOwned)?;
                super::main_chat_end::record_reservation(
                    db,
                    self.fence.ok_or(E::SessionOwned)?,
                    &key.registration_id,
                    &out,
                )
                .map_err(|_| E::Unavailable)?;
                let v11::FinalizeAndAdvanceOutcome::ClaimedNextUser { mut claimed, .. } = out
                else {
                    return Err(E::SessionOwned);
                };
                if claimed.len() != 1 || claimed[0].delivery_id != req.queue_id {
                    return Err(E::OperationConflict);
                }
                claim = claimed.pop();
            }
        }
        let updated = v11::get_delivery_by_id(db, &req.queue_id)
            .map_err(|_| E::Invalid)?
            .ok_or(E::NotFound)?;
        let current = v11::read_scheduler_slot(db, scope, kind, id).map_err(|_| E::Unavailable)?;
        let answer = TrayReceipt {
            original: req.clone(),
            state_revision: current.state_revision.try_into().map_err(|_| E::Invalid)?,
            version: updated.version.try_into().map_err(|_| E::Invalid)?,
            priority_rank: updated.priority_rank,
            remaining: v11::count_queued_for_target(db, scope, kind, id)
                .map_err(|_| E::Invalid)?
                .try_into()
                .map_err(|_| E::Invalid)?,
        };
        if !answer.matches(key) || material(&updated)? != req.content_sha256 {
            return Err(E::Invalid);
        }
        Record::save(db, &answer, head.version, now)?;
        if self.tray_answer(key)?.as_ref() != Some(&answer) {
            return Err(E::Invalid);
        }
        Ok((answer, claim))
    }
}

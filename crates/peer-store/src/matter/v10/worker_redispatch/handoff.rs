//! The original session remains the delivery address. A physical run owns
//! exactly one checkpoint input until the real preflight acquires its lease.
use super::*;
use crate::matter::{
    MatterStoreResult as Stored,
    v10::{self, WorkerLaunch},
};

pub(super) fn reserve(
    db: &Connection,
    d: &v11::EnqueueDeliveryCmd,
    matter: &str,
    run: &str,
    epoch: u64,
    now: i64,
) -> Checked<u64> {
    let supports = d.engine_kind.default_mid_turn_steer();
    let head = v11::sync_delivery_head(
        db,
        &v11::SyncHeadCmd {
            scope: d.scope.clone(),
            target_kind: MatterRun,
            target_id: d.target_id.clone(),
            matter_id: Some(matter.into()),
            run_id: Some(run.into()),
            session_id: d.session_id.clone(),
            state: v11::DeliveryHeadState::Settled,
            engine_kind: d.engine_kind,
            supports_mid_turn_steer: supports,
            active_turn_id: None,
            pending_approval: false,
            superseded_by_run_id: None,
            now_ms: now,
        },
    )?;
    let seq = u64::try_from(head.next_seq).map_err(|_| Issue::Invalid)?;
    let event = if d.sender_kind == Sender::User {
        Some(
            v11::record_user_matter_followup_and_reset_retries(
                db,
                &d.scope,
                matter,
                run,
                &d.delivery_id,
                &d.sender_ref,
                &d.body_text,
                now,
            )?
            .ok_or(Issue::Stale)?,
        )
    } else {
        None
    };
    if db.execute("UPDATE worker_delivery_heads SET current_epoch=?1,next_seq=next_seq+1,version=version+1
        WHERE scope=?2 AND target_kind='matter_run' AND target_id=?3 AND version=?4 AND next_seq=?5",
        params![epoch,d.scope,d.target_id,head.version,seq])?!=1 { return Err(Issue::Stale); }
    db.execute("INSERT INTO worker_deliveries(delivery_id,scope,target_kind,target_id,matter_id,run_id,seq,priority_rank,
        sender_kind,sender_ref,intent,body_text,body_sha256,attachments_json,delivery_status,delivery_mode,target_epoch,
        linked_event_id,claim_owner,claim_lease_until,version,created_at,updated_at)
        VALUES(?1,?2,'matter_run',?3,?4,?5,?6,0,?7,?8,'followup',?9,?10,'[]','claimed','queued_for_next_turn',?11,
        ?12,'checkpoint:'||?5,?13,1,?14,?14)",
        params![d.delivery_id,d.scope,d.target_id,matter,run,seq,d.sender_kind.as_str(),d.sender_ref,
            d.body_text,v11::body_sha256_hex(&d.body_text),epoch,event,now.saturating_add(120_000),now])?;
    v11::set_slot_phase(
        db,
        &d.scope,
        MatterRun,
        &d.target_id,
        Phase::Preparing,
        None,
        Some(false),
        None,
        Some(None),
        None,
        d.engine_kind,
        supports,
        now,
    )?;
    Ok(seq)
}

impl v11::EnqueueDeliveryCmd {
    /// The plan was read outside the writer. A stale busy send must not
    /// overwrite the current physical owner or resurrect an ended worker.
    pub fn verify_active_worker(
        &self,
        db: &Connection,
        epoch: u64,
        generation: &str,
    ) -> v10::Result<()> {
        if self.target_kind!=MatterRun || self.session_id.as_ref()!=Some(&self.target_id)
            || !db.prepare("SELECT 1 FROM authorized_run_slots a
                JOIN worker_checkpoints c USING(run_id)
                JOIN worker_plan_heads h USING(run_id,plan_id)
                WHERE a.scope=?1 AND a.matter_id=?2 AND a.run_id=?3 AND a.session_id=?4 AND a.epoch=?5
                  AND c.resume_json->>'executionGeneration'=?6
                  AND c.resume_json->>'$.workerRuntimeSelection.binding.kind'=?7
                  AND a.state IN ('running','waiting','reserved') AND a.ended_at IS NULL
                  AND NOT EXISTS(SELECT 1 FROM worker_delivery_heads d
                    WHERE d.scope=a.scope AND d.target_kind='matter_run' AND d.target_id=a.session_id
                    AND (d.run_id IS NOT a.run_id OR d.current_epoch!=a.epoch
                        OR d.state IN ('stopping','effect_unknown','superseded')) )")?
                .exists(params![self.scope,self.matter_id,self.run_id,self.target_id,epoch,generation,self.engine_kind.as_str()])?
        {return Err(v10::Error::Fenced)}
        Ok(())
    }
}

impl v11::WorkerDeliveryRow {
    /// Queue capacity can delay a reserved worker beyond a transient claim
    /// lease. Only an exact, still-authorized checkpoint owns that input.
    pub(in crate::matter) fn reserved_checkpoint(&self, db: &Connection) -> v10::Result<bool> {
        let Some(run) = self.run_id.as_deref() else {
            return Ok(false);
        };
        if self.target_kind != MatterRun
            || self.target_epoch <= 0
            || self.claim_owner.as_deref() != Some(&format!("checkpoint:{run}"))
            || self.acked_turn_id.is_some()
            || self.version != 1
            || self.body_sha256 != v11::body_sha256_hex(&self.body_text)
        {
            return Ok(false);
        }
        Ok(db
            .prepare(
                "SELECT 1 FROM authorized_run_slots r
            JOIN worker_checkpoints c USING(run_id)
            JOIN worker_plan_heads h USING(plan_id,run_id)
            JOIN worker_delivery_heads d ON d.scope=r.scope AND d.target_kind='matter_run'
                AND d.target_id=r.session_id AND d.matter_id=r.matter_id AND d.run_id=r.run_id
                AND d.current_epoch=r.epoch
            WHERE r.scope=? AND r.matter_id=? AND r.run_id=? AND r.session_id=? AND r.epoch=?
              AND r.state='reserved' AND r.started_at IS NULL
              AND c.resume_json->>'followUpDeliveryId'=? AND c.resume_json->>'followUpPrompt'=?",
            )?
            .exists(params![
                self.scope,
                self.matter_id,
                run,
                self.target_id,
                self.target_epoch,
                self.delivery_id,
                self.body_text
            ])?)
    }
}

impl MatterWrite<'_> {
    /// The receiver now owns the exact local input. An engine turn id and
    /// confirmation of external effects cannot be inferred from this lease.
    pub(in crate::matter) fn receive_redispatch(&self, p: &WorkerLaunch, now: i64) -> Stored<()> {
        if p.epoch == 0 || !p.is_reserved() {
            return Ok(());
        }
        let expected: Option<String> = self.db.query_row(
            "SELECT resume_json->>'followUpDeliveryId' FROM worker_checkpoints WHERE run_id=?",
            [&p.run],
            |r| r.get(0),
        )?;
        let Some(input) = expected else { return Ok(()) };
        let row = v11::get_delivery_by_id(self.db, &input)
            .map_err(|_| E::Unavailable)?
            .ok_or(E::OperationConflict)?;
        if row.body_sha256!=v11::body_sha256_hex(&row.body_text) || row.attachments_json!="[]" ||
            self.db.execute("UPDATE worker_deliveries SET delivery_status='delivered',claim_owner=NULL,claim_lease_until=NULL,
              updated_at=?1,version=version+1 WHERE delivery_id=?2 AND scope=?3 AND matter_id=?4 AND run_id=?5
              AND target_kind='matter_run' AND target_id=?6 AND target_epoch=?7 AND delivery_status='claimed'
              AND claim_owner='checkpoint:'||?5 AND delivery_mode='queued_for_next_turn' AND version=1 AND acked_turn_id IS NULL
              AND body_text=(SELECT resume_json->>'followUpPrompt' FROM worker_checkpoints WHERE run_id=?5 AND plan_id=?8)
              AND EXISTS(SELECT 1 FROM worker_delivery_heads h WHERE h.scope=?3 AND h.target_kind='matter_run'
                  AND h.target_id=?6 AND h.current_epoch=?7 AND h.run_id=?5 AND h.state='running')",
              params![now,input,self.scope,p.matter,p.run,p.session,p.epoch,p.plan])? != 1
        {return Err(E::OperationConflict)}
        let changed=self.db.execute("UPDATE worker_scheduler_slots SET slot_phase='streaming_or_tools',
            state_revision=state_revision+1,updated_at=? WHERE scope=? AND target_kind='matter_run' AND target_id=?
            AND slot_phase='preparing' AND drain_policy='auto'",params![now,self.scope,p.session])?;
        if changed != 1 {
            return Err(E::OperationConflict);
        }
        Ok(())
    }
}

// A terminal record and its slot must agree even if launch never happened.
pub(in crate::matter::v10) fn close(
    db: &Connection,
    run: &str,
    now: i64,
    cancelled: bool,
) -> v10::Result<Option<String>> {
    if !v11::has_v11_schema(db)? {
        return Ok(None);
    }
    let Some((scope,target,epoch,input))=db.query_row("SELECT r.scope,r.session_id,r.epoch,c.resume_json->>'followUpDeliveryId'
        FROM matter_runs r JOIN worker_checkpoints c USING(run_id) WHERE r.run_id=? AND r.state='settled'
        AND c.resume_json->>'followUpDeliveryId' IS NOT NULL",[run],|r|Ok((r.get::<_,String>(0)?,r.get::<_,String>(1)?,r.get::<_,i64>(2)?,r.get::<_,String>(3)?))).optional()? else {return Ok(None)};
    db.execute(
        "UPDATE worker_deliveries SET delivery_status=?5,claim_owner=NULL,claim_lease_until=NULL,
        updated_at=?1,version=version+1 WHERE delivery_id=?2 AND run_id=?3 AND target_epoch=?4
        AND delivery_status='claimed' AND claim_owner='checkpoint:'||?3 AND acked_turn_id IS NULL",
        params![
            now,
            input,
            run,
            epoch,
            if cancelled { "cancelled" } else { "failed" }
        ],
    )?;
    let head = v11::get_delivery_head(db, &scope, MatterRun, &target)?;
    if let Some(h) = head
        && h.current_epoch == epoch
        && h.run_id.as_deref() == Some(run)
        && v11::read_scheduler_slot(db, &scope, MatterRun, &target)?.slot_phase
            != Phase::RecoveryBlocked
    {
        v11::set_slot_phase(
            db,
            &scope,
            MatterRun,
            &target,
            Phase::Idle,
            None,
            Some(false),
            None,
            None,
            None,
            h.engine_kind,
            h.supports_mid_turn_steer,
            now,
        )?;
    }
    Ok(Some(target))
}

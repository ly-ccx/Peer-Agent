//! Proofs admit a *different* instruction. They never consume the original
//! mail, accept its effects, or submit the old delivery again.
use super::*;

pub(in crate::matter::v10) struct FailedReport {
    run: String,
    seq: i64,
}
impl FailedReport {
    pub(in crate::matter::v10) fn run(&self) -> &str {
        &self.run
    }
    pub(in crate::matter::v10) fn seq(&self) -> i64 {
        self.seq
    }

    pub(super) fn check(db: &Connection, run: &str, now: i64) -> Checked<Option<Self>> {
        let outstanding: i64 = db.query_row(
            "SELECT count(*) FROM worker_mailbox WHERE run_id=? AND state NOT IN ('acked','cancelled')",
            [run], |r| r.get(0))?;
        if outstanding == 0 {
            return Ok(None);
        }
        if outstanding != 1 {
            return Err(Issue::Report);
        }
        let mut q = db.prepare(include_str!("failed_report.sql"))?;
        let mut rows = q.query(params![run, now])?;
        let row = rows.next()?.ok_or(Issue::Report)?;
        let raw: String = row.get(0)?;
        let digest: String = row.get(1)?;
        let seq = row.get(2)?;
        if hash(raw.as_bytes()) != digest || rows.next()?.is_some() {
            return Err(Issue::Report);
        }
        Ok(Some(Self {
            run: run.into(),
            seq,
        }))
    }
}

pub(super) struct Unstarted {
    delivery: String,
    version: i64,
}
impl Unstarted {
    fn verify(db: &Connection, cmd: &MatterRedispatch<'_>, now: i64) -> Checked<Self> {
        let mut q = db.prepare(include_str!("unstarted.sql"))?;
        let mut rows = q.query(params![cmd.run, now])?;
        let r = rows.next()?.ok_or(Issue::Delivery)?;
        let delivery: String = r.get(0)?;
        let text: String = r.get(1)?;
        let digest: String = r.get(2)?;
        let principal: String = r.get(3)?;
        let operation: String = r.get(4)?;
        let version = r.get(5)?;
        let key = peer_protocol::javascript_json_string(&json!([
            cmd.delivery.scope,
            principal,
            operation
        ]))
        .map_err(|_| Issue::Delivery)?;
        if digest != v11::body_sha256_hex(&text)
            || delivery != format!("workbench-{}", hash(key.as_bytes()))
            || cmd.delivery.delivery_id == delivery
            || cmd.delivery.delivery_id == operation
            || rows.next()?.is_some()
        {
            return Err(Issue::Delivery);
        }
        Ok(Self { delivery, version })
    }

    pub(super) fn check(
        db: &Connection,
        cmd: &MatterRedispatch<'_>,
        now: i64,
    ) -> Checked<Option<Self>> {
        let d = cmd.delivery;
        let slot = v11::read_scheduler_slot(db, &d.scope, MatterRun, &d.target_id)?;
        let head = v11::get_delivery_head(db, &d.scope, MatterRun, &d.target_id)?;
        if slot.drain_policy != v11::QueueDrainPolicy::Auto
            || slot.active_turn_id.is_some()
            || matches!(
                slot.slot_phase,
                Phase::AwaitingApproval | Phase::Stopping | Phase::RecoveryBlocked
            )
            || head.as_ref().is_some_and(|h| {
                h.pending_approval
                    || h.active_turn_id.is_some()
                    || h.superseded_by_run_id.is_some()
                    || h.matter_id != d.matter_id
                    || h.session_id.as_deref() != Some(&d.target_id)
                    || h.run_id.as_deref() != Some(cmd.run)
                    || matches!(
                        h.state,
                        v11::DeliveryHeadState::Stopping
                            | v11::DeliveryHeadState::EffectUnknown
                            | v11::DeliveryHeadState::Superseded
                    )
            })
        {
            return Err(Issue::Delivery);
        }
        if db.prepare("SELECT 1 FROM worker_deliveries WHERE scope=? AND target_kind='matter_run' AND target_id=?
            AND delivery_status IN ('queued','claimed')")?.exists(params![d.scope,d.target_id])?
        {
            return Self::verify(db, cmd, now).map(Some);
        }
        if head.is_some_and(|h| u64::try_from(h.current_epoch).ok() != Some(cmd.epoch)) {
            return Err(Issue::Delivery);
        }
        Ok(None)
    }

    pub(super) fn retire(self, db: &Connection, now: i64) -> Checked<()> {
        if db.execute("UPDATE worker_deliveries SET delivery_status='failed',version=version+1,updated_at=?1,
            claim_owner=NULL,claim_lease_until=NULL WHERE delivery_id=?2 AND delivery_status='claimed'
            AND acked_turn_id IS NULL AND version=?3 AND claim_lease_until<=?1",
            params![now,self.delivery,self.version])? != 1 { return Err(Issue::Delivery); }
        Ok(())
    }
}

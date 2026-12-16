//! A repair is an explicit new worker epoch. Its receipt belongs to the
//! original card, while the new epoch owns all future worktree state.
use super::*;
use crate::matter::{MatterRead, MatterStoreError as E, MatterStoreResult as Stored, MatterWrite};

pub struct RepairCard<'a> {
    pub prior: &'a str,
    pub resource_revision: i64,
    pub digest: &'a str,
    pub receipt: &'a Value,
    pub lifecycle: &'a Value,
    pub binding: &'a Value,
}
impl MatterRead<'_> {
    pub fn repair_receipt(
        &self,
        session: &str,
        operation: &str,
        digest: &str,
    ) -> Stored<Option<Value>> {
        let row=self.db.query_row("SELECT c.fingerprint,c.receipt_json,r.session_id FROM control_operations c
            JOIN matter_runs r ON r.scope=c.scope AND r.run_id=c.subject_id JOIN matter_documents m USING(scope,matter_id)
            WHERE c.scope=? AND c.operation_id=? AND c.method='repair_card' AND c.principal=m.owner_bot_id AND c.state='committed'",
            params![self.scope,operation],|r|Ok((r.get::<_,String>(0)?,r.get::<_,String>(1)?,r.get::<_,String>(2)?))).optional()?;
        row.map(|(fingerprint, receipt, owner)| {
            if fingerprint != digest || owner != session {
                return Err(E::OperationConflict);
            }
            serde_json::from_str(&receipt).map_err(|_| E::Invalid)
        })
        .transpose()
    }
}
impl MatterWrite<'_> {
    pub fn reserve_repair(
        &self,
        p: DispatchPreparation<'_>,
        card: RepairCard<'_>,
        checkpoint: &WorkerCheckpoint,
    ) -> Stored<String> {
        let f = self.fence.ok_or(E::Unavailable)?;
        f.check(self.db).map_err(|_| E::Unavailable)?;
        if p.epoch == 0
            || p.attempt != 1
            || card.digest.is_empty()
            || card.receipt["operationId"] != p.operation
            || card.receipt["status"] != "repairing"
            || self.has_unreconciled_fence(p.matter)?
            || card.lifecycle["handoffOperations"][p.operation]["receipt"] != *card.receipt
            || card.lifecycle["handoffOperations"][p.operation]["digest"] != card.digest
        {
            return Err(E::OperationConflict);
        }
        let (bot,contract,binding)=self.db.query_row("SELECT m.owner_bot_id,r.contract_json,x.resource_json->'deliveryBinding'
            FROM matter_documents m JOIN matter_runs r ON r.run_id=m.active_run_id AND r.scope=m.scope AND r.matter_id=m.matter_id
            JOIN run_resources x ON x.run_id=r.run_id JOIN matter_results t ON t.run_id=r.run_id
            WHERE m.scope=?1 AND m.matter_id=?2 AND m.brief_revision=?3 AND r.run_id=?4 AND r.session_id=?5 AND r.epoch+1=?6
            AND r.state='settled' AND r.ended_at IS NOT NULL AND r.execution_mode='write' AND r.isolation='worktree'
            AND x.resource_revision=?7 AND x.worktree_cleanup_state='live'
            AND t.execution_outcome='completed' AND t.verification_status IN ('passed','skipped')
            AND EXISTS(SELECT 1 FROM control_operations WHERE scope=r.scope AND principal='worker-accept' AND operation_id=t.result_id AND subject_id=r.run_id AND state='committed')
            AND t.finalization_status IN ('completed','no_reply') AND t.timeline_delivery_status IN ('none','acked')
            AND NOT EXISTS(SELECT 1 FROM gate_continuation WHERE matter_id=?2 AND state!='committed')
            AND NOT EXISTS(SELECT 1 FROM matter_runs WHERE matter_id=?2 AND state='effect_unknown')
            AND NOT EXISTS(SELECT 1 FROM control_operations WHERE scope=?1 AND subject_id IN (?2,?4) AND state IN ('pending','unknown'))",
            params![self.scope,p.matter,p.brief_revision,card.prior,p.session,p.epoch,card.resource_revision],
            |r| Ok((r.get::<_,String>(0)?,r.get::<_,String>(1)?,r.get::<_,String>(2)?))).optional()?.ok_or(E::OperationConflict)?;
        if serde_json::from_str::<Value>(&binding).map_err(|_| E::Invalid)? != *card.binding {
            return Err(E::OperationConflict);
        }
        let contract: Value = serde_json::from_str(&contract).map_err(|_| E::Invalid)?;
        let b = card.binding;
        let run = json!({"sessionId":p.session,"attemptNo":1,"briefRevision":p.brief_revision,"planId":checkpoint.plan_id,
          "executionMode":"write","state":"queued","executionContract":contract,"isolation":"worktree",
          "git":{"worktreePath":b["worktreePath"],"isolation":"worktree","baseSha":b["baselineCommit"]},
          "deliveryBinding":b,"worktreeLifecycle":card.lifecycle});
        let operation = p.operation;
        let token = self.begin_worker_preparation(p)?;
        let next = self.reserve_prepared_worker(token, &run, checkpoint)?;
        if self.db.execute("INSERT INTO control_operations VALUES(?,?,?,'repair_card',?,'committed',?,?,?) ON CONFLICT DO NOTHING",
            params![self.scope,bot,operation,card.digest,card.prior,card.receipt.to_string(),f.now])?!=1 ||
            self.db.execute("UPDATE run_resources SET receipt_ref=? WHERE run_id=? AND resource_revision=1 AND receipt_ref IS NULL",params![operation,next])?!=1{return Err(E::OperationConflict)}
        Ok(next)
    }
}

impl MatterWrite<'_> {
    /// Acceptance is a business decision over one immutable result. A
    /// checkpoint or resource writer cannot mint or replace this receipt.
    pub fn accept_worker_result(&self, run: &str, acceptance: &Value) -> Stored<()> {
        let f = self.fence.ok_or(E::Unavailable)?;
        f.check(self.db).map_err(|_| E::Unavailable)?;
        let result = acceptance["resultRevision"].as_str().ok_or(E::Invalid)?;
        if !acceptance["acceptedBy"].is_string() || !acceptance["acceptedAt"].is_string() {
            return Err(E::Invalid);
        }
        let receipt = acceptance.to_string();
        let changed = self.db.execute(
            "INSERT INTO control_operations
            SELECT r.scope,'worker-accept',t.result_id,'accept_result',?1,'committed',r.run_id,?2,?3
            FROM matter_results t JOIN authorized_run_slots r USING(run_id)
            JOIN matter_documents m ON m.matter_id=r.matter_id AND m.scope=r.scope
            WHERE r.scope=?4 AND r.run_id=?5 AND r.state='settled' AND t.result_id=?6
            AND t.execution_outcome='completed' AND t.verification_status IN ('passed','skipped')
            AND r.brief_revision=m.brief_revision ON CONFLICT DO NOTHING",
            params![
                hash(receipt.as_bytes()),
                receipt,
                f.now,
                self.scope,
                run,
                result
            ],
        )?;
        if changed!=1 && !self.db.prepare("SELECT 1 FROM control_operations WHERE scope=? AND principal='worker-accept' AND operation_id=? AND subject_id=? AND receipt_json=? AND state='committed'")?.exists(params![self.scope,result,run,receipt])?{return Err(E::OperationConflict)}
        Ok(())
    }
}

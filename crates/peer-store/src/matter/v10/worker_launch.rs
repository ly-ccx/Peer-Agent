//! A preflight observation grants no authority to execute. Claim re-reads
//! the same registration, slot, plan head and run version under IMMEDIATE.
use super::super::{MatterRead, MatterStoreError as E, MatterStoreResult as Stored};
use rusqlite::params;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkerLaunch {
    pub workspace: String,
    pub bot: String,
    pub logical: String,
    pub matter: String,
    pub plan: String,
    pub session: String,
    pub epoch: u64,
    pub attempt: u64,
    pub run: String,
    version: i64,
    state: String,
    checkpoint_version: i64,
}
impl MatterRead<'_> {
    pub fn registered_logical(&self, bot: &str) -> Stored<String> {
        Ok(self.db.query_row("SELECT logical_conversation_id FROM logical_conversations WHERE workspace_id=? AND bot_id=?",params![self.scope,bot],|r|r.get(0))?)
    }
    pub fn is_registered_parent(&self, bot: &str, parent: &str) -> Stored<bool> {
        Ok(self.db.prepare("SELECT 1 FROM logical_conversations WHERE workspace_id=? AND bot_id=? AND logical_conversation_id=?")?.exists(params![self.scope,bot,parent])?)
    }
    pub fn matter_logical_parent(&self, bot: &str, matter: &str) -> Stored<String> {
        Ok(self.db.query_row("SELECT m.logical_conversation_id FROM matters m JOIN logical_conversations l
           ON l.workspace_id=m.scope AND l.logical_conversation_id=m.logical_conversation_id AND l.bot_id=m.owner_bot_id
           WHERE m.scope=? AND m.owner_bot_id=? AND m.matter_id=?",params![self.scope,bot,matter],|r|r.get(0))?)
    }
    #[allow(clippy::too_many_arguments)]
    pub fn preflight_worker(
        &self,
        bot: &str,
        matter: &str,
        plan: &str,
        session: &str,
        epoch: u64,
        attempt: u64,
    ) -> Stored<WorkerLaunch> {
        let logical = self.matter_logical_parent(bot, matter)?;
        Ok(self.db.query_row("SELECT a.run_id,a.version,a.state,c.version FROM authorized_run_slots a
          JOIN worker_plan_heads h ON h.run_id=a.run_id JOIN worker_checkpoints c ON c.run_id=a.run_id AND c.plan_id=h.plan_id
          WHERE a.scope=? AND a.matter_id=? AND h.plan_id=? AND a.session_id=? AND a.epoch=? AND a.attempt_no=?
          AND a.state IN ('reserved','waiting') AND (a.state='waiting' OR a.started_at IS NULL)
          AND NOT EXISTS(SELECT 1 FROM control_operations o WHERE o.scope=a.scope AND o.subject_id=a.matter_id
           AND o.principal='worker-terminal' AND o.method='termination' AND o.state='committed'
           AND o.receipt_json->>'$[0].run'=a.run_id AND o.receipt_json->>'$[0].version'=a.version)
          AND c.resume_json->>'parentConversationId'=?",
          params![self.scope,matter,plan,session,epoch,attempt,logical],|r|Ok(WorkerLaunch{
            workspace:self.scope.into(),bot:bot.into(),matter:matter.into(),logical:logical.clone(),session:session.into(),plan:plan.into(),epoch,attempt,
            run:r.get(0)?,version:r.get(1)?,state:r.get(2)?,checkpoint_version:r.get(3)?
          }))?)
    }
    pub fn verify_worker_launch(&self, proof: &WorkerLaunch) -> Stored<()> {
        let current = self.preflight_worker(
            &proof.bot,
            &proof.matter,
            &proof.plan,
            &proof.session,
            proof.epoch,
            proof.attempt,
        )?;
        if &current != proof {
            return Err(E::SessionOwned);
        }
        Ok(())
    }
}

impl WorkerLaunch {
    pub fn is_reserved(&self) -> bool {
        self.state == "reserved"
    }
}

impl MatterRead<'_> {
    pub fn active_review(&self, plan: &str, verifier: &str) -> Stored<bool> {
        Ok(self.db.prepare("SELECT 1 FROM review_leases b JOIN matter_results t USING(result_id,review_revision,matter_id)
            JOIN authorized_run_slots a ON a.run_id=t.run_id JOIN worker_plan_heads h ON h.run_id=t.run_id
            JOIN workspace_writer w ON w.workspace_id=t.workspace_id AND w.owner=b.owner AND w.generation=b.generation
            WHERE t.workspace_id=?1 AND h.plan_id=?2 AND b.verifier_id=?3 AND b.state='leased' AND b.lease_until>round(unixepoch('subsec')*1000)
              AND w.mode='active' AND w.lease_until>round(unixepoch('subsec')*1000) AND a.state='settled'")?.exists(params![self.scope,plan,verifier])?)
    }
}

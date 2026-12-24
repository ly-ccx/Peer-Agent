//! Offline-only resource identities. These never create executable Worker state.
use super::*;
use serde::Deserialize;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LegacyResource {
    pub workspace: String,
    pub matter: String,
    pub session: String,
    pub epoch: i64,
    pub attempt: i64,
    pub brief_revision: i64,
    pub plan: String,
    pub worker: String,
    pub generation: String,
    pub native_attempt: String,
    pub stop_digest: String,
    pub contract_digest: String,
    pub origin: String,
    pub repo: String,
    pub common: String,
    pub repo_key: String,
    pub tree: String,
    pub branch: String,
    pub base: String,
    pub target: String,
    pub prior: bool,
    pub cleaned: bool,
    pub cleaned_tip: Option<String>,
    pub interrupted: bool,
    pub scope_failure: bool,
    pub terminal_status: String,
    pub directory_identity: Option<String>,
}
impl LegacyResource {
    fn matches(&self, row: &Value) -> bool {
        let git = &row["git"];
        row["state"] == "settled"
            && row["hostStatus"] == self.terminal_status
            && (!self.scope_failure
                || (self.terminal_status == "failed"
                    && row["failureCode"] == "write_scope_changed"))
            && matches!(self.terminal_status.as_str(), "failed" | "cancelled")
            && row["briefRevision"] == self.brief_revision
            && row["attemptNo"] == self.attempt
            && row["runId"] == self.session
            && row["reportDigest"].is_null()
            && row["resultId"].is_null()
            && row["unknownOutcome"] != true
            && row["effectUnknown"] != true
            && row["workspaceId"] == self.workspace
            && row["sessionId"] == self.session
            && row["followUpEpoch"] == self.epoch
            && row["workerConversationId"] == self.worker
            && row["planId"] == self.plan
            && git["isolation"] == "worktree"
            && git["repo"] == self.repo
            && git["baseSha"] == self.base
            && git["taskBranch"] == self.branch
            && git["baseBranch"] == self.target
            && self.base.len() == 40
            && self.base.bytes().all(|c| c.is_ascii_hexdigit())
            && self.stop_digest.len() == 64
            && self.stop_digest.bytes().all(|c| c.is_ascii_hexdigit())
            && self
                .cleaned_tip
                .as_ref()
                .is_none_or(|t| t.len() == 40 && t.bytes().all(|c| c.is_ascii_hexdigit()))
    }
}
impl MatterKernelV10 {
    pub(in crate::matter::v10) fn import_resources(
        &mut self,
        proofs: &[LegacyResource],
    ) -> Result<()> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut verified = std::collections::BTreeSet::new();
        for source in proofs {
            let mut p = source.clone();
            let Some((run,raw,contract))=tx.query_row("SELECT r.run_id,l.proof_json,r.contract_json FROM matter_runs r JOIN legacy_map l ON l.workspace_id=r.scope AND l.kind='run' AND l.new_id=r.run_id AND l.disposition IN ('unknown','archive')
             WHERE r.scope=? AND r.matter_id=? AND r.session_id=? AND r.epoch=? AND r.attempt_no=? AND r.state='settled' AND r.ended_at>=r.started_at AND r.ended_at>0 AND r.isolation='worktree'
             AND r.brief_revision=? AND r.contract_digest=? AND r.contract_json->>'base_ref'=? AND r.execution_mode='write'
             AND NOT EXISTS(SELECT 1 FROM matter_artifacts a WHERE a.matter_id=r.matter_id AND a.kind='report' AND a.run_id IN (r.session_id,r.run_id))
             AND NOT EXISTS(SELECT 1 FROM matter_results t WHERE t.run_id=r.run_id)
             AND NOT EXISTS(SELECT 1 FROM matter_runs z WHERE z.scope=r.scope AND z.matter_id=r.matter_id AND z.state!='settled')
             AND NOT EXISTS(SELECT 1 FROM control_operations c WHERE c.scope=r.scope AND c.state!='committed')
             AND NOT EXISTS(SELECT 1 FROM matter_run_leases h WHERE h.matter_id=r.matter_id AND h.state!='released')
             AND NOT EXISTS(SELECT 1 FROM worker_fences h WHERE h.scope=r.scope AND h.session_id=r.session_id AND h.disposition!='stopped')
             AND NOT EXISTS(SELECT 1 FROM worker_mailbox b WHERE b.matter_id=r.matter_id AND b.state IN ('unknown','leased'))
             AND NOT EXISTS(SELECT 1 FROM matter_successors s WHERE s.scope=r.scope AND s.phase!='activated')",
             params![p.workspace,p.matter,p.session,p.epoch,p.attempt,p.brief_revision,p.contract_digest,p.base],|r|Ok((r.get::<_,String>(0)?,r.get::<_,String>(1)?,r.get::<_,String>(2)?))).optional()? else {continue};
            let row: Value = serde_json::from_str(&raw)?;
            p.terminal_status = row["hostStatus"].as_str().unwrap_or_default().to_owned();
            if !p.matches(&row) || hash(contract.as_bytes()) != p.contract_digest {
                continue;
            }
            if !verified.insert(run.clone()) {
                return Err(Error::Conflict);
            }
            one(tx.execute("UPDATE legacy_map SET disposition='archive' WHERE workspace_id=? AND kind='run' AND new_id=? AND disposition IN ('unknown','archive')",params![p.workspace,run])?)?;
            let body = serde_json::to_string(&p)?;
            let digest = hash(body.as_bytes());
            let written=tx.execute("INSERT INTO legacy_map VALUES(?,'worktree_resource',?,?,?,?, 'mapped') ON CONFLICT DO NOTHING",params![p.workspace,run,run,digest,body])?;
            if written==0 && !tx.prepare("SELECT 1 FROM legacy_map WHERE workspace_id=? AND kind='worktree_resource' AND old_key=? AND new_id=? AND source_digest=? AND proof_json=?")?.exists(params![p.workspace,run,run,digest,body])?{return Err(Error::DigestConflict)}
        }
        // A resumed candidate must not keep a proof whose source vanished.
        if tx.query_row(
            "SELECT count(*) FROM legacy_map WHERE kind='worktree_resource'",
            [],
            |r| r.get::<_, usize>(0),
        )? != verified.len()
        {
            return Err(Error::DigestConflict);
        }
        tx.commit()?;
        Ok(())
    }

    pub fn legacy_cleanup_resource(
        &self,
        w: &str,
        bot: &str,
        session: &str,
    ) -> Result<Option<LegacyResource>> {
        let tx = self.db.unchecked_transaction()?;
        crate::matter::erasure::check_pending(&tx).map_err(|_| Error::Fenced)?;
        let mut q=tx.prepare("SELECT l.proof_json,l.source_digest,r.matter_id,r.epoch,r.attempt_no,old.proof_json
            FROM matter_runs r JOIN matters m USING(scope,matter_id)
            JOIN workspace_writer w ON w.workspace_id=m.scope AND w.mode='active'
            JOIN legacy_map old ON old.workspace_id=m.scope AND old.kind='run' AND old.disposition='archive' AND old.new_id=r.run_id
            JOIN legacy_map l ON l.workspace_id=m.scope AND l.kind='worktree_resource' AND l.new_id=r.run_id AND l.old_key=r.run_id AND l.disposition='mapped'
            WHERE m.scope=? AND m.owner_bot_id=? AND r.session_id=? AND r.state='settled' AND r.ended_at>=r.started_at AND r.brief_revision=l.proof_json->>'brief_revision' AND r.contract_digest=l.proof_json->>'contract_digest'
            AND NOT EXISTS(SELECT 1 FROM worker_fences h WHERE h.scope=m.scope AND h.session_id=r.session_id AND h.disposition!='stopped')
            AND NOT EXISTS(SELECT 1 FROM matter_runs z WHERE z.scope=m.scope AND (z.session_id=r.session_id AND z.run_id!=r.run_id OR z.matter_id=r.matter_id AND z.state!='settled'))
            AND NOT EXISTS(SELECT 1 FROM control_operations c WHERE c.scope=m.scope AND c.state!='committed' AND c.subject_id=m.matter_id)
            AND NOT EXISTS(SELECT 1 FROM worker_mailbox b WHERE b.matter_id=m.matter_id AND b.state IN ('unknown','leased'))
            AND NOT EXISTS(SELECT 1 FROM matter_run_leases h WHERE h.matter_id=m.matter_id AND h.state!='released')
            AND NOT EXISTS(SELECT 1 FROM gate_continuation g WHERE g.matter_id=m.matter_id AND g.state!='committed')
            AND NOT EXISTS(SELECT 1 FROM dispatch_preparations d WHERE d.matter_id=m.matter_id AND d.state='unknown')
            AND NOT EXISTS(SELECT 1 FROM matter_results t WHERE t.matter_id=m.matter_id AND 'unknown' IN (t.execution_outcome,t.finalization_status,t.timeline_delivery_status,t.verification_status))")?;
        let mut rows = q.query(params![w, bot, session])?;
        let Some(row) = rows.next()? else {
            return Ok(None);
        };
        let raw: String = row.get(0)?;
        let p: LegacyResource = serde_json::from_str(&raw)?;
        if hash(raw.as_bytes()) != row.get::<_, String>(1)?
            || p.workspace != w
            || p.session != session
            || p.matter != row.get::<_, String>(2)?
            || p.epoch != row.get::<_, i64>(3)?
            || p.attempt != row.get::<_, i64>(4)?
            || !p.matches(&serde_json::from_str(&row.get::<_, String>(5)?)?)
            || rows.next()?.is_some()
        {
            return Err(Error::Conflict);
        }
        Ok(Some(p))
    }
}

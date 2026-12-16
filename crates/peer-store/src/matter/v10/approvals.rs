//! A waiting grant holds its attempt identity, but lends the foreground slot.
use super::*;
use peer_protocol::{ConversationDispatchPhase, ConversationExecutionPhase};

pub(super) fn prepared(
    db: &Connection,
    c: ForegroundExecution,
    call: &str,
) -> Result<(i64, String)> {
    let (rev, run) = foreground_state::state(db, c)?.ok_or(Error::Fenced)?;
    let [p] = run.pending_tools.as_slice() else {
        return Err(Error::Fenced);
    };
    if !run.valid()
        || run.phase != ConversationExecutionPhase::Active
        || run.identity.stream_id != c.turn
        || run.identity.conversation_id != c.logical
        || p.tool_call_id != call
        || p.phase != ConversationDispatchPhase::Prepared
        || p.native_process.is_some()
        || p.admission
            .as_ref()
            .is_none_or(|a| a.workspace_id != c.fence.workspace)
        || !run.handles.is_empty()
    {
        return Err(Error::Fenced);
    }
    let (raw,digest):(String,String)=db.query_row("SELECT record_json,digest FROM foreground_execution_records WHERE attempt_id=? AND turn_id=? AND logical_conversation_id=? AND record_json->>'id'=? AND record_json->>'kind'='direct_tool_step' ORDER BY rowid DESC LIMIT 1",params![c.attempt,c.turn,c.logical,p.message_id],|r|Ok((r.get(0)?,r.get(1)?)))?;
    if hash(raw.as_bytes()) != digest {
        return Err(Error::DigestConflict);
    }
    Ok((rev, hash(&serde_json::to_vec(&(p, digest))?)))
}
impl MatterKernelV10 {
    pub fn park_approval(&mut self, c: ForegroundExecution, approval: &Value) -> Result<()> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        c.check(&tx, false)?;
        let call = approval["toolCallId"].as_str().ok_or(Error::Invalid)?;
        let id = approval["approvalId"].as_str().ok_or(Error::Invalid)?;
        let (revision, digest) = prepared(&tx, c, call)?;
        let (_, run) = foreground_state::state(&tx, c)?.ok_or(Error::Fenced)?;
        if approval["turnId"] != c.turn
            || approval["conversationId"] != c.logical
            || approval["workspaceId"] != c.fence.workspace
            || approval["operationArgsDigest"] != run.pending_tools[0].args_digest
            || approval["state"] != "open"
            || id.is_empty()
        {
            return Err(Error::Fenced);
        }
        one(tx.execute("INSERT INTO foreground_approvals(attempt_id,turn_id,tool_call_id,approval_id,prepared_revision,prepared_digest,phase) VALUES(?,?,?,?,?,?,'parked')
        ON CONFLICT(attempt_id,turn_id,tool_call_id) DO UPDATE SET approval_id=excluded.approval_id,
            prepared_revision=excluded.prepared_revision,prepared_digest=excluded.prepared_digest,
            phase='parked',version=version+1 WHERE phase='yielded' AND approval_id<>excluded.approval_id",params![c.attempt,c.turn,call,id,revision,digest])?)?;
        one(tx.execute("UPDATE turn_attempts SET state='parked' WHERE attempt_id=? AND state='running' AND attempt_kind='foreground' AND timeline_message_id IS NULL",[c.attempt])?)?;
        tx.commit()?;
        Ok(())
    }
    pub fn resume_approval(
        &mut self,
        c: ForegroundExecution,
        call: &str,
        id: &str,
    ) -> Result<bool> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        c.check_state(&tx, false, "parked")?;
        let (revision, digest) = prepared(&tx, c, call)?;
        if tx.prepare("SELECT 1 FROM turn_attempts WHERE logical_conversation_id=? AND state IN ('preparing','running') AND attempt_kind='foreground'")?.exists([c.logical])?{return Ok(false)}
        one(tx.execute("UPDATE foreground_approvals SET phase='resumed',version=version+1 WHERE attempt_id=? AND turn_id=? AND tool_call_id=? AND approval_id=? AND phase='parked' AND prepared_revision=? AND prepared_digest=?",params![c.attempt,c.turn,call,id,revision,digest])?)?;
        one(tx.execute(
            "UPDATE turn_attempts SET state='running' WHERE attempt_id=? AND state='parked'",
            [c.attempt],
        )?)?;
        tx.commit()?;
        Ok(true)
    }
    pub fn foreground_lent(&self, l: &str) -> Result<bool> {
        Ok(self.db.prepare("SELECT 1 FROM turn_attempts a JOIN foreground_approvals p USING(attempt_id) WHERE logical_conversation_id=? AND state='parked' AND p.phase='parked' AND NOT EXISTS(SELECT 1 FROM turn_attempts b WHERE b.logical_conversation_id=a.logical_conversation_id AND b.state IN ('preparing','running') AND b.attempt_kind='foreground')")?.exists([l])?)
    }
}

impl MatterKernelV10 {
    /// Revoke the suspended owner before the external host lease is released.
    /// No process liveness inference: only the current owner can surrender.
    pub fn yield_approvals(&mut self, f: Fence) -> Result<()> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        f.check(&tx)?;
        let rows=tx.prepare("SELECT a.attempt_id,a.model_turn_id,a.lease_generation,l.bot_id,l.logical_conversation_id,s.generation,p.tool_call_id,p.approval_id
          FROM turn_attempts a JOIN logical_conversations l USING(logical_conversation_id)
          JOIN foreground_approvals p USING(attempt_id) JOIN foreground_execution_state s ON s.attempt_id=p.attempt_id AND s.turn_id=p.turn_id
          WHERE l.workspace_id=? AND a.lease_owner=? AND a.state='parked' AND p.phase='parked' AND s.phase='running'")?
          .query_map(params![f.workspace,f.owner],|r|Ok((r.get::<_,String>(0)?,r.get::<_,String>(1)?,r.get::<_,i64>(2)?,r.get::<_,String>(3)?,r.get::<_,String>(4)?,r.get::<_,i64>(5)?,r.get::<_,String>(6)?,r.get::<_,String>(7)?)))?.collect::<rusqlite::Result<Vec<_>>>()?;
        for (attempt, turn, lease_generation, bot, logical, generation, call, approval) in rows {
            let c = ForegroundExecution {
                fence: f,
                bot: &bot,
                logical: &logical,
                generation,
                attempt: &attempt,
                turn: &turn,
                lease_generation,
            };
            c.check_state(&tx, false, "parked")?;
            let (rev, digest) = prepared(&tx, c, &call)?;
            one(tx.execute("UPDATE foreground_approvals SET phase='yielded',version=version+1 WHERE attempt_id=? AND turn_id=? AND approval_id=? AND phase='parked' AND prepared_revision=? AND prepared_digest=?",
                params![attempt,turn,approval,rev,digest])?)?;
            one(tx.execute("UPDATE turn_attempts SET lease_until=NULL,version=version+1,lease_generation=lease_generation+1 WHERE attempt_id=? AND state='parked'",[attempt])?)?;
        }
        tx.commit()?;
        Ok(())
    }
    pub fn approval_live(&self, w: &str, l: &str, turn: &str, id: &str, now: i64) -> Result<bool> {
        Ok(self.db.prepare("SELECT 1 FROM foreground_approvals p JOIN turn_attempts a USING(attempt_id)
          JOIN logical_conversations l USING(logical_conversation_id) JOIN workspace_writer w USING(workspace_id)
          WHERE l.workspace_id=? AND l.logical_conversation_id=? AND p.turn_id=? AND p.approval_id=? AND w.mode='active'
            AND w.lease_until>? AND a.lease_until>? AND a.lease_owner=w.owner AND a.state='parked' AND p.phase='parked'")?.exists(params![w,l,turn,id,now,now])?)
    }
}
pub(super) fn transfer(db: &Connection, w: &str, owner: &str, now: i64) -> Result<()> {
    // Unclean takeover cannot establish non-dispatch. Only a deliberate
    // surrender can re-enter admission with the same attempt and model turn.
    db.execute("UPDATE turn_attempts SET state='effect_unknown',version=version+1,updated_at=?2,retryable=0
        WHERE state='running' AND logical_conversation_id IN (SELECT logical_conversation_id FROM logical_conversations WHERE workspace_id=?1)
        AND EXISTS(SELECT 1 FROM foreground_approvals p WHERE p.attempt_id=turn_attempts.attempt_id AND p.phase IN ('resumed','dispatched'))",params![w,now])?;
    db.execute("UPDATE turn_attempts SET state=CASE WHEN lease_until IS NULL AND lease_owner<>?2 AND EXISTS(
        SELECT 1 FROM foreground_approvals p WHERE p.attempt_id=turn_attempts.attempt_id AND p.phase='yielded') THEN 'queued' ELSE 'effect_unknown' END,
        lease_until=NULL,lease_owner=NULL,version=version+1,updated_at=?3 WHERE state='parked' AND logical_conversation_id IN
        (SELECT logical_conversation_id FROM logical_conversations WHERE workspace_id=?1)",params![w,owner,now])?;
    Ok(())
}

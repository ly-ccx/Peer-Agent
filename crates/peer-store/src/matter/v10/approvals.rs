//! A waiting grant holds its attempt identity, but lends the foreground slot.
use super::*;
use peer_protocol::{ConversationDispatchPhase, ConversationExecutionPhase};

pub(super) fn prepared(
    db: &Connection,
    c: ForegroundExecution,
    call: &str,
) -> Result<(i64, String, bool)> {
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
    {
        return Err(Error::Fenced);
    }
    let (raw,digest):(String,String)=db.query_row("SELECT record_json,digest FROM foreground_execution_records WHERE attempt_id=? AND turn_id=? AND logical_conversation_id=? AND record_json->>'id'=? AND record_json->>'kind'='direct_tool_step' ORDER BY rowid DESC LIMIT 1",params![c.attempt,c.turn,c.logical,p.message_id],|r|Ok((r.get(0)?,r.get(1)?)))?;
    if hash(raw.as_bytes()) != digest {
        return Err(Error::DigestConflict);
    }
    if run.handles.is_empty() {
        return Ok((rev, hash(&serde_json::to_vec(&(p, digest))?), true));
    }
    let mut seen = std::collections::HashSet::new();
    for handle in &run.handles {
        let hook = &handle["metadata"]["nativeHook"];
        let process = peer_protocol::conversation_hook_process(handle).ok_or(Error::Fenced)?;
        if hook["event"] != "PreToolUse"
            || !hook["ruleDigest"]
                .as_str()
                .is_some_and(|d| d.len() == 64 && d.bytes().all(|b| b.is_ascii_hexdigit()))
            || !process.valid_conversation(&run.identity)
            || process.owner != run.owner
            || process.tool_call_id != call
            || process.dispatch_id != p.dispatch_id
            || !seen.insert(process.handle_id)
            || peer_protocol::conversation_hook_observation(handle).is_none()
        {
            return Err(Error::Fenced);
        }
    }
    let proof = (
        p,
        digest,
        &run.handles,
        c.fence.owner,
        c.fence.generation,
        c.attempt,
        c.turn,
        c.lease_generation,
    );
    Ok((rev, hash(&serde_json::to_vec(&proof)?), false))
}

fn revoke(db: &Connection, attempt: &str, now: i64) -> Result<()> {
    one(db.execute("UPDATE turn_attempts SET state='effect_unknown',retryable=0,lease_owner=NULL,lease_until=NULL,version=version+1,updated_at=? WHERE attempt_id=? AND state IN ('parked','running')",params![now,attempt])?)?;
    external_exit::diagnose_unknown(
        db,
        attempt,
        peer_protocol::projection::CauseCode::ApprovalUnreconciled,
    )?;
    close_unknown(db, attempt)
}
fn close_unknown(db: &Connection, attempt: &str) -> Result<()> {
    db.execute("UPDATE foreground_approvals SET phase='unknown',version=version+1 WHERE attempt_id=? AND phase NOT IN ('closed','unknown')",[attempt])?;
    db.execute("UPDATE foreground_execution_state SET phase='unknown' WHERE attempt_id=? AND phase='running'",[attempt])?;
    Ok(())
}
impl MatterKernelV10 {
    pub fn park_approval(&mut self, c: ForegroundExecution, approval: &Value) -> Result<()> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        c.check(&tx, false)?;
        let call = approval["toolCallId"].as_str().ok_or(Error::Invalid)?;
        let id = approval["approvalId"].as_str().ok_or(Error::Invalid)?;
        let (_, run) = foreground_state::state(&tx, c)?.ok_or(Error::Fenced)?;
        if approval["turnId"] != c.turn
            || approval["conversationId"] != c.logical
            || approval["workspaceId"] != c.fence.workspace
            || !run
                .pending_tools
                .iter()
                .any(|p| p.tool_call_id == call && approval["operationArgsDigest"] == p.args_digest)
            || approval["state"] != "open"
            || id.is_empty()
        {
            return Err(Error::Fenced);
        }
        let Ok((revision, digest, reissuable)) = prepared(&tx, c, call) else {
            revoke(&tx, c.attempt, c.fence.now)?;
            tx.commit()?;
            return Err(Error::Fenced);
        };
        one(tx.execute("INSERT INTO foreground_approvals(attempt_id,turn_id,tool_call_id,approval_id,prepared_revision,prepared_digest,phase,reissuable) VALUES(?,?,?,?,?,?,'parked',?)
        ON CONFLICT(attempt_id,turn_id,tool_call_id) DO UPDATE SET approval_id=excluded.approval_id,
            prepared_revision=excluded.prepared_revision,prepared_digest=excluded.prepared_digest,
            phase='parked',version=version+1 WHERE phase='yielded' AND reissuable=1 AND excluded.reissuable=1 AND approval_id<>excluded.approval_id",params![c.attempt,c.turn,call,id,revision,digest,reissuable])?)?;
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
        let expected:(i64,String,bool)=tx.query_row("SELECT prepared_revision,prepared_digest,reissuable FROM foreground_approvals WHERE attempt_id=? AND turn_id=? AND tool_call_id=? AND approval_id=? AND phase='parked'",params![c.attempt,c.turn,call,id],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?)))?;
        if prepared(&tx, c, call).ok().as_ref() != Some(&expected) {
            revoke(&tx, c.attempt, c.fence.now)?;
            tx.commit()?;
            return Err(Error::Fenced);
        }
        let (revision, digest, reissuable) = expected;
        if tx.prepare("SELECT 1 FROM turn_attempts WHERE logical_conversation_id=? AND state IN ('preparing','running') AND attempt_kind='foreground'")?.exists([c.logical])?{return Ok(false)}
        one(tx.execute("UPDATE foreground_approvals SET phase='resumed',version=version+1 WHERE attempt_id=? AND turn_id=? AND tool_call_id=? AND approval_id=? AND phase='parked' AND prepared_revision=? AND prepared_digest=? AND reissuable=?",params![c.attempt,c.turn,call,id,revision,digest,reissuable])?)?;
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
        secondary_reads::revoke(&tx, f.workspace, f.now)?;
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
            let Ok((rev, digest, true)) = prepared(&tx, c, &call) else {
                revoke(&tx, &attempt, f.now)?;
                continue;
            };
            one(tx.execute("UPDATE foreground_approvals SET phase='yielded',version=version+1 WHERE attempt_id=? AND turn_id=? AND approval_id=? AND phase='parked' AND reissuable=1 AND prepared_revision=? AND prepared_digest=?",
                params![attempt,turn,approval,rev,digest])?)?;
            one(tx.execute("UPDATE turn_attempts SET lease_until=NULL,version=version+1,lease_generation=lease_generation+1 WHERE attempt_id=? AND state='parked'",[attempt])?)?;
        }
        tx.commit()?;
        Ok(())
    }
    pub fn approval_live(&self, w: &str, l: &str, turn: &str, id: &str, now: i64) -> Result<bool> {
        if self.db.prepare("SELECT 1 FROM external_protocol_approvals p JOIN turn_attempts a USING(attempt_id,logical_conversation_id)
          JOIN logical_conversations l USING(logical_conversation_id,workspace_id,bot_id) JOIN workspace_writer w USING(workspace_id)
          JOIN foreground_execution_state s USING(attempt_id,turn_id,logical_conversation_id)
          WHERE p.workspace_id=?1 AND p.logical_conversation_id=?2 AND p.turn_id=?3 AND p.approval_id=?4 AND p.phase='open'
          AND EXISTS(SELECT 1 FROM input_admissions i WHERE i.logical_conversation_id=p.logical_conversation_id AND i.input_id=a.input_id AND i.generation=p.generation AND i.binding_json->>'$.binding.kind'=CASE p.protocol WHEN 'claude' THEN 'claude_code' ELSE p.protocol END)
          AND a.state='running' AND a.model_turn_id=p.turn_id AND a.timeline_message_id IS NULL AND a.lease_owner=p.host_owner AND a.lease_generation=p.lease_epoch
          AND w.mode='active' AND w.owner=p.host_owner AND w.generation=p.writer_generation AND w.lease_until>?5 AND a.lease_until>?5
          AND s.phase='running' AND s.generation=p.generation")?.exists(params![w,l,turn,id,now])?{return Ok(true)}
        if self.db.prepare("SELECT 1 FROM secondary_read_approvals p JOIN turn_attempts a USING(attempt_id,logical_conversation_id)
          JOIN logical_conversations l USING(logical_conversation_id,workspace_id,bot_id) JOIN workspace_writer w USING(workspace_id)
          JOIN foreground_execution_state s USING(attempt_id,turn_id,logical_conversation_id)
          WHERE p.workspace_id=?1 AND p.logical_conversation_id=?2 AND p.turn_id=?3 AND p.approval_id=?4 AND p.phase='open'
          AND a.state='running' AND a.model_turn_id=p.turn_id AND a.timeline_message_id IS NULL AND a.lease_owner=p.host_owner AND a.lease_generation=p.lease_epoch
          AND w.mode='active' AND w.owner=p.host_owner AND w.generation=p.writer_generation AND w.lease_until>?5 AND a.lease_until>?5
          AND s.phase='running' AND s.generation=p.generation")?.exists(params![w,l,turn,id,now])?{return Ok(true)}
        Ok(self.db.prepare("SELECT 1 FROM foreground_approvals p JOIN turn_attempts a USING(attempt_id)
          JOIN logical_conversations l USING(logical_conversation_id) JOIN workspace_writer w USING(workspace_id)
          WHERE l.workspace_id=? AND l.logical_conversation_id=? AND p.turn_id=? AND p.approval_id=? AND w.mode='active'
            AND w.lease_until>? AND a.lease_until>? AND a.lease_owner=w.owner AND a.state='parked' AND p.phase='parked'")?.exists(params![w,l,turn,id,now,now])?)
    }
}
pub(super) fn transfer(db: &Connection, w: &str, owner: &str, now: i64) -> Result<()> {
    secondary_reads::revoke(db, w, now)?;
    // Unclean takeover cannot establish non-dispatch. Only a deliberate
    // surrender can re-enter admission with the same attempt and model turn.
    let ids=db.prepare("UPDATE turn_attempts SET state='effect_unknown',version=version+1,updated_at=?2,retryable=0
        WHERE state='running' AND logical_conversation_id IN (SELECT logical_conversation_id FROM logical_conversations WHERE workspace_id=?1)
        AND EXISTS(SELECT 1 FROM foreground_approvals p WHERE p.attempt_id=turn_attempts.attempt_id AND p.phase IN ('resumed','dispatched')) RETURNING attempt_id")?.query_map(params![w,now],|r|r.get::<_,String>(0))?.collect::<rusqlite::Result<Vec<_>>>()?;
    for id in ids {
        external_exit::diagnose_unknown(
            db,
            &id,
            peer_protocol::projection::CauseCode::ApprovalUnreconciled,
        )?;
    }
    let ids=db.prepare("UPDATE turn_attempts SET state=CASE WHEN lease_until IS NULL AND lease_owner<>?2 AND EXISTS(
        SELECT 1 FROM foreground_approvals p WHERE p.attempt_id=turn_attempts.attempt_id AND p.phase='yielded' AND p.reissuable=1) THEN 'queued' ELSE 'effect_unknown' END,
        lease_until=NULL,lease_owner=NULL,version=version+1,updated_at=?3 WHERE state='parked' AND logical_conversation_id IN
        (SELECT logical_conversation_id FROM logical_conversations WHERE workspace_id=?1) RETURNING attempt_id")?.query_map(params![w,owner,now],|r|r.get::<_,String>(0))?.collect::<rusqlite::Result<Vec<_>>>()?;
    for id in ids {
        external_exit::diagnose_unknown(
            db,
            &id,
            peer_protocol::projection::CauseCode::ApprovalUnreconciled,
        )?;
    }
    let ids=db.prepare("SELECT DISTINCT a.attempt_id FROM turn_attempts a JOIN logical_conversations l USING(logical_conversation_id) JOIN foreground_approvals p USING(attempt_id) WHERE l.workspace_id=? AND a.state='effect_unknown' AND p.phase NOT IN ('closed','unknown')")?.query_map([w],|r|r.get::<_,String>(0))?.collect::<rusqlite::Result<Vec<_>>>()?;
    for id in ids {
        close_unknown(db, &id)?;
    }
    Ok(())
}

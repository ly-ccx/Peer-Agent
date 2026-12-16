//! A cooperative yield keeps the admission and releases the execution slot.
//! Only the private, hash-checked predecessor may supply the next checkpoint.
use super::*;

pub(super) fn close(
    db: &Connection,
    f: Fence,
    l: &str,
    attempt: &str,
    count: usize,
    stop: bool,
) -> Result<bool> {
    let (bot,generation,turn,lease,input):(String,i64,String,i64,String)=db.query_row(
        "SELECT c.bot_id,i.generation,a.model_turn_id,a.lease_generation,a.input_id FROM turn_attempts a
        JOIN logical_conversations c USING(logical_conversation_id) JOIN input_admissions i USING(logical_conversation_id,input_id)
        JOIN timeline_outbox t ON t.deterministic_message_id=i.input_ref AND t.target_logical_conversation_id=c.logical_conversation_id
        WHERE a.attempt_id=? AND a.attempt_kind='foreground' AND i.binding_json->>'$.binding.kind'='peer'
        AND json_type(t.payload_json,'$.matterId') IS NULL AND a.timeline_message_id IS NULL", [attempt],
        |r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?)))?;
    let c = ForegroundExecution {
        fence: f,
        logical: l,
        bot: &bot,
        generation,
        attempt,
        turn: &turn,
        lease_generation: lease,
    };
    c.check(db, false)?;
    if !foreground_state::stopped(db, c)?
        || !background::proven_read_only(
            db,
            c,
            count,
            false,
            if stop { "stopped" } else { "yielded" },
        )?
    {
        return Ok(false);
    }
    if stop {
        let anchor: String = db.query_row(
            "SELECT input_ref FROM turn_attempts WHERE attempt_id=?",
            [attempt],
            |r| r.get(0),
        )?;
        let content = "已停止本轮回复。";
        let card = json!({"role":"assistant","kind":"system_card","card":"agent_stopped","turnId":turn,
            "replyTo":[anchor],"content":content,"actions":["retry"],"cards":[{"cardId":format!("card:agent_stopped:{turn}"),
            "kind":"agent_stopped","content":content,"actions":[{"id":"retry","channel":"project-agent:retry",
            "payload":{"workspaceId":f.workspace,"turnId":turn}}]}]});
        let id = v10_timeline::enqueue(
            db,
            f,
            l,
            "attempt",
            attempt,
            "stopped",
            &json!({"message":card,"text":content,"replyTo":[anchor]}),
        )?;
        one(db.execute("INSERT INTO foreground_user_stops VALUES(?1,?2,?3,coalesce((SELECT original_turn_id FROM foreground_slices WHERE attempt_id=?3 ORDER BY lease_generation LIMIT 1),?4),?4,?5)",params![l,input,attempt,turn,id])?)?;
        return Ok(true);
    }
    let raw:String=db.query_row("SELECT record_json FROM foreground_execution_records WHERE attempt_id=? AND turn_id=? AND record_id=turn_id",params![attempt,turn],|r|r.get(0))?;
    let row: Value = serde_json::from_str(&raw)?;
    let checkpoint = &row["providerCheckpoint"];
    if !checkpoint.is_object() {
        return Ok(false);
    }
    one(db.execute("INSERT INTO foreground_slices VALUES(?1,?2,?3,?4,coalesce((SELECT original_turn_id FROM foreground_slices WHERE attempt_id=?3 ORDER BY lease_generation LIMIT 1),?5),?5,?6)",params![l,input,attempt,lease,turn,hash(&serde_json::to_vec(checkpoint)?)])?)?;
    Ok(true)
}

pub(super) fn previous(db: &Connection, attempt: &str, lease: i64) -> Result<Option<Value>> {
    let prior=db.query_row("SELECT s.checkpoint_digest,r.record_json,r.digest,s.turn_id FROM foreground_slices s
        LEFT JOIN foreground_execution_records r ON r.attempt_id=s.attempt_id AND r.turn_id=s.turn_id AND r.record_id=s.turn_id AND r.logical_conversation_id=s.logical_conversation_id
        WHERE s.attempt_id=? AND s.lease_generation=?",
        params![attempt,lease-1],|r|Ok((r.get::<_,String>(0)?,r.get::<_,String>(1)?,r.get::<_,String>(2)?,r.get::<_,String>(3)?))).optional()?;
    let Some((digest, raw, check, turn)) = prior else {
        return Ok(None);
    };
    let row: Value = serde_json::from_str(&raw)?;
    if hash(raw.as_bytes()) != check
        || row["turnId"] != turn
        || hash(&serde_json::to_vec(&row["providerCheckpoint"])?) != digest
    {
        return Err(Error::DigestConflict);
    }
    Ok(Some(row))
}

impl MatterKernelV10 {
    pub fn original_turn(&self, c: ForegroundExecution) -> Result<String> {
        c.check(&self.db, false)?;
        Ok(self.db.query_row("SELECT original_turn_id FROM foreground_slices WHERE attempt_id=? ORDER BY lease_generation LIMIT 1",[c.attempt],|r|r.get(0)).optional()?.unwrap_or_else(||c.turn.to_owned()))
    }
    pub fn previous_slice(&self, c: ForegroundExecution) -> Result<Option<Value>> {
        let tx = self.db.unchecked_transaction()?;
        c.check(&tx, false)?;
        previous(&tx, c.attempt, c.lease_generation)
    }
    pub fn suspended_turn(&self, f: Fence, l: &str, attempt: &str) -> Result<Option<String>> {
        f.check(&self.db)?;
        Ok(self.db.query_row("SELECT model_turn_id FROM turn_attempts JOIN logical_conversations USING(logical_conversation_id) WHERE workspace_id=? AND logical_conversation_id=? AND attempt_id=? AND state='suspended'",params![f.workspace,l,attempt],|r|r.get(0)).optional()?)
    }
    pub fn cancel_suspended(&mut self, f: Fence, l: &str, key: &str) -> Result<Option<String>> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        f.check(&tx)?;
        let turn=tx.query_row("UPDATE turn_attempts SET state='cancelled',version=version+1,updated_at=?1
          WHERE logical_conversation_id=?2 AND state='suspended' AND timeline_message_id IS NULL
          AND EXISTS(SELECT 1 FROM logical_conversations WHERE logical_conversation_id=?2 AND workspace_id=?3)
          AND EXISTS(SELECT 1 FROM foreground_slices s WHERE s.attempt_id=turn_attempts.attempt_id AND s.turn_id=turn_attempts.model_turn_id AND ?4 IN (s.original_turn_id,s.turn_id,s.attempt_id))
          RETURNING model_turn_id",params![f.now,l,f.workspace,key],|r|r.get(0)).optional()?;
        tx.commit()?;
        Ok(turn)
    }
}

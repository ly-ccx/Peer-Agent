//! Private recovery receipts are bound to a live foreground attempt. Visible
//! chat content is never accepted here and erasure leaves a replay barrier.
use super::*;
use peer_protocol::memory::MemoryRef;

#[derive(Clone, Copy)]
pub struct ForegroundExecution<'a> {
    pub fence: Fence<'a>,
    pub bot: &'a str,
    pub logical: &'a str,
    pub generation: i64,
    pub attempt: &'a str,
    pub turn: &'a str,
    pub lease_generation: i64,
}
impl ForegroundExecution<'_> {
    fn check(&self, db: &Connection) -> Result<()> {
        let f = self.fence;
        f.check(db)?;
        if !db.prepare("SELECT 1 FROM turn_attempts a JOIN logical_conversations l USING(logical_conversation_id)
          JOIN input_admissions i USING(logical_conversation_id,input_id)
          JOIN timeline_outbox o ON o.deterministic_message_id=i.input_ref AND o.target_logical_conversation_id=l.logical_conversation_id
          WHERE l.workspace_id=? AND l.bot_id=? AND l.logical_conversation_id=? AND i.generation=? AND i.binding_json->>'bot'=l.bot_id
          AND i.generation=coalesce((SELECT max(generation) FROM foreground_boundaries b WHERE b.logical_conversation_id=l.logical_conversation_id),0)
          AND a.attempt_id=? AND a.model_turn_id=? AND a.state='running' AND a.lease_owner=? AND a.lease_generation=? AND a.lease_until>?
          AND json_type(o.payload_json,'$.matterId') IS NULL")?
          .exists(params![f.workspace,self.bot,self.logical,self.generation,self.attempt,self.turn,f.owner,self.lease_generation,f.now])?{
            return Err(Error::Fenced)
        }
        Ok(())
    }
}

impl MatterKernelV10 {
    pub fn record_foreground_execution(
        &mut self,
        c: ForegroundExecution,
        record: &Value,
        refs: &[MemoryRef],
    ) -> Result<()> {
        let id = record["id"]
            .as_str()
            .filter(|s| !s.trim().is_empty())
            .ok_or(Error::Invalid)?;
        if record["turnId"] != c.turn
            || !matches!(
                record["kind"].as_str(),
                Some("direct_tool_step" | "execution_progress" | "agent_turn")
            )
            || record["content"].as_str().is_some_and(|s| !s.is_empty())
        {
            return Err(Error::Invalid);
        }
        let raw = serde_json::to_string(record)?;
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        c.check(&tx)?;
        let mut tokens = std::collections::BTreeSet::new();
        for r in refs {
            let key = super::super::erasure::token(&r.scope_key, &r.id);
            if tx
                .prepare("SELECT 1 FROM matter_memory_erasures WHERE memory_token=?")?
                .exists([&key])?
            {
                return Err(Error::Fenced);
            }
            tokens.insert(tx.query_row("SELECT hex(?)", [key], |row| row.get::<_, String>(0))?);
        }
        let tokens = serde_json::to_string(&tokens)?;
        let digest = hash(raw.as_bytes());
        let n=tx.execute("INSERT INTO foreground_execution_records VALUES(?,?,?,?,?,?,?,?) ON CONFLICT DO NOTHING",
    params![c.logical,c.generation,c.attempt,c.turn,id,digest,raw,tokens])?;
        if n==0 && !tx.prepare("SELECT 1 FROM foreground_execution_records WHERE logical_conversation_id=? AND generation=? AND attempt_id=? AND turn_id=? AND record_id=?
    AND digest=? AND record_json IS NOT NULL AND memory_tokens=?")?.exists(params![c.logical,c.generation,c.attempt,c.turn,id,digest,tokens])?{return Err(Error::OperationConflict)}
        tx.commit()?;
        Ok(())
    }
    pub fn foreground_execution(&self, c: ForegroundExecution, id: &str) -> Result<Option<Value>> {
        let tx = self.db.unchecked_transaction()?;
        c.check(&tx)?;
        let row=tx.query_row("SELECT record_json,digest FROM foreground_execution_records WHERE logical_conversation_id=? AND generation=? AND attempt_id=? AND turn_id=? AND record_id=?",
    params![c.logical,c.generation,c.attempt,c.turn,id],|r|Ok((r.get::<_,Option<String>>(0)?,r.get::<_,String>(1)?))).optional()?;
        let Some((raw, digest)) = row else {
            return Ok(None);
        };
        let raw = raw.ok_or(Error::Fenced)?;
        if hash(raw.as_bytes()) != digest {
            return Err(Error::Corrupt);
        }
        Ok(Some(serde_json::from_str(&raw)?))
    }
}

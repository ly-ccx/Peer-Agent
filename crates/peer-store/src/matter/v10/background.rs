//! Durable admission for a host-owned batch of independent inbox events.
//! No synthetic input or public message is needed to own the recorder.
use super::*;

pub enum BackgroundClaim {
    New {
        attempt: String,
        turn: String,
    },
    Completed {
        turn: String,
        message: Option<String>,
    },
}
#[derive(Clone, Copy)]
pub enum BackgroundEnd {
    Silent,
    Undispatched,
    Unknown,
}

impl MatterKernelV10 {
    pub fn admit_background(
        &mut self,
        f: Fence,
        bot: &str,
        l: &str,
        generation: i64,
        events: &[String],
    ) -> Result<BackgroundClaim> {
        if events.is_empty() || events.iter().any(|v| v.trim().is_empty()) {
            return Err(Error::Invalid);
        }
        let mut ids = events.to_vec();
        ids.sort_unstable();
        ids.dedup();
        let digest = hash(&serde_json::to_vec(&ids)?);
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        f.check(&tx)?;
        if foreground::head(&tx, f.workspace, bot, l)?.generation != generation {
            return Err(Error::Fenced);
        }
        let previous=tx.query_row("SELECT b.attempt_no,a.state,a.model_turn_id,a.timeline_message_id FROM background_admissions b
            JOIN turn_attempts a USING(attempt_id,logical_conversation_id)
            WHERE b.logical_conversation_id=? AND b.generation=? AND b.source_event_batch_digest=?
            AND a.attempt_kind='background' ORDER BY b.attempt_no DESC LIMIT 1",params![l,generation,digest],
            |r|Ok((r.get::<_,i64>(0)?,r.get::<_,String>(1)?,r.get::<_,String>(2)?,r.get::<_,Option<String>>(3)?))).optional()?;
        let n = match previous {
            Some((_, state, turn, message)) if state == "answered" => {
                return Ok(BackgroundClaim::Completed { turn, message });
            }
            Some((n, state, _, _)) if state == "cancelled" => {
                n.checked_add(1).ok_or(Error::Invalid)?
            }
            Some(_) => return Err(Error::Unknown),
            None => 1,
        };
        if tx.prepare("SELECT 1 FROM turn_attempts WHERE logical_conversation_id=? AND state IN ('queued','preparing','running','effect_unknown')")?.exists([l])?{return Err(Error::Conflict)}
        let attempt = id();
        let turn = id();
        let key = hash(&serde_json::to_vec(&(
            "background",
            l,
            generation,
            &digest,
            n,
        ))?);
        tx.execute("INSERT INTO turn_attempts(model_turn_id,attempt_id,logical_conversation_id,attempt_kind,idempotency_key,fingerprint,state,created_at,updated_at,lease_owner,lease_until,lease_generation)
            VALUES(?,?,?,'background',?,?,'running',?,?,?,?,1)",params![turn,attempt,l,key,digest,f.now,f.now,f.owner,f.now.checked_add(120000).ok_or(Error::Invalid)?])?;
        tx.execute(
            "INSERT INTO background_admissions VALUES(?,?,?,?,?)",
            params![l, generation, digest, n, attempt],
        )?;
        tx.commit()?;
        Ok(BackgroundClaim::New { attempt, turn })
    }

    pub fn end_background(&mut self, c: ForegroundExecution, end: BackgroundEnd) -> Result<()> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let sealed=tx.query_row("SELECT timeline_message_id IS NOT NULL FROM turn_attempts WHERE attempt_id=? AND attempt_kind='background'",[c.attempt],|r|r.get(0))?;
        c.check(&tx, sealed)?;
        let closed = !tx
            .prepare(
                "SELECT 1 FROM foreground_execution_state WHERE attempt_id=? AND phase!='closed'",
            )?
            .exists([c.attempt])?;
        let state=match end {
            BackgroundEnd::Silent if !sealed && closed && tx.prepare("SELECT 1 FROM foreground_execution_records WHERE attempt_id=? AND turn_id=? AND record_json->>'kind'='agent_turn'")?.exists(params![c.attempt,c.turn])?=>"answered",
            BackgroundEnd::Undispatched if !sealed && closed && !tx.prepare("SELECT 1 FROM foreground_execution_records WHERE attempt_id=? AND (record_json IS NULL OR record_json->>'kind'!='agent_turn')")?.exists([c.attempt])?=>"cancelled",
            _=>"effect_unknown",
        };
        one(tx.execute("UPDATE turn_attempts SET state=?,lease_owner=NULL,lease_until=NULL,updated_at=?,version=version+1 WHERE attempt_id=? AND state='running' AND attempt_kind='background'",params![state,c.fence.now,c.attempt])?)?;
        if state == "effect_unknown" {
            tx.execute("UPDATE foreground_execution_state SET phase='unknown',revision=revision+1 WHERE attempt_id=? AND phase='running'",[c.attempt])?;
        }
        tx.commit()?;
        if state == "effect_unknown" {
            return Err(Error::Unknown);
        }
        Ok(())
    }

    pub fn quiet_background_turns(&self, w: &str, bot: &str, l: &str) -> Result<Vec<Value>> {
        let mut q=self.db.prepare("SELECT r.record_json,r.digest FROM logical_conversations c JOIN turn_attempts a USING(logical_conversation_id)
            JOIN background_admissions b USING(logical_conversation_id,attempt_id)
            JOIN foreground_execution_records r ON r.attempt_id=a.attempt_id AND r.turn_id=a.model_turn_id AND r.logical_conversation_id=c.logical_conversation_id
            WHERE c.workspace_id=? AND c.bot_id=? AND c.logical_conversation_id=? AND a.attempt_kind='background' AND a.state='answered'
            AND a.timeline_message_id IS NULL AND b.generation=r.generation AND r.record_json->>'kind'='agent_turn'
            AND json_type(r.record_json,'$.quietSummary')='object' ORDER BY a.updated_at DESC,a.attempt_id LIMIT 512")?;
        let mut out = vec![];
        let mut rows = q.query(params![w, bot, l])?;
        while let Some(r) = rows.next()? {
            let raw: String = r.get(0)?;
            if hash(raw.as_bytes()) != r.get::<_, String>(1)? {
                return Err(Error::Corrupt);
            }
            let m: Value = serde_json::from_str(&raw)?;
            out.push(json!({"kind":"agent_turn","turnKind":"wake","turnId":m["turnId"],"createdAt":m["createdAt"],"quietSummary":m["quietSummary"],"causalMailId":m["causalMailId"]}));
        }
        Ok(out)
    }
}

impl MatterKernelV10 {
    /// After enqueue the inbox can safely acknowledge the batch. A crash before
    /// acknowledgement must return the original timestamp and message identity.
    pub fn enqueue_digest(&mut self, f: Fence, bot: &str, l: &str, msg: &Value) -> Result<Value> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        f.check(&tx)?;
        foreground::head(&tx, f.workspace, bot, l)?;
        let date = msg["meta"]["digestDate"].as_str().ok_or(Error::Invalid)?;
        let entity = format!("digest:{}:{date}", f.workspace);
        if msg["id"] != entity
            || msg["meta"]["surfacing"] != "digest"
            || msg["kind"] != "agent_reply"
            || msg["role"] != "assistant"
            || !msg["content"].is_string()
        {
            return Err(Error::Invalid);
        }
        let entity = format!("{l}:{entity}");
        let id = deterministic_message_id(f.workspace, bot, l, "digest", &entity, "summary");
        let mut message = msg.clone();
        message["id"] = json!(id);
        if let Some((raw,digest))=tx.query_row("SELECT payload_json,payload_digest FROM timeline_outbox WHERE deterministic_message_id=? AND target_logical_conversation_id=?",params![id,l],|r|Ok((r.get::<_,String>(0)?,r.get::<_,String>(1)?))).optional()?{
            if hash(raw.as_bytes())!=digest{return Err(Error::Corrupt)}
            let prior=serde_json::from_str::<Value>(&raw)?;
            message["createdAt"]=prior["message"]["createdAt"].clone();
            if prior["message"]!=message{return Err(Error::OperationConflict)}
        }else{
            let body=json!({"message":message,"text":message["content"],"createdAt":message["createdAt"]});
            v10_timeline::enqueue(&tx,f,l,"digest",&entity,"summary",&body)?;
        }
        tx.commit()?;
        Ok(message)
    }
}

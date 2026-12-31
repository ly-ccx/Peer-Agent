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
    pub(super) fn check(&self, db: &Connection, sealed: bool) -> Result<()> {
        self.check_state(db, sealed, "running")
    }
    pub(super) fn check_state(&self, db: &Connection, sealed: bool, expected: &str) -> Result<()> {
        let f = self.fence;
        f.check(db)?;
        if !db.prepare("SELECT 1 FROM turn_attempts a JOIN logical_conversations l USING(logical_conversation_id)
          LEFT JOIN input_admissions i USING(logical_conversation_id,input_id)
          LEFT JOIN background_admissions b ON b.logical_conversation_id=a.logical_conversation_id AND b.attempt_id=a.attempt_id
          LEFT JOIN timeline_outbox o ON o.deterministic_message_id=i.input_ref AND o.target_logical_conversation_id=l.logical_conversation_id
          WHERE l.workspace_id=? AND l.bot_id=? AND l.logical_conversation_id=? AND coalesce(i.generation,b.generation)=? AND ((a.attempt_kind='foreground' AND i.binding_json->>'bot'=l.bot_id AND o.entity_kind='input') OR (a.attempt_kind='background' AND b.source_event_batch_digest=a.fingerprint))
          AND coalesce(i.generation,b.generation)=coalesce((SELECT max(generation) FROM foreground_boundaries b WHERE b.logical_conversation_id=l.logical_conversation_id),0)
          AND a.attempt_id=? AND a.model_turn_id=? AND a.state=? AND a.lease_owner=? AND a.lease_generation=? AND a.lease_until>?
          AND (json_type(o.payload_json,'$.matterId') IS NULL OR EXISTS(
            SELECT 1 FROM matters m WHERE m.scope=l.workspace_id AND m.owner_bot_id=l.bot_id
            AND m.logical_conversation_id=l.logical_conversation_id AND m.matter_id=o.payload_json->>'matterId'
            AND m.brief_revision=o.payload_json->>'briefRevision' AND coalesce(json_array_length(m.brief_json,'$.deliveryHistory'),0)=o.payload_json->>'reopenEpoch' AND i.input_ref=a.input_ref
            AND o.purpose='input' AND i.binding_json->>'$.binding.kind'='peer'))
          AND (a.timeline_message_id IS NOT NULL)=?")?
          .exists(params![f.workspace,self.bot,self.logical,self.generation,self.attempt,self.turn,expected,f.owner,self.lease_generation,f.now,sealed])?{
            return Err(Error::Fenced)
        }
        Ok(())
    }
}

impl MatterKernelV10 {
    /// Refresh the original foreground claim and writer together, without
    /// reacquisition, projection churn or changing the attempt version.
    pub fn renew_input_claim(
        &mut self,
        f: Fence,
        attempt: &str,
        lease: i64,
        ttl: i64,
    ) -> Result<bool> {
        if !(1..=120_000).contains(&ttl) {
            return Err(Error::Invalid);
        }
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        f.check(&tx)?;
        let changed=tx.execute("UPDATE turn_attempts AS a SET lease_until=max(lease_until,?1)
            WHERE a.attempt_id=?2 AND a.lease_generation=?3 AND a.lease_owner=?4 AND a.lease_until>?5
            AND a.state IN ('preparing','running','parked') AND a.timeline_message_id IS NULL
            AND a.attempt_kind='foreground' AND EXISTS(
                SELECT 1 FROM logical_conversations l JOIN input_admissions i USING(logical_conversation_id)
                WHERE l.workspace_id=?6 AND l.logical_conversation_id=a.logical_conversation_id
                AND i.input_id=a.input_id AND i.input_ref=a.input_ref AND i.binding_json->>'bot'=l.bot_id
                AND i.generation=coalesce((SELECT max(generation) FROM foreground_boundaries b
                    WHERE b.logical_conversation_id=l.logical_conversation_id),0))",
            params![f.now.checked_add(ttl).ok_or(Error::Invalid)?,attempt,lease,f.owner,f.now,f.workspace])?;
        if changed == 0 {
            if tx.prepare("SELECT 1 FROM turn_attempts WHERE attempt_id=? AND state IN ('preparing','running','parked') AND timeline_message_id IS NULL")?.exists([attempt])?{
                return Err(Error::Fenced)
            }
            return Ok(false);
        }
        autonomous::renew_parent_wake(&tx, f, attempt)?;
        one(tx.execute("UPDATE workspace_writer SET lease_until=max(lease_until,?) WHERE workspace_id=? AND owner=? AND generation=?",
        params![f.now.checked_add(15_000).ok_or(Error::Invalid)?,f.workspace,f.owner,f.generation])?)?;
        tx.commit()?;
        Ok(true)
    }
    /// Heartbeats are not business changes. An expired, replaced or sealed
    /// attempt cannot extend its own authority or consume a new generation.
    pub fn heartbeat_foreground(&mut self, c: ForegroundExecution) -> Result<()> {
        let until = c.fence.now.checked_add(120_000).ok_or(Error::Invalid)?;
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        c.check(&tx, false)
            .or_else(|_| c.check_state(&tx, false, "parked"))?;
        one(tx.execute("UPDATE turn_attempts SET lease_until=max(lease_until,?) WHERE attempt_id=? AND lease_generation=? AND state IN ('running','parked') AND timeline_message_id IS NULL",params![until,c.attempt,c.lease_generation])?)?;
        autonomous::renew_parent_wake(&tx, c.fence, c.attempt)?;
        tx.commit()?;
        Ok(())
    }

    /// The lease captured before the model call may advance exactly once when
    /// the visible reply is sealed. A failed terminal write cannot undo it.
    pub fn sealed_attempt_version(
        &self,
        f: Fence,
        l: &str,
        a: &ClaimedTurnAttempt,
    ) -> Result<Option<i64>> {
        f.check(&self.db)?;
        Ok(self.db.query_row("SELECT a.version FROM turn_attempts a JOIN logical_conversations c USING(logical_conversation_id)
         WHERE c.workspace_id=? AND c.logical_conversation_id=? AND a.attempt_id=? AND a.input_ref=? AND a.state='running'
         AND a.timeline_message_id IS NOT NULL AND a.version=?+1 AND a.lease_owner=? AND a.lease_generation=? AND a.lease_until>?",
         params![f.workspace,l,a.attempt_id,a.input_ref,a.version,f.owner,a.lease_generation,f.now],|r|r.get(0)).optional()?)
    }
    pub fn record_foreground_execution(
        &mut self,
        c: ForegroundExecution,
        record: &Value,
        refs: &[MemoryRef],
    ) -> Result<()> {
        self.write_foreground_record(c, record, refs, false, None)
            .map(drop)
    }
    pub fn finish_foreground_reply(
        &mut self,
        c: ForegroundExecution,
        record: &Value,
        refs: &[MemoryRef],
    ) -> Result<()> {
        if record["kind"] != "agent_turn" || record.get("nativeClosure").is_some() {
            return Err(Error::Invalid);
        }
        self.write_foreground_record(c, record, refs, true, None)
            .map(drop)
    }
    pub fn finish_native_reply(
        &mut self,
        c: ForegroundExecution,
        session: &ForegroundSession,
        record: &Value,
        refs: &[MemoryRef],
    ) -> Result<()> {
        self.finish_native_reply_with_end(c, session, record, refs, None)
    }

    pub fn finish_native_reply_with_end(
        &mut self,
        c: ForegroundExecution,
        session: &ForegroundSession,
        record: &Value,
        refs: &[MemoryRef],
        mut end: Option<&mut MainChatEnd>,
    ) -> Result<()> {
        let result = (|| {
            if record["kind"] != "agent_turn" || record.get("nativeClosure").is_some() {
                return Err(Error::Invalid);
            }
            let terminal = session.terminal(record).map_err(|_| Error::Fenced)?;
            self.write_foreground_record(c, &terminal, refs, true, end.as_deref_mut())
                .map(drop)
        })();
        if result.is_err() {
            let tx = self
                .db
                .transaction_with_behavior(TransactionBehavior::Immediate)?;
            c.check(&tx, true)?;
            let d = external_exit::unknown_diagnostic(&tx, c.attempt, None)?;
            one(tx.execute("UPDATE turn_attempts SET state='effect_unknown',failure_stage=?,failure_cause_code=?,diagnostic_json=?,user_safe_message=?,retryable=0,version=version+1,lease_owner=NULL,lease_until=NULL,updated_at=? WHERE attempt_id=? AND state='running' AND timeline_message_id IS NOT NULL",params![d["failureStage"].as_str(),d["causeCode"].as_str(),d.to_string(),d["userSafeMessage"].as_str(),c.fence.now,c.attempt])?)?;
            tx.execute("UPDATE foreground_execution_state SET phase='unknown',revision=revision+1 WHERE attempt_id=? AND turn_id=? AND phase='running'",params![c.attempt,c.turn])?;
            if end.is_none() {
                c.fence.advance(&tx)?;
            }
            main_chat_end::commit(tx, c, end)?;
        }
        result
    }
    pub fn record_foreground_transport(
        &mut self,
        c: ForegroundExecution,
        record: &Value,
    ) -> Result<bool> {
        if record["kind"] != "execution_progress"
            && (record["kind"] != "direct_tool_step"
                || !matches!(
                    record["runtimeProtocol"]["phase"].as_str(),
                    Some("dispatch" | "terminal" | "permission" | "usage_diagnostic")
                ))
        {
            return Err(Error::Invalid);
        }
        self.write_foreground_record(c, record, &[], false, None)
    }
    fn write_foreground_record(
        &mut self,
        c: ForegroundExecution,
        record: &Value,
        refs: &[MemoryRef],
        terminal: bool,
        end: Option<&mut MainChatEnd>,
    ) -> Result<bool> {
        let id = record["id"]
            .as_str()
            .filter(|s| !s.trim().is_empty())
            .ok_or(Error::Invalid)?;
        if record["turnId"] != c.turn
            || !matches!(
                record["kind"].as_str(),
                Some(
                    "direct_tool_step" | "execution_progress" | "agent_turn" | "context_compaction"
                )
            )
            || record["content"].as_str().is_some_and(|s| !s.is_empty())
        {
            return Err(Error::Invalid);
        }
        let raw = if terminal && record["nativeClosure"]["result"].is_object() {
            let mut private = record.clone();
            private["nativeClosure"]["result"] = json!({"recordId":format!("terminal:{}",record["nativeClosure"]["result"]["id"].as_str().ok_or(Error::Invalid)?)});
            serde_json::to_string(&private)?
        } else {
            serde_json::to_string(record)?
        };
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        c.check(&tx, terminal)?;
        // A new slice may have another turn id. The single source-summary
        // reservation belongs to the attempt even if its body was erased.
        if id == format!("handoff:{}:started", c.attempt)
            && tx
                .prepare(
                    "SELECT 1 FROM foreground_execution_records
                WHERE logical_conversation_id=? AND generation=? AND attempt_id=? AND record_id=?",
                )?
                .exists(params![c.logical, c.generation, c.attempt, id])?
        {
            return Ok(false);
        }
        let tokens = memory_tokens(&tx, record, refs)?;
        let digest = hash(raw.as_bytes());
        let n=tx.execute("INSERT INTO foreground_execution_records VALUES(?,?,?,?,?,?,?,?) ON CONFLICT DO NOTHING",
    params![c.logical,c.generation,c.attempt,c.turn,id,digest,raw,tokens])?;
        if n==0 && !tx.prepare("SELECT 1 FROM foreground_execution_records WHERE logical_conversation_id=? AND generation=? AND attempt_id=? AND turn_id=? AND record_id=?
    AND digest=? AND record_json IS NOT NULL AND memory_tokens=?")?.exists(params![c.logical,c.generation,c.attempt,c.turn,id,digest,tokens])?{return Err(Error::OperationConflict)}
        if terminal {
            super::foreground_state::close(&tx, c, record, &tokens)?;
            children::finish(&tx, c)?;
            one(tx.execute("UPDATE turn_attempts SET state='answered',version=version+1,updated_at=?,lease_owner=NULL,lease_until=NULL
                WHERE attempt_id=? AND state='running' AND timeline_message_id IS NOT NULL AND lease_generation=? AND model_turn_id=?
                AND EXISTS(SELECT 1 FROM control_operations o JOIN timeline_outbox t ON t.deterministic_message_id=turn_attempts.timeline_message_id
                 WHERE o.scope=? AND o.principal=? AND o.operation_id=turn_attempts.idempotency_key AND o.subject_id=turn_attempts.attempt_id AND o.method='turn_answer'
                 AND o.state='committed' AND o.receipt_json->>'messageId'=t.deterministic_message_id AND o.receipt_json->>'digest'=t.payload_digest
                 AND t.target_logical_conversation_id=? AND t.entity_kind='attempt' AND t.entity_id=turn_attempts.attempt_id AND t.purpose='answer')",
                params![c.fence.now,c.attempt,c.lease_generation,c.turn,c.fence.workspace,c.bot,c.logical])?)?;
            autonomous::finish_parent_wake(&tx, c, false)?;
        }
        main_chat_end::commit(tx, c, end)?;
        Ok(n == 1)
    }
    pub fn foreground_execution(&self, c: ForegroundExecution, id: &str) -> Result<Option<Value>> {
        let tx = self.db.unchecked_transaction()?;
        c.check(&tx, false)?;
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

impl MatterKernelV10 {
    /// Use at each tool admission, including external engines. A durable
    /// reply makes this attempt ineligible even after host state is lost.
    pub fn check_foreground_tool(&self, c: ForegroundExecution) -> Result<()> {
        c.check(&self.db, false)
    }

    /// Commit the public effect before returning success to the tool. Only
    /// finish_foreground_reply can then consume the remaining running lease.
    pub fn seal_foreground_reply(
        &mut self,
        c: ForegroundExecution,
        reply: &Value,
    ) -> Result<String> {
        let text = reply["content"].as_str().ok_or(Error::Invalid)?;
        if reply["kind"] != "agent_reply"
            || reply["role"] != "assistant"
            || text.len() > 200_000
            || (text.trim().is_empty() && reply["cards"].as_array().is_none_or(Vec::is_empty))
        {
            return Err(Error::Invalid);
        }
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        c.check(&tx, false)?;
        super::foreground_state::check_seal(&tx, c)?;
        let (input, key): (Option<String>, String) = tx.query_row(
            "SELECT input_ref,idempotency_key FROM turn_attempts WHERE attempt_id=?",
            [c.attempt],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        let at = crate::lease::stamp(c.fence.now).map_err(|_| Error::Invalid)?;
        let mut public = reply.clone();
        if let Some(m) = public.as_object_mut() {
            m.remove("runtimeIdentity");
            if let Some(meta) = m.get_mut("meta").and_then(Value::as_object_mut) {
                meta.remove("runtimeIdentity");
            }
        }
        if let Some(anchor) = input {
            public["replyTo"] = json!([anchor]);
        } else {
            children::authorize(&tx, &self.root, c, &mut public)?;
        }
        public["turnId"] = json!(c.turn);
        public["createdAt"] = json!(at);
        public["id"] = json!(deterministic_message_id(
            c.fence.workspace,
            c.bot,
            c.logical,
            "attempt",
            c.attempt,
            "answer"
        ));
        let body = json!({"text":text,"replyTo":public["replyTo"],"attemptId":c.attempt,"createdAt":at,"message":public});
        let message = v10_timeline::enqueue(
            &tx, c.fence, c.logical, "attempt", c.attempt, "answer", &body,
        )?;
        let digest: String = tx.query_row(
            "SELECT payload_digest FROM timeline_outbox WHERE deterministic_message_id=?",
            [&message],
            |r| r.get(0),
        )?;
        tx.execute("INSERT INTO control_operations(scope,principal,operation_id,method,fingerprint,state,subject_id,receipt_json,updated_at_ms)
          VALUES(?,?,?,'turn_answer',?,'committed',?,?,?)",params![c.fence.workspace,c.bot,key,digest,c.attempt,json!({"messageId":message,"digest":digest}).to_string(),c.fence.now])?;
        one(tx.execute("UPDATE turn_attempts SET timeline_message_id=?,updated_at=?,version=version+1 WHERE attempt_id=? AND timeline_message_id IS NULL AND state='running' AND lease_generation=?",
         params![message,c.fence.now,c.attempt,c.lease_generation])?)?;
        tx.commit()?;
        Ok(message)
    }
}

pub(super) fn memory_tokens(tx: &Connection, record: &Value, refs: &[MemoryRef]) -> Result<String> {
    fn collect(v: &Value, out: &mut Vec<peer_protocol::memory::MemoryRef>) {
        match v {
            Value::Object(o) => {
                if o.contains_key("scopeKey")
                    && o.contains_key("id")
                    && let Ok(r) = serde_json::from_value(v.clone())
                {
                    out.push(r)
                }
                for child in o.values() {
                    collect(child, out)
                }
            }
            Value::Array(a) => {
                for child in a {
                    collect(child, out)
                }
            }
            _ => {}
        }
    }
    let mut collected = vec![];
    collect(record, &mut collected);
    let mut tokens = std::collections::BTreeSet::new();
    for r in refs.iter().chain(&collected) {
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
    Ok(tokens)
}

/// A source binding proves where an optional summary may be requested. It
/// conveys no right to reuse private provider state or replay the old attempt.
pub struct HandoffRoute {
    pub source: InputAdmission,
    pub target: InputAdmission,
    attempt: String,
    turn: String,
}

impl HandoffRoute {
    pub fn continuous(&self) -> bool {
        let (old, active) = (&self.source, &self.target);
        old.generation == active.generation
            && old.binding == active.binding
            && old.provider_digest == active.provider_digest
            && old.policy_revision == active.policy_revision
            && old.locked.kind == active.locked.kind
            && old.locked.instance_id == active.locked.instance_id
            && old.locked.manifest_id == active.locked.manifest_id
            && old.locked.account_scope_fingerprint == active.locked.account_scope_fingerprint
    }
}

impl MatterKernelV10 {
    fn handoff_route_in(
        tx: &Connection,
        c: ForegroundExecution,
        source_generation: i64,
    ) -> Result<Option<HandoffRoute>> {
        let previous=tx.query_row("WITH current AS (
           SELECT i.binding_json,t.seq FROM input_admissions i JOIN timeline_outbox t ON t.deterministic_message_id=i.input_ref
           WHERE i.logical_conversation_id=?1 AND i.original_attempt_id=?2 AND i.generation=?3
           AND t.target_logical_conversation_id=?1 AND json_type(t.payload_json,'$.matterId') IS NULL
        ), previous AS (
           SELECT p.original_attempt_id,p.binding_json,t.payload_json,current.binding_json AS active
           FROM current JOIN timeline_outbox t ON t.target_logical_conversation_id=?1 AND t.seq<current.seq
           JOIN input_admissions p ON p.input_ref=t.deterministic_message_id AND p.logical_conversation_id=?1
           WHERE p.generation=?4 ORDER BY t.seq DESC LIMIT 1
        )
        SELECT a.attempt_id,a.model_turn_id,p.binding_json,p.active FROM previous p JOIN turn_attempts a ON a.attempt_id=p.original_attempt_id
           WHERE a.logical_conversation_id=?1 AND a.attempt_kind='foreground' AND a.state='answered'
           AND a.parent_attempt_id IS NULL AND a.superseded_by_attempt_id IS NULL AND a.timeline_message_id IS NOT NULL
           AND json_type(p.payload_json,'$.matterId') IS NULL",
           params![c.logical,c.attempt,c.generation,source_generation],|r|Ok((r.get::<_,String>(0)?,r.get::<_,String>(1)?,r.get::<_,String>(2)?,r.get::<_,String>(3)?))).optional()?;
        let Some((a, turn, old, active)) = previous else {
            return Ok(None);
        };
        let old: InputAdmission = serde_json::from_str(&old)?;
        let active: InputAdmission = serde_json::from_str(&active)?;
        if old.bot != c.bot
            || active.bot != c.bot
            || old.generation != source_generation
            || active.generation != c.generation
        {
            return Err(Error::Corrupt);
        }
        Ok(Some(HandoffRoute {
            source: old,
            target: active,
            attempt: a,
            turn,
        }))
    }

    pub fn handoff_route(&self, c: ForegroundExecution) -> Result<Option<HandoffRoute>> {
        let tx = self.db.unchecked_transaction()?;
        c.check(&tx, false)?;
        if c.generation > 0
            && let Some(runtime) = foreground::head(&tx, c.fence.workspace, c.bot, c.logical)?.runtime
            && let (Some(pack), Some(origin)) = (&runtime.pack, &runtime.locked.handoff_origin)
            && tx.prepare("SELECT original_attempt_id=?2 FROM input_admissions i JOIN timeline_outbox t ON t.deterministic_message_id=i.input_ref AND t.target_logical_conversation_id=i.logical_conversation_id
                        WHERE i.logical_conversation_id=?1 AND i.generation=?3 AND json_type(t.payload_json,'$.matterId') IS NULL ORDER BY t.seq LIMIT 1")?
                .query_row(params![c.logical,c.attempt,c.generation], |r| r.get::<_,bool>(0)).optional()? == Some(true)
        {
            let row = Self::handoff_route_in(&tx, c, c.generation - 1)?;
            return Ok(row.filter(|r| {
                origin.source_instance_id == r.source.locked.instance_id
                    && origin.source_kind == Some(r.source.locked.kind)
                    && pack.source_runtime_instance_id == origin.source_instance_id
                    && pack.source_runtime_kind == origin.source_kind
                    && pack.matter_id.is_none()
            }));
        }
        Self::handoff_route_in(&tx, c, c.generation)
    }

    /// Return only the single previous ordinary execution's verified private
    /// session identity. A failed/missing predecessor is never skipped.
    pub fn previous_foreground_session(
        &self,
        c: ForegroundExecution,
    ) -> Result<
        Option<(
            peer_protocol::runtime_harness::RuntimeFrozenIdentity,
            String,
        )>,
    > {
        let tx = self.db.unchecked_transaction()?;
        c.check(&tx, false)?;
        let Some(route) = Self::handoff_route_in(&tx, c, c.generation)? else {
            return Ok(None);
        };
        if !route.continuous() {
            return Ok(None);
        }
        Self::external_session_proof(&tx, c, &route.attempt, &route.turn, &route.source)
    }

    pub(super) fn external_session_proof(
        tx: &Connection,
        c: ForegroundExecution,
        a: &str,
        turn: &str,
        old: &InputAdmission,
    ) -> Result<
        Option<(
            peer_protocol::runtime_harness::RuntimeFrozenIdentity,
            String,
        )>,
    > {
        let mut q=tx.prepare("SELECT record_json,digest FROM foreground_execution_records WHERE logical_conversation_id=? AND generation=? AND attempt_id=? AND turn_id=? AND record_json->>'kind'='direct_tool_step' AND record_json->>'$.runtimeProtocol.phase' IN ('dispatch','terminal') ORDER BY rowid LIMIT 3")?;
        let mut rows = q.query(params![c.logical, c.generation, a, turn])?;
        let mut proof = None;
        for (phase, status) in [("dispatch", "dispatched"), ("terminal", "completed")] {
            let Some(row) = rows.next()? else {
                return Ok(None);
            };
            let raw: String = row.get(0)?;
            if hash(raw.as_bytes()) != row.get::<_, String>(1)? {
                return Ok(None);
            }
            let m: Value = serde_json::from_str(&raw)?;
            let p = &m["runtimeProtocol"];
            let Some(session) = p["sessionId"].as_str().filter(|v| !v.trim().is_empty()) else {
                return Ok(None);
            };
            let Ok(id) = serde_json::from_value::<
                peer_protocol::runtime_harness::RuntimeFrozenIdentity,
            >(m["runtimeIdentity"].clone()) else {
                return Ok(None);
            };
            if id.control_fingerprint.as_deref().is_none_or(str::is_empty)
                || p["phase"] != phase
                || p["status"] != status
                || m["turnId"] != turn
                || id.turn_id != turn
                || id.attempt_id != turn
                || id.run_id != turn
                || id.run_runtime_kind != old.locked.kind
                || id.manifest_id.as_deref() != Some(&old.locked.manifest_id)
                || id.instance_config_fingerprint.as_deref()
                    != Some(&old.locked.account_scope_fingerprint)
            {
                return Ok(None);
            }
            let pair = (id, session.to_owned());
            if proof.as_ref().is_some_and(|first| first != &pair) {
                return Ok(None);
            }
            proof = Some(pair);
        }
        if rows.next()?.is_some() {
            return Ok(None);
        }
        Ok(proof)
    }
}

pub(super) fn can_retry_stream(
    db: &Connection,
    fence: Fence,
    logical: &str,
    attempt: &str,
    count: usize,
) -> Result<bool> {
    let (bot,generation,turn,lease_generation):(String,i64,String,i64)=db.query_row("SELECT l.bot_id,i.generation,a.model_turn_id,a.lease_generation FROM turn_attempts a
        JOIN input_admissions i USING(logical_conversation_id,input_id) JOIN logical_conversations l USING(logical_conversation_id)
        WHERE a.logical_conversation_id=? AND a.attempt_id=? AND a.attempt_kind='foreground'",params![logical,attempt],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?)))?;
    let c = ForegroundExecution {
        fence,
        logical,
        attempt,
        bot: &bot,
        generation,
        turn: &turn,
        lease_generation,
    };
    c.check(db, false)?;
    Ok(foreground_state::stopped(db, c)? && background::proven_failure(db, c, count, false)?)
}

impl MatterKernelV10 {
    pub fn prior_interrupted_turn(&self, c: ForegroundExecution) -> Result<Option<Value>> {
        c.check(&self.db, false)?;
        let row:Option<(String,String,String)>=self.db.query_row("SELECT r.record_json,r.digest,p.input_ref FROM turn_attempts a
            JOIN turn_attempts p ON p.attempt_id=a.parent_attempt_id AND p.logical_conversation_id=a.logical_conversation_id
              AND p.input_id=a.input_id AND p.input_ref=a.input_ref AND p.fingerprint=a.fingerprint
            JOIN foreground_execution_records r ON r.logical_conversation_id=p.logical_conversation_id AND r.attempt_id=p.attempt_id
              AND r.turn_id=p.model_turn_id AND r.record_id=r.turn_id
            WHERE a.attempt_id=? AND r.generation=? AND (p.state='failed' OR (p.state='cancelled' AND EXISTS(SELECT 1 FROM foreground_user_stops s WHERE s.attempt_id=p.attempt_id AND s.turn_id=p.model_turn_id))) AND p.timeline_message_id IS NULL AND p.superseded_by_attempt_id=a.attempt_id",
            params![c.attempt,c.generation],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?))).optional()?;
        let Some((raw, digest, anchor)) = row else {
            return Ok(None);
        };
        if hash(raw.as_bytes()) != digest {
            return Err(Error::DigestConflict);
        }
        let record: Value = serde_json::from_str(&raw)?;
        Ok(
            ((record["meta"]["streamInterrupted"] == true
                || record["meta"]["userStopped"] == true)
                && record["userInputs"] == json!([anchor]))
            .then_some(record),
        )
    }
}

impl MatterKernelV10 {
    /// Only a proven slice or answered turn in the same L and account can
    /// contribute continuity. The caller revalidates memory references at send.
    pub fn prior_compaction(&self, c: ForegroundExecution) -> Result<Option<(i64, Value)>> {
        let db = self.db.unchecked_transaction()?;
        c.check(&db, false)?;
        let found=db.query_row("SELECT CASE WHEN a.attempt_id=?1 THEN 0 ELSE t.seq END,r.record_json,r.digest FROM foreground_execution_records r
            JOIN turn_attempts a USING(attempt_id,logical_conversation_id)
            JOIN input_admissions i USING(logical_conversation_id,input_id)
            JOIN timeline_outbox t ON t.deterministic_message_id=i.input_ref AND t.target_logical_conversation_id=i.logical_conversation_id
            JOIN turn_attempts current ON current.attempt_id=?1 AND current.logical_conversation_id=r.logical_conversation_id
            JOIN input_admissions active ON active.input_id=current.input_id AND active.logical_conversation_id=r.logical_conversation_id
            JOIN timeline_outbox head ON head.deterministic_message_id=active.input_ref AND head.target_logical_conversation_id=active.logical_conversation_id
            WHERE r.logical_conversation_id=?2 AND r.generation=?3 AND r.generation=i.generation AND i.generation=active.generation
            AND ((a.state='answered' AND t.seq<head.seq) OR (a.attempt_id=?1 AND EXISTS(SELECT 1 FROM foreground_slices s WHERE s.attempt_id=?1 AND s.turn_id=r.turn_id)))
            AND json_type(t.payload_json,'$.matterId') IS NULL AND json_type(head.payload_json,'$.matterId') IS NULL
            AND i.binding_json->>'binding'=active.binding_json->>'binding' AND i.binding_json->>'providerDigest'=active.binding_json->>'providerDigest'
            AND i.binding_json->>'policyRevision'=active.binding_json->>'policyRevision'
            AND i.binding_json->>'$.locked.accountScopeFingerprint'=active.binding_json->>'$.locked.accountScopeFingerprint'
            AND r.record_json->>'kind'='context_compaction' ORDER BY t.seq DESC,r.rowid DESC LIMIT 1",
            params![c.attempt,c.logical,c.generation],|r|Ok((r.get(0)?,r.get::<_,String>(1)?,r.get::<_,String>(2)?))).optional()?;
        found
            .map(|(seq, raw, digest)| {
                if hash(raw.as_bytes()) != digest {
                    return Err(Error::DigestConflict);
                }
                Ok((seq, serde_json::from_str(&raw)?))
            })
            .transpose()
    }

    /// Bounded read-only diagnostic projection of recent verified `agent_turn` records for one
    /// registered Bot logical conversation.
    pub fn recent_diagnostic_turns(
        &self,
        w: &str,
        bot: &str,
        l: &str,
        limit: usize,
    ) -> Result<Vec<Value>> {
        let tx = self.db.unchecked_transaction()?;
        super::super::erasure::check_pending(&tx).map_err(|_| Error::Fenced)?;
        let cap = i64::try_from(limit.clamp(1, 100)).map_err(|_| Error::Invalid)?;
        let mut q = tx.prepare(
            "SELECT r.record_json, r.digest
             FROM foreground_execution_records r
             JOIN logical_conversations l USING(logical_conversation_id)
             WHERE l.workspace_id=?1 AND l.bot_id=?2 AND l.logical_conversation_id=?3
               AND r.record_id=r.turn_id
               AND r.record_json IS NOT NULL
               AND r.record_json->>'kind'='agent_turn'
             ORDER BY r.rowid DESC
             LIMIT ?4",
        )?;
        let mut rows = q.query(params![w, bot, l, cap])?;
        let mut out = Vec::new();
        while let Some(row) = rows.next()? {
            let raw: String = row.get(0)?;
            let digest: String = row.get(1)?;
            if hash(raw.as_bytes()) != digest {
                return Err(Error::Corrupt);
            }
            out.push(serde_json::from_str(&raw)?);
        }
        out.reverse();
        Ok(out)
    }

    pub fn recent_provider_failures(
        &self,
        w: &str,
        bot: &str,
        l: &str,
        limit: usize,
    ) -> Result<Vec<Value>> {
        let tx = self.db.unchecked_transaction()?;
        super::super::erasure::check_pending(&tx).map_err(|_| Error::Fenced)?;
        let cap = i64::try_from(limit.clamp(1, 100)).map_err(|_| Error::Invalid)?;
        let mut q = tx.prepare(
            "SELECT r.record_json, r.digest
             FROM foreground_execution_records r
             JOIN logical_conversations l USING(logical_conversation_id)
             WHERE l.workspace_id=?1 AND l.bot_id=?2 AND l.logical_conversation_id=?3
               AND r.record_id LIKE 'provider-failure-%'
               AND r.record_json IS NOT NULL
               AND r.record_json->>'kind'='execution_progress'
             ORDER BY r.rowid DESC
             LIMIT ?4",
        )?;
        let mut rows = q.query(params![w, bot, l, cap])?;
        let mut out = Vec::new();
        while let Some(row) = rows.next()? {
            let raw: String = row.get(0)?;
            let digest: String = row.get(1)?;
            if hash(raw.as_bytes()) != digest {
                return Err(Error::Corrupt);
            }
            out.push(serde_json::from_str(&raw)?);
        }
        out.reverse();
        Ok(out)
    }
}

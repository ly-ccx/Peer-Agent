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
    Deferred { tool_count: usize },
    Rejected { tool_count: usize },
    Undispatched,
    Unknown,
}

impl MatterKernelV10 {
    #[cfg(test)]
    pub fn admit_background(
        &mut self,
        f: Fence,
        bot: &str,
        l: &str,
        generation: i64,
        events: &[String],
    ) -> Result<BackgroundClaim> {
        self.claim_background(f, bot, l, generation, events, &hash(b"fixture"), None)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn claim_background(
        &mut self,
        f: Fence,
        bot: &str,
        l: &str,
        generation: i64,
        events: &[String],
        binding: &str,
        previous_turn: Option<&str>,
    ) -> Result<BackgroundClaim> {
        self.claim_inbox_batch(
            f,
            bot,
            l,
            generation,
            events,
            binding,
            previous_turn,
            || Ok(None),
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn claim_inbox_batch(
        &mut self,
        f: Fence,
        bot: &str,
        l: &str,
        generation: i64,
        events: &[String],
        binding: &str,
        previous_turn: Option<&str>,
        check_delivery: impl FnOnce() -> Result<Option<usize>>,
    ) -> Result<BackgroundClaim> {
        self.claim_checked_inbox_batch(
            f,
            bot,
            l,
            generation,
            events,
            binding,
            previous_turn,
            check_delivery,
            |_, _| false,
        )
    }
    #[allow(clippy::too_many_arguments)]
    pub fn claim_checked_inbox_batch(
        &mut self,
        f: Fence,
        bot: &str,
        l: &str,
        generation: i64,
        events: &[String],
        binding: &str,
        previous_turn: Option<&str>,
        check_delivery: impl FnOnce() -> Result<Option<usize>>,
        independent: impl Fn(&InputAdmission, i64) -> bool,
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
        if binding.len() != 64 || !binding.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(Error::Invalid);
        }
        let previous=tx.query_row("SELECT b.attempt_no,a.state,a.model_turn_id,a.timeline_message_id,b.binding_digest FROM background_admissions b
            JOIN turn_attempts a USING(attempt_id,logical_conversation_id)
            WHERE b.logical_conversation_id=? AND b.generation=? AND b.source_event_batch_digest=?
            AND a.attempt_kind='background' ORDER BY b.attempt_no DESC LIMIT 1",params![l,generation,digest],
            |r|Ok((r.get::<_,i64>(0)?,r.get::<_,String>(1)?,r.get::<_,String>(2)?,r.get::<_,Option<String>>(3)?,r.get::<_,String>(4)?))).optional()?;
        let delivered = check_delivery()?;
        if tx.prepare("SELECT 1 FROM background_admissions b JOIN turn_attempts a USING(attempt_id,logical_conversation_id)
            WHERE b.logical_conversation_id=? AND b.source_event_batch_digest=? AND b.generation!=? AND a.state='deferred'")?.exists(params![l,digest,generation])? {
            return Err(Error::Fenced);
        }
        let n = match previous {
            Some((n, state, _, None, prior)) if state == "deferred" => {
                let count:usize = tx.query_row("SELECT count(*) FROM background_admissions b JOIN turn_attempts a USING(attempt_id,logical_conversation_id)
                    WHERE b.logical_conversation_id=? AND b.generation=? AND b.source_event_batch_digest=? AND a.state='deferred'",params![l,generation,digest],|r|r.get(0))?;
                if prior != binding
                    || previous_turn.is_some()
                    || delivered != Some(count)
                    || count > 2
                {
                    return Err(Error::Fenced);
                }
                n.checked_add(1).ok_or(Error::Invalid)?
            }
            Some((_, state, turn, message, _)) if state == "answered" => {
                return Ok(BackgroundClaim::Completed { turn, message });
            }
            Some((n, state, _, _, _)) if matches!(state.as_str(), "failed" | "cancelled") => {
                // A preemption can interrupt an explicit retry. Skip only proven
                // cancellations and require the last failed admission, if any.
                let failed = tx.query_row("SELECT a.model_turn_id,b.binding_digest,r.record_json,r.digest
                    FROM background_admissions b JOIN turn_attempts a USING(attempt_id,logical_conversation_id)
                    LEFT JOIN foreground_execution_records r ON r.attempt_id=b.attempt_id
                      AND r.logical_conversation_id=b.logical_conversation_id AND r.generation=b.generation
                      AND r.turn_id=a.model_turn_id AND r.record_id=a.model_turn_id
                    WHERE b.logical_conversation_id=? AND b.generation=? AND b.source_event_batch_digest=?
                      AND a.state='failed' ORDER BY b.attempt_no DESC LIMIT 1",
                    params![l,generation,digest],|r|Ok((r.get::<_,String>(0)?,r.get::<_,String>(1)?,
                    r.get::<_,Option<String>>(2)?,r.get::<_,Option<String>>(3)?))).optional()?;
                match failed {
                    Some((turn, prior, Some(raw), Some(check)))
                        if previous_turn == Some(&turn)
                            && prior == binding
                            && hash(raw.as_bytes()) == check => {}
                    None if previous_turn.is_none() && state == "cancelled" => {}
                    _ => return Err(Error::Fenced),
                }
                n.checked_add(1).ok_or(Error::Invalid)?
            }
            Some(_) => return Err(Error::Unknown),
            None if previous_turn.is_none() && delivered.unwrap_or_default() == 0 => 1,
            None => return Err(Error::Fenced),
        };
        if tx.prepare("SELECT 1 FROM turn_attempts WHERE logical_conversation_id=? AND state IN ('queued','preparing','running','parked','suspended')")?.exists([l])?{return Err(Error::Conflict)}
        external_exit::check_inbox(&tx, f, bot, l, generation, independent)?;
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
            "INSERT INTO background_admissions VALUES(?,?,?,?,?,?)",
            params![l, generation, digest, binding, n, attempt],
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
        let mut diagnostic = Value::Null;
        let state=match end {
            BackgroundEnd::Deferred{tool_count} if !sealed && closed && foreground_state::stopped(&tx,c).unwrap_or(false) && proven_read_only(&tx,c,tool_count,true,"yielded").unwrap_or(false)=>"deferred",
            BackgroundEnd::Rejected{tool_count} if !sealed && closed && foreground_state::stopped(&tx,c).unwrap_or(false) && proven_failure(&tx,c,tool_count,true).unwrap_or(false)=>{
                use peer_protocol::projection::*;
                let failure=FailureFacts::new(FailureStage::ModelLoad,CauseCode::ModelLoadFailed).bind(FailureSubjectV1::Attempt{attempt_id:c.attempt.into()},None,false,true).map_err(|_|Error::Invalid)?;
                diagnostic=serde_json::to_value(failure)?;
                "failed"
            },
            BackgroundEnd::Silent if !sealed && closed && tx.prepare("SELECT 1 FROM foreground_execution_records WHERE attempt_id=? AND turn_id=? AND record_json->>'kind'='agent_turn'")?.exists(params![c.attempt,c.turn])?=>"answered",
            BackgroundEnd::Undispatched if !sealed && closed && !tx.prepare("SELECT 1 FROM foreground_execution_records WHERE attempt_id=? AND (record_json IS NULL OR NOT (record_json->>'kind'='agent_turn' OR (record_id='direct-intake-'||turn_id AND record_json->>'kind'='direct_tool_step' AND json_type(record_json,'$.directIntakeDigest')='text')))")?.exists([c.attempt])?=>"cancelled",
            _=>"effect_unknown",
        };
        one(tx.execute("UPDATE turn_attempts SET state=?,failure_stage=?,failure_cause_code=?,user_safe_message=?,diagnostic_json=?,lease_owner=NULL,lease_until=NULL,updated_at=?,version=version+1 WHERE attempt_id=? AND state='running' AND attempt_kind='background'",params![state,diagnostic["failureStage"].as_str(),diagnostic["causeCode"].as_str(),diagnostic["userSafeMessage"].as_str(),(!diagnostic.is_null()).then(||diagnostic.to_string()),c.fence.now,c.attempt])?)?;
        if state == "effect_unknown" {
            tx.execute("UPDATE foreground_execution_state SET phase='unknown',revision=revision+1 WHERE attempt_id=? AND phase='running'",[c.attempt])?;
        }
        tx.commit()?;
        if state == "effect_unknown" {
            return Err(Error::Unknown);
        }
        Ok(())
    }

    pub fn background_retry_completed(
        &self,
        w: &str,
        bot: &str,
        l: &str,
        prior: &str,
    ) -> Result<bool> {
        let tx = self.db.unchecked_transaction()?;
        let head = foreground::head(&tx, w, bot, l)?;
        Ok(tx.prepare("SELECT 1 FROM background_admissions b JOIN turn_attempts a USING(logical_conversation_id,attempt_id)
          JOIN background_admissions n USING(logical_conversation_id,generation,source_event_batch_digest,binding_digest)
          JOIN turn_attempts next ON next.attempt_id=n.attempt_id AND next.logical_conversation_id=n.logical_conversation_id
          WHERE b.logical_conversation_id=? AND b.generation=? AND a.model_turn_id=? AND a.state='failed'
          AND n.attempt_no>b.attempt_no AND next.state='answered'")?.exists(params![l,head.generation,prior])?)
    }

    pub fn previous_background_checkpoint(
        &self,
        c: ForegroundExecution,
        prior: &str,
    ) -> Result<Option<Value>> {
        let tx = self.db.unchecked_transaction()?;
        c.check(&tx, false)?;
        let record=tx.query_row("SELECT r.record_json,r.digest FROM background_admissions n JOIN background_admissions b
          USING(logical_conversation_id,generation,source_event_batch_digest,binding_digest)
          JOIN turn_attempts a ON a.attempt_id=b.attempt_id AND a.logical_conversation_id=b.logical_conversation_id
          JOIN foreground_execution_records r ON r.attempt_id=a.attempt_id AND r.logical_conversation_id=b.logical_conversation_id AND r.generation=b.generation AND r.turn_id=a.model_turn_id
          WHERE n.attempt_id=? AND n.attempt_no>b.attempt_no AND NOT EXISTS(SELECT 1 FROM background_admissions x JOIN turn_attempts y USING(attempt_id,logical_conversation_id) WHERE x.logical_conversation_id=n.logical_conversation_id AND x.generation=n.generation AND x.source_event_batch_digest=n.source_event_batch_digest AND x.attempt_no>b.attempt_no AND x.attempt_no<n.attempt_no AND y.state!='cancelled') AND a.model_turn_id=? AND a.state='failed' AND r.record_id=a.model_turn_id AND r.record_json IS NOT NULL",
          params![c.attempt,prior],|r|Ok((r.get::<_,String>(0)?,r.get::<_,String>(1)?))).optional()?;
        let Some((raw, digest)) = record else {
            return Err(Error::Fenced);
        };
        if hash(raw.as_bytes()) != digest {
            return Err(Error::DigestConflict);
        }
        let mut m: Value = serde_json::from_str(&raw)?;
        Ok(m.get_mut("providerCheckpoint").map(Value::take))
    }

    pub fn quiet_background_turns(&self, w: &str, bot: &str, l: &str) -> Result<Vec<Value>> {
        self.select_quiet_turns(w, bot, l, None)
    }
    pub fn quiet_background_turn(
        &self,
        w: &str,
        bot: &str,
        l: &str,
        turn: &str,
    ) -> Result<Option<Value>> {
        Ok(self.select_quiet_turns(w, bot, l, Some(turn))?.pop())
    }
    fn select_quiet_turns(
        &self,
        w: &str,
        bot: &str,
        l: &str,
        turn: Option<&str>,
    ) -> Result<Vec<Value>> {
        let mut q=self.db.prepare("SELECT r.record_json,r.digest FROM logical_conversations c JOIN turn_attempts a USING(logical_conversation_id)
            JOIN background_admissions b USING(logical_conversation_id,attempt_id)
            JOIN foreground_execution_records r ON r.attempt_id=a.attempt_id AND r.turn_id=a.model_turn_id AND r.logical_conversation_id=c.logical_conversation_id
            WHERE c.workspace_id=? AND c.bot_id=? AND c.logical_conversation_id=? AND a.attempt_kind='background' AND a.state='answered'
            AND a.timeline_message_id IS NULL AND b.generation=r.generation AND r.record_json->>'kind'='agent_turn'
            AND r.record_id=r.turn_id AND (?4 IS NULL OR r.turn_id=?4) AND json_type(r.record_json,'$.quietSummary')='object' ORDER BY a.updated_at DESC,a.attempt_id LIMIT 512")?;
        let mut out = self.bus_quiet_rows(w, bot, l, turn)?;
        let mut rows = q.query(params![w, bot, l, turn])?;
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

pub(super) fn proven_failure(
    tx: &Connection,
    c: ForegroundExecution,
    tool_count: usize,
    background: bool,
) -> Result<bool> {
    proven_read_only(tx, c, tool_count, background, "error")
}

pub(super) fn proven_read_only(
    tx: &Connection,
    c: ForegroundExecution,
    tool_count: usize,
    background: bool,
    outcome: &str,
) -> Result<bool> {
    let (raw,digest):(String,String)=tx.query_row("SELECT record_json,digest FROM foreground_execution_records WHERE logical_conversation_id=? AND generation=? AND attempt_id=? AND turn_id=? AND record_id=turn_id",params![c.logical,c.generation,c.attempt,c.turn],|r|Ok((r.get(0)?,r.get(1)?)))?;
    if hash(raw.as_bytes()) != digest {
        return Err(Error::DigestConflict);
    }
    let m: Value = serde_json::from_str(&raw)?;
    if m["kind"] != "agent_turn"
        || m["turnKind"] != if background { "wake" } else { "user" }
        || m["meta"]["diagnosticTiming"]["outcome"] != outcome
        || if outcome == "stopped" {
            m["turnId"] != c.turn || m["meta"]["userStopped"] != true
        } else if outcome == "yielded" {
            m["turnId"] != c.turn || m["meta"]["yieldCount"].as_u64().unwrap_or(0) == 0
        } else if background {
            m["meta"]["modelRejected"] != true
        } else {
            (m["meta"]["streamInterrupted"] != true && m["meta"]["modelRejected"] != true)
                || m["turnId"] != c.turn
        }
    {
        return Ok(false);
    }
    let mut seen = std::collections::HashSet::new();
    for round in m["rounds"].as_array().ok_or(Error::Invalid)? {
        for call in round["toolCalls"].as_array().into_iter().flatten() {
            let denied_read = outcome == "stopped"
                && !background
                && call["capabilityId"] == "unknown"
                && call["name"] == "list_objectives"
                && call["effectStatus"] == "denied"
                && call["dispatchOutcome"] == "not_dispatched"
                && call["result"]["error"] == "tool_not_projected";
            if !denied_read
                && !matches!(
                    call["capabilityId"].as_str(),
                    Some("local.delegation.get_session" | "local.file.read")
                )
                && !(!background
                    && matches!(outcome, "yielded" | "stopped" | "error")
                    && matches!(
                        call["capabilityId"].as_str(),
                        Some("local.file.list" | "local.objective.list")
                    ))
                || call["evidenceRef"].as_str().is_none_or(str::is_empty)
                || !matches!(
                    call["effectStatus"].as_str(),
                    Some("success" | "error" | "denied" | "failed")
                )
                || call["dispatchOutcome"] == "unknown"
                || !seen.insert(call["toolCallId"].as_str().ok_or(Error::Invalid)?)
            {
                return Ok(false);
            }
        }
    }
    Ok(seen.len() == tool_count)
}

#[derive(Clone, Copy)]
pub enum LifecycleAnchor<'a> {
    Routine {
        routine: &'a str,
        run: &'a str,
        conversation: &'a str,
    },
    Welcome,
    Readme,
    Resume {
        session: &'a str,
        request: &'a str,
    },
}

impl MatterKernelV10 {
    pub fn lifecycle_anchor(
        &mut self,
        f: Fence,
        bot: &str,
        l: &str,
        anchor: LifecycleAnchor,
        text: &str,
    ) -> Result<String> {
        if text.trim().is_empty() || text.len() > 200_000 {
            return Err(Error::Invalid);
        }
        let (purpose, entity) = match anchor {
            LifecycleAnchor::Routine {
                routine,
                run,
                conversation,
            } if !routine.is_empty() && !run.is_empty() && !conversation.is_empty() => (
                "routine",
                hash(&serde_json::to_vec(&(l, routine, run, conversation))?),
            ),
            LifecycleAnchor::Welcome => ("welcome", l.to_owned()),
            LifecycleAnchor::Readme => ("readme", l.to_owned()),
            LifecycleAnchor::Resume { session, request }
                if !session.is_empty() && !request.is_empty() =>
            {
                ("resume", hash(&serde_json::to_vec(&(l, session, request))?))
            }
            _ => return Err(Error::Invalid),
        };
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        f.check(&tx)?;
        foreground::head(&tx, f.workspace, bot, l)?;
        let id = deterministic_message_id(f.workspace, bot, l, "lifecycle", &entity, purpose);
        if let Some((raw,digest))=tx.query_row("SELECT payload_json,payload_digest FROM timeline_outbox WHERE deterministic_message_id=? AND target_logical_conversation_id=?",params![id,l],|r|Ok((r.get::<_,String>(0)?,r.get::<_,String>(1)?))).optional()? {
            if hash(raw.as_bytes())!=digest{return Err(Error::DigestConflict)}
            if serde_json::from_str::<Value>(&raw)?["text"]!=text{return Err(Error::OperationConflict)}
        }else{
            let at=crate::lease::stamp(f.now).map_err(|_|Error::Invalid)?;
            let mut msg=json!({"id":id,"kind":if purpose=="welcome" {"agent_reply"}else{"system_card"},
                "role":"assistant","content":text,"createdAt":at,"meta":{"lifecycle":purpose}});
            if let LifecycleAnchor::Routine {routine,run,conversation}=anchor {
                msg["kind"]=json!("agent_reply");
                msg["memorySourceOrigin"]=json!(peer_protocol::memory::MemorySourceOrigin::DaemonRoutine);
                msg["memorySourceAdmission"]=json!("blocked");
                msg["meta"]=json!({"routineId":routine,"runId":run,"routineConversationId":conversation});
            }
            v10_timeline::enqueue(&tx,f,l,"lifecycle",&entity,purpose,&json!({"message":msg,"text":text,"createdAt":at}))?;
        }
        tx.commit()?;
        Ok(id)
    }
}

impl MatterKernelV10 {
    /// A bot wait is acknowledged only by a closed background attempt on
    /// this registration. No foreground message or uncommitted draft counts.
    pub fn observed_waits(
        &self,
        w: &str,
        bot: &str,
        l: &str,
        ids: &[&str],
    ) -> Result<std::collections::HashSet<String>> {
        let tx = self.db.unchecked_transaction()?;
        foreground::head(&tx, w, bot, l)?;
        let mut q=tx.prepare("SELECT r.record_json,r.digest FROM foreground_execution_records r
            JOIN background_admissions b USING(logical_conversation_id,generation,attempt_id)
            JOIN turn_attempts a ON a.attempt_id=b.attempt_id AND a.logical_conversation_id=b.logical_conversation_id
            WHERE a.logical_conversation_id=? AND a.state='answered' AND a.attempt_kind='background'
            AND r.turn_id=a.model_turn_id AND r.record_id=r.turn_id AND r.record_json->>'kind'='agent_turn'
            AND json_type(r.record_json,'$.meta.wakeEventIds')='array'
            AND EXISTS(SELECT 1 FROM json_each(r.record_json,'$.meta.wakeEventIds') e WHERE e.value IN (SELECT value FROM json_each(?)))")?;
        let mut rows = q.query(params![l, json!(ids).to_string()])?;
        let mut seen = std::collections::HashSet::new();
        while let Some(row) = rows.next()? {
            let raw: String = row.get(0)?;
            if hash(raw.as_bytes()) != row.get::<_, String>(1)? {
                return Err(Error::Corrupt);
            }
            let record: Value = serde_json::from_str(&raw)?;
            let meta = &record["meta"];
            if !meta["errorCode"].is_null()
                || matches!(
                    meta["diagnosticTiming"]["outcome"].as_str(),
                    Some("stopped" | "error" | "cancelled")
                )
            {
                continue;
            }
            for event in meta["wakeEventIds"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
            {
                if ids.contains(&event) {
                    seen.insert(event.to_owned());
                }
            }
        }
        Ok(seen)
    }
}

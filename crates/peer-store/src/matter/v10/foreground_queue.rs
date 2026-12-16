//! ADR 85 permits a trusted surface to queue an ordinary user input while
//! another host owns execution. This transaction cannot claim or execute it.
use super::*;

pub struct ForegroundSubmission<'a> {
    pub workspace: &'a str,
    pub bot: &'a str,
    pub logical: &'a str,
    pub generation: i64,
    pub input: &'a str,
    pub text: &'a str,
    pub question: Option<&'a str>,
    pub admission: Option<&'a InputAdmission>,
    pub now: i64,
}
impl MatterKernelV10 {
    pub fn foreground_answer(
        &self,
        workspace: &str,
        bot: &str,
        logical: &str,
        question: &str,
    ) -> Result<Option<String>> {
        Ok(self.db.query_row("SELECT q.input_id FROM foreground_answers q JOIN logical_conversations l USING(logical_conversation_id)
            WHERE l.workspace_id=? AND l.bot_id=? AND l.logical_conversation_id=? AND q.question_id=?",
            params![workspace,bot,logical,question],|r|r.get(0)).optional()?)
    }

    pub fn admit_foreground(&mut self, request: ForegroundSubmission<'_>) -> Result<String> {
        self.admit_foreground_message(request, None)
    }
    pub fn foreground_submission(
        &self,
        workspace: &str,
        bot: &str,
        logical: &str,
        input: &str,
    ) -> Result<Option<Value>> {
        let tx = self.db.unchecked_transaction()?;
        super::super::erasure::check_pending(&tx).map_err(|_| Error::Fenced)?;
        let found=tx.query_row("SELECT t.payload_json,t.payload_digest,i.binding_json FROM input_admissions i JOIN logical_conversations l USING(logical_conversation_id)
        JOIN timeline_outbox t ON t.deterministic_message_id=i.input_ref AND t.target_logical_conversation_id=l.logical_conversation_id
        WHERE l.workspace_id=? AND l.bot_id=? AND l.logical_conversation_id=? AND i.input_id=? AND t.entity_kind='input' AND t.purpose='input'",
          params![workspace,bot,logical,input],|r|Ok((r.get::<_,String>(0)?,r.get::<_,String>(1)?,r.get::<_,Option<String>>(2)?))).optional()?;
        let Some((raw, digest, admission)) = found else {
            return Ok(None);
        };
        let body: Value = serde_json::from_str(&raw)?;
        if hash(raw.as_bytes()) != digest || body["input"] != input {
            return Err(Error::Corrupt);
        }
        if body.get("matterId").is_some() {
            return Err(Error::OperationConflict);
        }
        let mut message = body["message"].clone();
        if !message.is_object() {
            return Err(Error::Conflict);
        }
        if let Some(binding) = admission {
            let a: InputAdmission = serde_json::from_str(&binding)?;
            message["lockedRuntime"] = json!(a.locked);
            message["runtimeOverride"] = json!(a.binding);
            message["memorySourceAdmission"] = a.memory_admission;
            message["memoryProposalEpoch"] = json!(a.memory_epoch);
        }
        message["workspaceId"] = json!(workspace);
        message["text"] = body["text"].clone();
        Ok(Some(message))
    }
    pub fn admit_foreground_message(
        &mut self,
        request: ForegroundSubmission<'_>,
        message: Option<&Value>,
    ) -> Result<String> {
        let ForegroundSubmission {
            workspace,
            bot,
            logical,
            generation,
            input,
            text,
            question,
            admission,
            now,
        } = request;
        if input.trim().is_empty()
            || (text.trim().is_empty()
                && message.is_none_or(|m| m["attachments"].as_array().is_none_or(Vec::is_empty)))
            || message.is_some_and(|m| {
                m["kind"] != "user_input"
                    || m["role"] != "user"
                    || m["inputId"] != input
                    || m["content"] != text
                    || m.get("lockedRuntime").is_some()
                    || m.get("runtimeOverride").is_some()
            })
            || text.len() > 200000
            || question.is_some_and(|q| q.trim().is_empty())
            || admission.is_some_and(|a| a.bot != bot || a.generation != generation)
        {
            return Err(Error::Invalid);
        }
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        version(&tx)?;
        if !tx.prepare("SELECT 1 FROM logical_conversations l JOIN workspace_writer w USING(workspace_id)
          WHERE w.workspace_id=? AND w.mode='active' AND l.bot_id=? AND l.logical_conversation_id=?
          AND coalesce((SELECT max(generation) FROM foreground_boundaries b WHERE b.logical_conversation_id=l.logical_conversation_id),0)=?")?
          .exists(params![workspace,bot,logical,generation])?{return Err(Error::Fenced)}
        let key = hash(&serde_json::to_vec(&(
            "foreground",
            logical,
            input,
            text,
            question,
        ))?);
        if let Some((attempt, old)) = tx
            .query_row(
                "SELECT attempt_id,idempotency_key FROM turn_attempts
           WHERE logical_conversation_id=? AND input_id=? AND parent_attempt_id IS NULL",
                params![logical, input],
                |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)),
            )
            .optional()?
        {
            return if old == key {
                Ok(attempt)
            } else {
                Err(Error::OperationConflict)
            };
        }
        let attempt = id();
        let at = crate::lease::stamp(now).map_err(|_| Error::Invalid)?;
        let entity = hash(&serde_json::to_vec(&(logical, input))?);
        let mut body = json!({"text":text,"input":input,"createdAt":at,"questionId":question});
        if let Some(m) = message {
            body["message"] = m.clone();
        }
        let message = v10_timeline::enqueue_pending(
            &tx,
            (workspace, now),
            logical,
            "input",
            &entity,
            "input",
            &body,
        )?;
        tx.execute("INSERT INTO turn_attempts(attempt_id,logical_conversation_id,input_id,input_ref,idempotency_key,fingerprint,state,created_at,updated_at)
           VALUES(?,?,?,?,?,?,'queued',?,?)",params![attempt,logical,input,message,key,hash(text.as_bytes()),now,now])?;
        tx.execute("INSERT INTO input_admissions(logical_conversation_id,input_id,original_attempt_id,input_ref,generation,binding_json)
           VALUES(?,?,?,?,?,?)",params![logical,input,attempt,message,generation,admission.map(serde_json::to_string).transpose()?])?;
        if let Some(q) = question {
            one(tx.execute("INSERT INTO foreground_answers VALUES(?,?,?) ON CONFLICT(logical_conversation_id,question_id) DO NOTHING",params![logical,q,input])?)?;
        }
        one(tx.execute("UPDATE workspace_writer SET projection_seq=projection_seq+1 WHERE workspace_id=? AND mode='active'",[workspace])?)?;
        tx.commit()?;
        Ok(attempt)
    }
}

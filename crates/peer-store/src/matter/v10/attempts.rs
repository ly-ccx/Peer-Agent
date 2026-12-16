use super::*;
use peer_protocol::projection::FailureV1;

#[derive(Serialize)]
pub enum Transition<'a> {
    Preparing,
    Running(&'a str),
    Answered,
    Failed(&'a FailureV1),
    Cancelled,
    EffectUnknown,
}
#[derive(Serialize)]
pub struct Reconciliation<'a> {
    pub operation_ref: &'a str,
    pub evidence_ref: &'a str,
    pub effect_confirmed: bool,
}
#[derive(Clone, Copy, Serialize)]
pub struct TaskInput<'a> {
    pub bot: &'a str,
    pub matter: &'a str,
    pub expected_version: Option<i64>,
}

impl MatterKernelV10 {
    pub fn enqueue_input(
        &mut self,
        op: Operation,
        l: &str,
        input: &str,
        text: &str,
    ) -> Result<String> {
        self.enqueue_scoped_input(op, l, input, text, None)
    }

    pub fn enqueue_scoped_input(
        &mut self,
        op: Operation,
        l: &str,
        input: &str,
        text: &str,
        task: Option<TaskInput<'_>>,
    ) -> Result<String> {
        let args = match task {
            Some(t) => json!([l, input, text, t]),
            None => json!([l, input, text]),
        };
        self.write_tx(op, "input", task.map(|t| t.matter), args, |db| {
            if input.is_empty() || text.trim().is_empty() {
                return Err(Error::Invalid);
            }
            let mut body = json!({"text":text,"input":input});
            if let Some(task) = task {
                // Resolve the current brief under the writer lock. Retries return the
                // original receipt before consulting any later version of the task.
                let (revision, brief, status): (i64, i64, String) = db.query_row(
                    "SELECT revision,brief_revision,status FROM matters WHERE scope=? AND owner_bot_id=?
                     AND logical_conversation_id=? AND matter_id=?",
                    params![op.fence.workspace,task.bot,l,task.matter],
                    |row| Ok((row.get(0)?,row.get(1)?,row.get(2)?)))?;
                if task.expected_version.is_some_and(|expected| expected!=revision)
                    || !matches!(status.as_str(),"pending"|"waiting"|"in_progress") {
                    return Err(Error::Conflict);
                }
                body["matterId"] = json!(task.matter);
                body["matterVersion"] = json!(revision);
                body["briefRevision"] = json!(brief);
            }
            let attempt = id();
            let entity = hash(json!([l, input]).to_string().as_bytes());
            let message = v10_timeline::enqueue(
                db,
                op.fence,
                l,
                "input",
                &entity,
                "input",
                &body,
            )?;
            db.execute(
                "INSERT INTO
                  turn_attempts(attempt_id,logical_conversation_id,input_id,input_ref,idempotency_key,fingerprint,state,created_at,updated_at)
                  VALUES(?,?,?,?,?,?,'queued',?,?)",
                params![
                    attempt,
                    l,
                    input,
                    message,
                    op.scoped(),
                    hash(text.as_bytes()),
                    op.fence.now,
                    op.fence.now
                ],
            )?;
            Ok(attempt)
        })
    }
    pub fn retry_attempt(&mut self, op: Operation, parent: &str, version: i64) -> Result<String> {
        self.write_tx(op, "retry_input", None, (parent, version), |db| {
            let attempt = id();
            one(db.execute(
                "INSERT INTO
                  turn_attempts(attempt_id,logical_conversation_id,input_id,input_ref,idempotency_key,fingerprint,state,created_at,updated_at,parent_attempt_id)
                  SELECT ?,logical_conversation_id,input_id,input_ref,?,fingerprint,'queued',?,?,attempt_id FROM
                  turn_attempts JOIN logical_conversations USING(logical_conversation_id) WHERE attempt_id=? AND
                  turn_attempts.version=? AND workspace_id=? AND state='failed' AND retryable=1 AND
                  superseded_by_attempt_id IS NULL",
                params![
                    attempt,
                    op.scoped(),
                    op.fence.now,
                    op.fence.now,
                    parent,
                    version,
                    op.fence.workspace
                ],
            )?)?;
            Ok(attempt)
        })
    }
    pub fn transition_attempt(
        &mut self,
        op: Operation,
        attempt: &str,
        version: i64,
        next: Transition,
    ) -> Result<String> {
        self.move_attempt(op, attempt, version, next, None)
    }
    pub fn reconcile_effect_unknown(
        &mut self,
        op: Operation,
        attempt: &str,
        version: i64,
        next: Transition,
        proof: Reconciliation,
    ) -> Result<String> {
        if proof.operation_ref.is_empty()
            || proof.evidence_ref.is_empty()
            || !matches!(
                (&next, proof.effect_confirmed),
                (Transition::Answered, true)
                    | (Transition::Failed(_) | Transition::Cancelled, false)
            )
        {
            return Err(Error::Invalid);
        }
        self.move_attempt(op, attempt, version, next, Some(proof))
    }
    fn move_attempt(
        &mut self,
        op: Operation,
        attempt: &str,
        version: i64,
        next: Transition,
        proof: Option<Reconciliation>,
    ) -> Result<String> {
        self.write_tx(
            op,
            "transition",
            None,
            (attempt, version, &next, &proof),
            |db| {
                let (state, parent, l, key): (String, Option<String>, String, String) = db
                    .query_row(
                        "SELECT state,parent_attempt_id,logical_conversation_id,idempotency_key FROM turn_attempts JOIN
                          logical_conversations USING(logical_conversation_id) WHERE attempt_id=? AND version=? AND
                          workspace_id=? AND (lease_until IS NULL OR state='effect_unknown' OR
                          (lease_owner=? AND lease_until>?))",
                        params![attempt, version, op.fence.workspace,op.fence.owner,op.fence.now],
                        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
                    )
                    .optional()?
                    .ok_or(Error::Conflict)?;
                if let Some(p) = &proof {
                    if state != "effect_unknown" || p.operation_ref != key {
                        return Err(Error::Conflict);
                    }
                    db.execute(
                        "INSERT INTO effect_proofs VALUES(?,?,?,?)",
                        params![attempt, p.operation_ref, p.evidence_ref, p.effect_confirmed],
                    )?;
                } else if !matches!(state.as_str(), "queued" | "preparing" | "running") {
                    return Err(Error::Conflict);
                }
                let mut diagnostic = Value::Null;
                let mut model = None;
                let to = match next {
                    Transition::Preparing if state == "queued" => "preparing",
                    Transition::Running(turn) if state == "preparing" && !turn.is_empty() => {
                        model = Some(turn);
                        "running"
                    }
                    Transition::Answered if state == "running" || proof.is_some() => "answered",
                    Transition::Failed(failure) => {
                        diagnostic = serde_json::to_value(failure)?;
                        if diagnostic["subject"]["attemptId"] != attempt {
                            return Err(Error::Invalid);
                        }
                        v10_timeline::enqueue(
                            db,
                            op.fence,
                            &l,
                            "attempt",
                            attempt,
                            "failure",
                            &diagnostic,
                        )?;
                        "failed"
                    }
                    Transition::Cancelled => "cancelled",
                    Transition::EffectUnknown => "effect_unknown",
                    _ => return Err(Error::Conflict),
                };
                one(db.execute(
                    "UPDATE turn_attempts SET
                      state=?,model_turn_id=coalesce(?,model_turn_id),failure_stage=?,failure_cause_code=?,diagnostic_json=?,user_safe_message=?,retryable=?,updated_at=?,version=version+1
                      WHERE attempt_id=? AND version=? AND state=?",
                    params![
                        to,
                        model,
                        diagnostic["failureStage"].as_str(),
                        diagnostic["causeCode"].as_str(),
                        (!diagnostic.is_null()).then(|| diagnostic.to_string()),
                        diagnostic["userSafeMessage"].as_str(),
                        diagnostic["retryable"].as_bool().unwrap_or(false),
                        op.fence.now,
                        attempt,
                        version,
                        state
                    ],
                )?)?;
                if let Some(parent) = parent
                    && matches!(to, "running" | "answered" | "cancelled")
                {
                    db.execute("UPDATE turn_attempts SET superseded_by_attempt_id=?,version=version+1,updated_at=? WHERE
                      attempt_id=? AND state='failed' AND superseded_by_attempt_id IS NULL", params![attempt, op.fence.now, parent])?;
                }
                Ok(attempt.into())
            },
        )
    }
}

impl MatterKernelV10 {
    /// A queued input, a failed turn and absence of a receipt prove nothing about execution.
    /// Only accept the host's committed answer for this exact invocation and indexed message.
    pub fn indexed_answer(
        &self,
        w: &str,
        bot: &str,
        l: &str,
        attempt: &AttemptRecord,
    ) -> Result<Option<String>> {
        let message = deterministic_message_id(w, bot, l, "attempt", &attempt.attempt_id, "answer");
        let durable=self.db.prepare("SELECT 1 FROM turn_attempts a
            JOIN logical_conversations c USING(logical_conversation_id)
            JOIN timeline_outbox t ON t.entity_id=a.attempt_id AND t.target_logical_conversation_id=c.logical_conversation_id
            JOIN message_index i ON i.message_id=t.deterministic_message_id AND i.payload_digest=t.payload_digest
            JOIN conversation_segments s ON s.segment_id=i.segment_id AND s.logical_conversation_id=c.logical_conversation_id
            JOIN control_operations o ON o.scope=c.workspace_id AND o.operation_id=a.idempotency_key AND o.subject_id=a.attempt_id
            WHERE c.workspace_id=? AND c.bot_id=? AND c.logical_conversation_id=? AND a.attempt_id=? AND a.version=?
            AND a.state='effect_unknown' AND a.idempotency_key=? AND t.entity_kind='attempt' AND t.purpose='answer'
            AND t.deterministic_message_id=? AND t.state='acked' AND o.state='committed'
            AND o.method='turn_answer' AND o.receipt_json->>'messageId'=i.message_id AND o.receipt_json->>'digest'=i.payload_digest")?
            .exists(params![w,bot,l,attempt.attempt_id,attempt.version,attempt.idempotency_key,message])?;
        Ok(durable.then_some(message))
    }
}

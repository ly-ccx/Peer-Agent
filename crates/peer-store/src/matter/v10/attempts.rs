use super::*;
use peer_protocol::{
    projection::FailureV1,
    runtime_harness::{LockedConversationRuntime, RuntimeBinding},
};

#[derive(Clone, Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct InputAdmission {
    pub bot: String,
    pub generation: i64,
    pub locked: LockedConversationRuntime,
    pub binding: RuntimeBinding,
    pub policy_revision: u64,
    pub provider_digest: String,
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub memory_admission: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory_epoch: Option<u64>,
}
pub struct ClaimedInput {
    pub retry: bool,
    pub continuation: bool,
    pub reissue_turn: Option<String>,
    pub admission: InputAdmission,
    pub isolated: bool,
    pub text: String,
    pub matter: Option<String>,
    pub brief_revision: Option<u64>,
    pub surface: String,
    pub created_at: String,
    pub source_matter_id: Option<String>,
    pub source_result_id: Option<String>,
}
pub(super) fn save_admission(
    db: &Connection,
    id: &str,
    value: Option<&InputAdmission>,
) -> Result<()> {
    let binding = value.map(serde_json::to_string).transpose()?;
    one(db.execute("INSERT INTO input_admissions(logical_conversation_id,input_id,original_attempt_id,input_ref,generation,binding_json)
        SELECT logical_conversation_id,input_id,attempt_id,input_ref,?,? FROM turn_attempts WHERE attempt_id=? AND parent_attempt_id IS NULL",
        params![value.map_or(0,|a|a.generation),binding,id])?)
}

#[derive(Serialize)]
pub enum Transition<'a> {
    Preparing,
    Running(&'a str),
    Answered,
    Failed(&'a FailureV1),
    Suspend(usize),
    Stopped(usize),
    Interrupted(&'a FailureV1, usize),
    Cancelled,
    LostExecution,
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
    pub surface: &'a str,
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
        self.enqueue_admitted_input(op, l, input, text, task, None)
    }
    pub fn enqueue_admitted_input(
        &mut self,
        op: Operation,
        l: &str,
        input: &str,
        text: &str,
        task: Option<TaskInput<'_>>,
        admission: Option<&InputAdmission>,
    ) -> Result<String> {
        // A duplicate submission must find its original receipt even after a model change.
        let args = match task {
            Some(t) => json!([l, input, text, t]),
            None => json!([l, input, text]),
        };
        self.write_tx(op, "input", task.map(|t| t.matter), args, |db| {
            if input.is_empty() || text.trim().is_empty() {
                return Err(Error::Invalid);
            }
            let at=crate::lease::stamp(op.fence.now).map_err(|_|Error::Invalid)?;
            let mut body = json!({"text":text,"input":input,"createdAt":at});
            if let Some(a)=admission
                && (task.is_some_and(|t| t.bot!=a.bot) || !db.prepare("SELECT 1 FROM logical_conversations c
                  WHERE workspace_id=? AND bot_id=? AND logical_conversation_id=? AND
                  coalesce((SELECT max(generation) FROM foreground_boundaries b WHERE b.logical_conversation_id=c.logical_conversation_id),0)=?")?
                  .exists(params![op.fence.workspace,a.bot,l,a.generation])?) {
                    return Err(Error::Conflict)
            }
            if let Some(task) = task {
                // Resolve the current brief under the writer lock. Retries return the
                // original receipt before consulting any later version of the task.
                let (revision, brief, status, reopen): (i64, i64, String,i64) = db.query_row(
                    "SELECT revision,brief_revision,status,coalesce(json_array_length(brief_json,'$.deliveryHistory'),0) FROM matters WHERE scope=? AND owner_bot_id=?
                     AND logical_conversation_id=? AND matter_id=?",
                    params![op.fence.workspace,task.bot,l,task.matter],
                    |row| Ok((row.get(0)?,row.get(1)?,row.get(2)?,row.get(3)?)))?;
                if task.expected_version.is_some_and(|expected| expected!=revision)
                    || !matches!(status.as_str(),"pending"|"waiting"|"in_progress") {
                    return Err(Error::Conflict);
                }
                body["matterId"] = json!(task.matter);
                body["surface"]=json!(task.surface);
                body["matterVersion"] = json!(revision);
                body["reopenEpoch"]=json!(reopen);
                body["briefRevision"] = json!(brief);
                // The timeline input is the owner receipt. Index this boundary for
                // Matter retries without answering any open gate or copying text.
                if admission.is_some() && !matches!(task.surface,"decision_gate"|"auto_wake"|"auto-wake"){
                    let seq:i64=db.query_row("UPDATE matters SET retry_total=0,retry_idle=0,activity_seq=activity_seq+1 WHERE scope=? AND matter_id=? RETURNING activity_seq",
                        params![op.fence.workspace,task.matter],|r|r.get(0))?;
                    db.execute("INSERT INTO matter_activities(activity_id,matter_id,seq,kind,actor_kind,body,payload_json,operation_id,created_at) VALUES(?,?,?,'comment','user','',?,?,?)",
                        params![op.scoped(),task.matter,seq,json!({"input":input,"matterVersion":revision}).to_string(),op.key,at])?;
                }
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
            save_admission(db,&attempt,admission)?;
            Ok(attempt)
        })
    }
    pub fn legacy_retry_receipt(
        &self,
        w: &str,
        bot: &str,
        l: &str,
        key: &str,
        parent: &str,
        version: i64,
    ) -> Result<Option<Value>> {
        let fingerprint = hash(json!([l, parent, version]).to_string().as_bytes());
        let raw:Option<String>=self.db.query_row("SELECT o.receipt_json FROM control_operations o JOIN logical_conversations c ON c.workspace_id=o.scope
            JOIN turn_attempts a ON a.logical_conversation_id=c.logical_conversation_id AND a.attempt_id=o.subject_id
            WHERE o.scope=? AND c.bot_id=? AND c.logical_conversation_id=? AND o.operation_id=? AND o.principal='legacy-input-retry'
            AND o.method='retry_attempt' AND o.state='committed' AND o.subject_id=? AND o.fingerprint=?",
            params![w,bot,l,key,parent,fingerprint],|r|r.get(0)).optional()?;
        raw.map(|r| serde_json::from_str(&r).map_err(Into::into))
            .transpose()
    }
    #[cfg(test)]
    pub(super) fn retry_attempt(
        &mut self,
        op: Operation,
        parent: &str,
        version: i64,
    ) -> Result<String> {
        self.retry_checked(op, parent, version, |_| true)
    }
    pub fn retry_checked(
        &mut self,
        op: Operation,
        parent: &str,
        version: i64,
        authorize: impl FnOnce(&InputAdmission) -> bool,
    ) -> Result<String> {
        self.retry_with(
            op,
            parent,
            version,
            retry_lineage::Point::General,
            |_, _, raw| {
                Ok(raw
                    .and_then(|data| serde_json::from_str(data).ok())
                    .as_ref()
                    .is_some_and(authorize))
            },
        )
    }
    pub(super) fn retry_with(
        &mut self,
        op: Operation,
        parent: &str,
        version: i64,
        point: retry_lineage::Point,
        authorize: impl FnOnce(&Connection, &Value, Option<&str>) -> Result<bool>,
    ) -> Result<String> {
        let desktop = matches!(point, retry_lineage::Point::Desktop(_));
        self.write_tx(op, point.method(), None, (parent, version), |db| {
            let attempt = id();
            let candidate:(String,Option<String>)=db.query_row("SELECT a.logical_conversation_id,i.binding_json FROM turn_attempts a
                JOIN logical_conversations l USING(logical_conversation_id)
                JOIN input_admissions i USING(logical_conversation_id,input_id)
                WHERE a.attempt_id=? AND a.version=? AND l.workspace_id=? AND (a.state='failed' OR (a.state='cancelled' AND EXISTS(SELECT 1 FROM foreground_user_stops s WHERE s.attempt_id=a.attempt_id AND s.turn_id=a.model_turn_id))) AND (a.retryable=1 OR (? AND a.model_turn_id IS NOT NULL)) AND a.attempt_kind='foreground'
                AND a.superseded_by_attempt_id IS NULL",params![parent,version,op.fence.workspace,desktop],|r|Ok((r.get(0)?,r.get(1)?,))).optional()?.ok_or(Error::Conflict)?;
            let (l,binding)=candidate;
            let (original, _) = retry_lineage::check(db, parent, point)?.ok_or(Error::Fenced)?;
            if !authorize(db, &original, binding.as_deref())? {
                use peer_protocol::projection::{CauseCode,FailureFacts,FailureStage,FailureSubjectV1};
                let diagnostic=json!(FailureFacts::new(FailureStage::Selection,CauseCode::BindingInvalid)
                    .bind(FailureSubjectV1::Attempt{attempt_id:attempt.clone()},None,false,true).map_err(|_|Error::Invalid)?);
                one(db.execute("INSERT INTO turn_attempts(attempt_id,logical_conversation_id,input_id,input_ref,idempotency_key,fingerprint,state,
                    created_at,updated_at,parent_attempt_id,failure_stage,failure_cause_code,diagnostic_json,user_safe_message)
                    SELECT ?,logical_conversation_id,input_id,input_ref,?,fingerprint,'failed',?,?,attempt_id,?,?,?,?
                    FROM turn_attempts WHERE attempt_id=? AND version=?",
                    params![attempt,op.scoped(),op.fence.now,op.fence.now,diagnostic["failureStage"].as_str(),diagnostic["causeCode"].as_str(),
                    diagnostic.to_string(),diagnostic["userSafeMessage"].as_str(),parent,version])?)?;
                one(db.execute("UPDATE turn_attempts SET retryable=0,version=version+1,updated_at=? WHERE attempt_id=? AND version=? AND retryable=1",
                    params![op.fence.now,parent,version])?)?;
                let message=v10_timeline::enqueue(db,op.fence,&l,"attempt",&attempt,"failure",&diagnostic)?;
                let receipt=json!({"attemptId":attempt,"originalAttemptId":parent,"expectedVersion":version,"logicalConversationId":l,
                    "messageId":message,"causeCode":diagnostic["causeCode"],"retryable":false,"recommendedNextAction":"resubmit_with_new_input_id"});
                db.execute("INSERT INTO control_operations VALUES(?,'legacy-input-retry',?,'retry_attempt',?,'committed',?,?,?)",
                    params![op.fence.workspace,op.key,hash(json!([l,parent,version]).to_string().as_bytes()),parent,receipt.to_string(),op.fence.now])?;
                return Ok(attempt)
            }
            one(db.execute(
                "INSERT INTO
                  turn_attempts(attempt_id,logical_conversation_id,input_id,input_ref,idempotency_key,fingerprint,state,created_at,updated_at,parent_attempt_id)
                  SELECT ?,logical_conversation_id,input_id,input_ref,?,fingerprint,'queued',?,?,attempt_id FROM
                  turn_attempts JOIN logical_conversations USING(logical_conversation_id) WHERE attempt_id=? AND
                  turn_attempts.version=? AND workspace_id=? AND attempt_kind='foreground' AND (state='failed' OR (state='cancelled' AND EXISTS(SELECT 1 FROM foreground_user_stops s WHERE s.attempt_id=turn_attempts.attempt_id AND s.turn_id=turn_attempts.model_turn_id))) AND (retryable=1 OR (? AND model_turn_id IS NOT NULL)) AND
                  superseded_by_attempt_id IS NULL",
                params![
                    attempt,
                    op.scoped(),
                    op.fence.now,
                    op.fence.now,
                    parent,
                    version,
                    op.fence.workspace,
                    desktop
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
        self.transition_attempt_with_end(op, attempt, version, next, None)
    }

    pub fn transition_attempt_with_end(
        &mut self,
        op: Operation,
        attempt: &str,
        version: i64,
        next: Transition,
        end: Option<&mut MainChatEnd>,
    ) -> Result<String> {
        self.move_attempt(op, attempt, version, next, None, false, end)
    }
    pub fn has_skip_receipt(
        &self,
        workspace: &str,
        bot: &str,
        logical: &str,
        attempt: &str,
        version: i64,
        operation: &str,
    ) -> Result<bool> {
        Ok(self
            .db
            .prepare(
                "SELECT 1 FROM turn_attempts a
            JOIN logical_conversations c USING(logical_conversation_id)
            JOIN matter_idempotency i ON i.scope=c.workspace_id AND i.operation_id=?1
            WHERE c.workspace_id=?2 AND c.bot_id=?3 AND c.logical_conversation_id=?4
              AND a.attempt_id=?5 AND a.attempt_kind='foreground' AND a.state='cancelled'
              AND a.diagnostic_json->>'$.manualResolution.operationId'=?1
              AND a.diagnostic_json->>'$.manualResolution.expectedVersion'=?6
              AND a.diagnostic_json->>'$.manualResolution.decision'='skip_unknown'
              AND json_extract(i.receipt_json,'$')=a.attempt_id",
            )?
            .exists(params![
                operation, workspace, bot, logical, attempt, version
            ])?)
    }

    pub fn foreground_effect_unknown(&self, logical: &str, id: &str) -> Result<bool> {
        Ok(self.db.query_row("SELECT state='effect_unknown' FROM turn_attempts WHERE logical_conversation_id=? AND attempt_id=? AND attempt_kind='foreground'",params![logical,id],|r|r.get(0))?)
    }
    /// A stale confirmation may observe an already closed turn, never a different owner.
    pub fn foreground_closed(
        &self,
        workspace: &str,
        bot: &str,
        logical: &str,
        attempt: &str,
    ) -> Result<bool> {
        let row=self.db.query_row("SELECT c.workspace_id,c.bot_id,c.logical_conversation_id,
          a.attempt_kind='foreground' AND (a.state IN ('answered','cancelled','failed') OR a.superseded_by_attempt_id IS NOT NULL)
          FROM turn_attempts a JOIN logical_conversations c USING(logical_conversation_id) WHERE attempt_id=?",[attempt],
          |r|Ok((r.get::<_,String>(0)?,r.get::<_,String>(1)?,r.get::<_,String>(2)?,r.get::<_,bool>(3)?))).optional()?;
        Ok(row
            .is_some_and(|(w, b, l, closed)| w == workspace && b == bot && l == logical && closed))
    }

    /// Preserve the unknown outcome. Confirmation cannot authorize another dispatch.
    pub fn skip_unknown_foreground(
        &mut self,
        op: Operation,
        bot: &str,
        logical: &str,
        attempt: &AttemptRecord,
        retry: Option<impl FnOnce(&InputAdmission) -> bool>,
        reason: &str,
    ) -> Result<String> {
        if retry.is_some() || reason != "execution_not_proven" {
            return Err(Error::Invalid);
        }
        let id = &attempt.attempt_id;
        let version = attempt.version;
        let f = op.fence;
        self.write_tx(op, "skip_unknown", None, (bot, logical, id, version,retry.is_some()), |db| {
            let audit = json!({"decision":"skip_unknown","actor":"user_panel","confirmed":true,
                "operationId":op.key,"attemptId":id,"expectedVersion":version,"confirmedAtMs":f.now,
                "retryRequested":retry.is_some(),"previousState":"effect_unknown","effect":"unknown","reason":reason});
            one(db.execute("UPDATE turn_attempts SET state='cancelled',retryable=0,
                diagnostic_json=json_object('previousDiagnostic',json(diagnostic_json),'manualResolution',json(?)),
                lease_owner=NULL,lease_until=NULL,updated_at=?,version=version+1
                WHERE attempt_id=? AND version=? AND logical_conversation_id=? AND attempt_kind='foreground'
                AND state='effect_unknown' AND superseded_by_attempt_id IS NULL
                AND EXISTS(SELECT 1 FROM logical_conversations c JOIN workspace_writer w USING(workspace_id)
                    WHERE c.logical_conversation_id=turn_attempts.logical_conversation_id
                    AND c.workspace_id=? AND c.bot_id=?)",
                params![audit.to_string(), f.now, id, version, logical, f.workspace, bot])?)?;
            super::super::v11::scheduler::settle_attempt_blocker(db,f.workspace,logical,id,f.now)?;
            Ok(id.clone())
        })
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
        self.move_attempt(op, attempt, version, next, Some(proof), false, None)
    }
    #[allow(clippy::too_many_arguments)]
    pub(super) fn move_attempt(
        &mut self,
        op: Operation,
        attempt: &str,
        version: i64,
        next: Transition,
        proof: Option<Reconciliation>,
        require_report: bool,
        end: Option<&mut MainChatEnd>,
    ) -> Result<String> {
        let mut pending = main_chat_end::PendingEnd::new(end);
        let receipt = self.write_tx(
            op,
            "transition",
            None,
            (attempt, version, &next, &proof),
            |db| {
                let (state, parent, l, key, bot): (String, Option<String>, String, String, String) = db
                    .query_row(
                        "SELECT state,parent_attempt_id,logical_conversation_id,idempotency_key,bot_id FROM turn_attempts JOIN
                          logical_conversations USING(logical_conversation_id) WHERE attempt_kind='foreground' AND attempt_id=? AND version=? AND
                          workspace_id=? AND (lease_until IS NULL OR state='effect_unknown' OR
                          (lease_owner=? AND lease_until>?))",
                        params![attempt, version, op.fence.workspace,op.fence.owner,op.fence.now],
                        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?)),
                    )
                    .optional()?
                    .ok_or(Error::Conflict)?;
                if matches!(&next, Transition::Running(_)) && parent.is_some() {
                    retry_lineage::check(db, attempt, retry_lineage::Point::Claim)?;
                }
                if let Some(sealed)=db.query_row("SELECT timeline_message_id FROM turn_attempts WHERE attempt_id=?",[attempt],|r|r.get::<_,Option<String>>(0))? {
                    match (&next,&proof) {
                        (Transition::EffectUnknown,None) if state=="running"=>{},
                        (Transition::Answered,Some(p)) if state=="effect_unknown" && p.effect_confirmed && p.evidence_ref==sealed && db.prepare(
                            "SELECT 1 FROM timeline_outbox t JOIN message_index i ON i.message_id=t.deterministic_message_id AND i.payload_digest=t.payload_digest
                             JOIN control_operations o ON o.scope=? AND o.operation_id=? AND o.subject_id=t.entity_id AND o.method='turn_answer' AND o.state='committed'
                             JOIN logical_conversations c ON c.logical_conversation_id=t.target_logical_conversation_id AND c.workspace_id=o.scope AND c.bot_id=o.principal
                             WHERE t.entity_kind='attempt' AND t.entity_id=? AND t.purpose='answer' AND t.target_logical_conversation_id=? AND t.state='acked'
                             AND t.deterministic_message_id=? AND o.receipt_json->>'messageId'=i.message_id AND o.receipt_json->>'digest'=i.payload_digest"
                        )?.exists(params![op.fence.workspace,key,attempt,l,sealed])?=>{},
                        _=>return Err(Error::Fenced)
                    }
                }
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
                if state=="running" && matches!(next,Transition::Failed(_)|Transition::Cancelled|Transition::Interrupted(..)|Transition::Stopped(_)|Transition::Suspend(_))
                    && db.prepare("SELECT 1 FROM foreground_execution_records r WHERE r.attempt_id=? AND r.record_id='launch:'||r.turn_id")?.exists([attempt])? {
                    return Err(Error::Fenced)
                }
                let mut diagnostic = Value::Null;
                let mut model = None;
                let mut to = match next {
                    Transition::Preparing if state == "queued" => "preparing",
                    Transition::Running(turn) if state == "preparing" && !turn.is_empty() => {
                        if db.prepare("SELECT 1 FROM foreground_slices WHERE attempt_id=? AND turn_id=?")?.exists(params![attempt,turn])? {"effect_unknown"} else if let Some(lease)=db.query_row("SELECT lease_generation FROM turn_attempts WHERE attempt_id=? AND model_turn_id IS NOT NULL AND model_turn_id<>?",params![attempt,turn],|r|r.get::<_,i64>(0)).optional()? {
                            if matches!(slices::previous(db,attempt,lease),Ok(Some(_))){model=Some(turn);"running"} else {"effect_unknown"}
                        } else {model=Some(turn);"running"}
                    }
                    Transition::Suspend(n) if state=="running"=>if slices::close(db,op.fence,&l,attempt,n,false).unwrap_or(false){"suspended"}else{"effect_unknown"},
                    Transition::Stopped(n) if state=="running"=>if slices::close(db,op.fence,&l,attempt,n,true)?{"cancelled"}else{"effect_unknown"},
                    Transition::Answered if state == "running" || proof.is_some() => "answered",
                    Transition::Interrupted(_,count) if state!="running" || !foreground_records::can_retry_stream(db,op.fence,&l,attempt,count).unwrap_or(false) => "effect_unknown",
                    Transition::Interrupted(failure,_) | Transition::Failed(failure) => {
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
                    Transition::EffectUnknown | Transition::LostExecution => "effect_unknown",
                    _ => return Err(Error::Conflict),
                };
                if to=="effect_unknown" {
                    diagnostic=external_exit::unknown_diagnostic(db,attempt,if let Transition::Interrupted(f,..)=next{Some(f)}else{None})?;
                    if !matches!(next,Transition::EffectUnknown){
                        to=foreground_effects::interrupted_state(db,attempt,&mut diagnostic)?;
                    }
                }
                one(db.execute(
                    "UPDATE turn_attempts SET
                      state=?,lease_owner=CASE WHEN ?1 IN ('preparing','running') THEN lease_owner END,lease_until=CASE WHEN ?1 IN ('preparing','running') THEN lease_until END,model_turn_id=coalesce(?,model_turn_id),failure_stage=?,failure_cause_code=?,diagnostic_json=?,user_safe_message=?,retryable=CASE WHEN ?1='cancelled' THEN EXISTS(SELECT 1 FROM foreground_user_stops s WHERE s.attempt_id=turn_attempts.attempt_id) ELSE ? END,updated_at=?,version=version+1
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
                if state=="effect_unknown" && proof.is_some() && to!="effect_unknown" {
                    if to=="answered" {
                        let linked=autonomous::confirmed::link(db, op.fence, &bot, &l, Some(attempt))?;
                    if require_report && linked.len()!=1 {return Err(Error::Conflict)}
                    }
                    super::super::v11::scheduler::settle_attempt_blocker(db,op.fence.workspace,&l,attempt,op.fence.now)?;
                }
                if let Some(parent) = parent
                    && matches!(to, "running" | "answered" | "cancelled")
                {
                    db.execute("UPDATE turn_attempts SET superseded_by_attempt_id=?,version=version+1,updated_at=? WHERE
                      attempt_id=? AND state IN ('failed','cancelled') AND superseded_by_attempt_id IS NULL", params![attempt, op.fence.now, parent])?;
                }
                // Both start and yield can discover a broken slice and
                // end the attempt. Use the persisted result in either case.
                if !matches!(to, "preparing" | "running" | "suspended") {
                    pending.prepare(db, op.fence, attempt)?;
                }
                Ok(attempt.into())
            },
        )?;
        pending.committed();
        Ok(receipt)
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

impl MatterKernelV10 {
    /// Return the body only for the current claim. The same query revalidates the
    /// Bot, original task and brief before any input can reach a provider.
    pub fn claimed_input(
        &self,
        f: Fence,
        bot: &str,
        l: &str,
        a: &ClaimedTurnAttempt,
    ) -> Result<Option<ClaimedInput>> {
        f.check(&self.db)?;
        let retry =
            retry_lineage::check(&self.db, &a.attempt_id, retry_lineage::Point::Claim)?.is_some();
        let row=self.db.query_row(
          "SELECT i.binding_json,i.generation,t.payload_json,t.payload_digest,a.fingerprint,
            coalesce((SELECT max(generation) FROM foreground_boundaries b WHERE b.logical_conversation_id=c.logical_conversation_id),0)
           FROM turn_attempts a JOIN logical_conversations c USING(logical_conversation_id)
           JOIN input_admissions i USING(logical_conversation_id,input_id)
           JOIN timeline_outbox t ON t.deterministic_message_id=i.input_ref AND t.target_logical_conversation_id=c.logical_conversation_id
           WHERE c.workspace_id=? AND c.bot_id=? AND c.logical_conversation_id=? AND a.attempt_id=?
             AND a.version=? AND a.state IN ('preparing','running') AND a.lease_owner=? AND a.lease_generation=? AND a.lease_until>?
             AND a.input_id=? AND a.input_ref=? AND i.input_ref=a.input_ref AND i.binding_json IS NOT NULL AND a.timeline_message_id IS NULL
             AND t.entity_kind='input' AND t.purpose='input'
             AND (json_type(t.payload_json,'$.matterId') IS NULL OR EXISTS(
               SELECT 1 FROM matters m WHERE m.scope=c.workspace_id AND m.owner_bot_id=c.bot_id
               AND m.logical_conversation_id=c.logical_conversation_id AND m.matter_id=t.payload_json->>'matterId'
               AND m.brief_revision=t.payload_json->>'briefRevision' AND coalesce(json_array_length(m.brief_json,'$.deliveryHistory'),0)=t.payload_json->>'reopenEpoch' AND m.status IN ('pending','waiting','in_progress')))",
          params![f.workspace,bot,l,a.attempt_id,a.version,f.owner,a.lease_generation,f.now,a.input_id,a.input_ref],
          |r|Ok((r.get::<_,String>(0)?,r.get::<_,i64>(1)?,r.get::<_,String>(2)?,r.get::<_,String>(3)?,r.get::<_,String>(4)?,r.get::<_,i64>(5)?))).optional()?;
        let Some((binding, generation, payload, digest, fp, current)) = row else {
            return Ok(None);
        };
        let admission: InputAdmission = serde_json::from_str(&binding)?;
        let body: Value = serde_json::from_str(&payload)?;
        let text = body["text"].as_str().ok_or(Error::Corrupt)?;
        if admission.bot != bot
            || admission.generation != generation
            || current < generation
            || hash(payload.as_bytes()) != digest
            || body["input"] != a.input_id
            || hash(text.as_bytes()) != fp
        {
            return Err(Error::Corrupt);
        }
        let reissue_turn=self.db.query_row("SELECT p.turn_id FROM foreground_approvals p JOIN turn_attempts a USING(attempt_id) WHERE a.attempt_id=? AND p.phase='yielded' AND a.model_turn_id=p.turn_id",[&a.attempt_id],|r|r.get(0)).optional()?;
        Ok(Some(ClaimedInput {
            retry,
            continuation: self
                .db
                .prepare("SELECT 1 FROM foreground_slices WHERE attempt_id=?")?
                .exists([&a.attempt_id])?,
            reissue_turn,
            admission,
            isolated: current != generation,
            text: text.to_owned(),
            brief_revision: body["briefRevision"].as_u64(),
            surface: body["surface"].as_str().unwrap_or("remote").to_owned(),
            created_at: body["createdAt"].as_str().unwrap_or_default().to_owned(),
            matter: body["matterId"].as_str().map(str::to_owned),
            source_matter_id: body["sourceMatterId"].as_str().map(str::to_owned),
            source_result_id: body["sourceResultId"].as_str().map(str::to_owned),
        }))
    }

    /// A successful model answer and its effect receipt are inseparable.
    pub fn commit_turn_answer(
        &mut self,
        op: Operation,
        bot: &str,
        l: &str,
        a: &ClaimedTurnAttempt,
        text: &str,
    ) -> Result<String> {
        self.commit_turn_answer_with_end(op, bot, l, a, text, None)
    }

    pub fn commit_turn_answer_with_end(
        &mut self,
        op: Operation,
        bot: &str,
        l: &str,
        a: &ClaimedTurnAttempt,
        text: &str,
        end: Option<&mut MainChatEnd>,
    ) -> Result<String> {
        if text.trim().is_empty() || text.len() > 200_000 {
            return Err(Error::Invalid);
        }
        let f = op.fence;
        let mut pending = main_chat_end::PendingEnd::new(end);
        let receipt = self.write_tx(op,"turn_answer",None,(bot,l,a,text),|db|{
            let operation:String=db.query_row("UPDATE turn_attempts SET state='answered',version=version+1,updated_at=?,
               lease_owner=NULL,lease_until=NULL WHERE attempt_id=? AND version=? AND input_id=? AND input_ref=?
               AND lease_owner=? AND lease_generation=? AND lease_until>? AND state='running' AND model_turn_id IS NOT NULL AND timeline_message_id IS NULL
               AND logical_conversation_id=? AND EXISTS(SELECT 1 FROM logical_conversations WHERE workspace_id=? AND bot_id=?
               AND logical_conversation_id=?) RETURNING idempotency_key",
               params![f.now,a.attempt_id,a.version,a.input_id,a.input_ref,f.owner,a.lease_generation,f.now,l,f.workspace,bot,l],
               |r|r.get(0)).optional()?.ok_or(Error::Conflict)?;
            let at=crate::lease::stamp(f.now).map_err(|_|Error::Invalid)?;
            let body=json!({"text":text,"replyTo":[a.input_ref],"attemptId":a.attempt_id,"createdAt":at});
            let message=v10_timeline::enqueue(db,f,l,"attempt",&a.attempt_id,"answer",&body)?;
            let digest=hash(body.to_string().as_bytes());
            db.execute("INSERT INTO control_operations(scope,principal,operation_id,method,fingerprint,state,subject_id,receipt_json,updated_at_ms)
                VALUES(?,?,?,'turn_answer',?,'committed',?,?,?)",
                params![f.workspace,bot,operation,digest,a.attempt_id,json!({"messageId":message,"digest":digest}).to_string(),f.now])?;
            one(db.execute("UPDATE turn_attempts SET timeline_message_id=? WHERE attempt_id=?",params![message,a.attempt_id])?)?;
            pending.prepare(db, f, &a.attempt_id)?;
            Ok(message)
        })?;
        pending.committed();
        Ok(receipt)
    }
}

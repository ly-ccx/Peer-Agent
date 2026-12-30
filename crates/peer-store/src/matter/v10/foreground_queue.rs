//! ADR 85 permits a trusted surface to queue an ordinary user input while
//! another host owns execution. This transaction cannot claim or execute it.
use super::*;
use crate::matter::v11::{
    self, DeliveryTargetKind, ExecutionSlotPhase, MainChatAdmissionOutcome, MainChatConflictKind,
    MainChatDirectOrTray, QueueDrainPolicy, WorkerDeliveryRow,
};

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
    /// Only an ordinary input at the head of this registered timeline may
    /// use the legacy delivery-only retry. Task receipts need their own action.
    pub fn blocked_input_delivery(
        &self,
        w: &str,
        bot: &str,
        l: &str,
    ) -> Result<Option<(String, i64)>> {
        Ok(self.db.query_row("SELECT t.deterministic_message_id,t.version FROM timeline_outbox t
            JOIN logical_conversations c ON c.logical_conversation_id=t.target_logical_conversation_id
            JOIN input_admissions i ON i.logical_conversation_id=c.logical_conversation_id AND i.input_ref=t.deterministic_message_id
            WHERE c.workspace_id=?1 AND c.bot_id=?2 AND c.logical_conversation_id=?3 AND t.state='dead_letter'
            AND t.entity_kind='input' AND t.purpose='input' AND t.payload_json->>'matterId' IS NULL
            AND t.seq=(SELECT seq FROM timeline_outbox WHERE target_logical_conversation_id=?3 AND state!='acked' ORDER BY seq LIMIT 1)",
            params![w,bot,l],|r|Ok((r.get(0)?,r.get(1)?))).optional()?)
    }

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
        version(&tx)?;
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
        let mut message = if body["message"].is_object() {
            body["message"].clone()
        } else if matches!(
            body["surface"].as_str(),
            Some("autonomous_wake" | "decision_gate")
        ) {
            json!({
                "inputId": input,
                "createdAt": body["createdAt"],
                "surface": body["surface"],
            })
        } else {
            return Err(Error::Conflict);
        };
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
        self.admit_delivery(request, message, None)
    }

    /// Unified single-transaction MainChat admission on `MatterKernelV10`
    /// (callable directly via existing `MatterActor::with_kernel`).
    /// Commits strictly when state mutated; read-only replays and rejections
    /// drop the transaction with zero WAL writes and zero `snapshot.seq` advance.
    pub fn admit_main_chat(
        &mut self,
        request: MainChatDirectOrTray<'_>,
    ) -> Result<MainChatAdmissionOutcome> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let outcome = v11::delivery::admit_main_chat_in_tx(&tx, request)?;
        if outcome.mutated() {
            tx.commit()?;
        }
        Ok(outcome)
    }

    pub fn admit_delivery(
        &mut self,
        request: ForegroundSubmission<'_>,
        message: Option<&Value>,
        claim: Option<&WorkerDeliveryRow>,
    ) -> Result<String> {
        self.admit_delivery_observed(request, message, claim, |_| {})
            .and_then(|id| id.ok_or(Error::Conflict))
    }

    /// Observe a *new* direct commit inside the actor loan, before another
    /// claim can run. Replays and queue handoffs never signal a fresh send.
    /// None is the direct-only busy refusal for a *new* key, after checking
    /// both forms of custody. No other conflict has this meaning.
    pub fn admit_delivery_observed(
        &mut self,
        request: ForegroundSubmission<'_>,
        message: Option<&Value>,
        claim: Option<&WorkerDeliveryRow>,
        on_direct: impl FnOnce(&str),
    ) -> Result<Option<String>> {
        self.admit_prepared_delivery(
            request,
            v11::DeliveryPayload::new(message, claim),
            on_direct,
        )
    }

    /// A claim with spilled uploads carries its checked representation into
    /// exactly the same admission transaction as a fully inline input.
    pub fn admit_prepared_delivery(
        &mut self,
        request: ForegroundSubmission<'_>,
        payload: v11::DeliveryPayload<'_>,
        on_direct: impl FnOnce(&str),
    ) -> Result<Option<String>> {
        let claim = payload.claim();
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        if let Some(row) = claim {
            main_chat_end::check_reservation_writer(&tx, row, request.now)?;
        }
        let mode = match claim {
            Some(_) => v11::delivery::MainChatDecisionMode::ClaimedHandoff {
                submission: request,
                payload,
            },
            None => v11::delivery::MainChatDecisionMode::DirectOnlyLegacy {
                submission: request,
                message: payload.message(),
            },
        };
        let outcome = v11::delivery::decide_and_apply(&tx, mode)?;
        if outcome.mutated() {
            tx.commit()?;
        }
        match outcome {
            MainChatAdmissionOutcome::AdmittedDirect { attempt_id, .. } => {
                on_direct(&attempt_id);
                Ok(Some(attempt_id))
            }
            MainChatAdmissionOutcome::HandedOffClaim { attempt_id, .. } => Ok(Some(attempt_id)),
            MainChatAdmissionOutcome::ReplayedOrdinary(receipt) => Ok(Some(receipt.attempt_id)),
            MainChatAdmissionOutcome::Conflict(MainChatConflictKind::BusyDirectDisallowed)
                if claim.is_none() =>
            {
                Ok(None)
            }
            MainChatAdmissionOutcome::Blocked { .. } => Err(Error::Conflict),
            MainChatAdmissionOutcome::Conflict(
                MainChatConflictKind::CrossScopeKeyCollision
                | MainChatConflictKind::UnclaimedDualRetention
                | MainChatConflictKind::PayloadMismatch
                | MainChatConflictKind::MissingEquivalenceProof
                | MainChatConflictKind::MatterBoundKey,
            ) => Err(Error::OperationConflict),
            MainChatAdmissionOutcome::Conflict(
                MainChatConflictKind::RuntimeBindingConflict
                | MainChatConflictKind::QuestionClosed
                | MainChatConflictKind::ClaimMismatch
                | MainChatConflictKind::BusyDirectDisallowed,
            )
            | MainChatAdmissionOutcome::RejectedBusyPayload => Err(Error::Conflict),
            MainChatAdmissionOutcome::ClaimedDirect { .. }
            | MainChatAdmissionOutcome::QueuedTray { .. }
            | MainChatAdmissionOutcome::IdleDirectEligible { .. }
            | MainChatAdmissionOutcome::ReplayedTray { .. } => Err(Error::Conflict),
        }
    }
}

impl MatterKernelV10 {
    /// Capture the exact queue head before requesting cancellation of the
    /// corresponding orchestration turn. The claim must compare this ID again.
    pub fn queued_target(
        &self,
        w: &str,
        b: &str,
        l: &str,
    ) -> Result<Option<(String, Option<String>)>> {
        let guard = v11::scheduler::MainChatGuard::Input.sql(v11::has_v11_schema(&self.db)?);
        Ok(self.db.query_row(&format!("SELECT x.attempt_id,o.payload_json->>'matterId' FROM turn_attempts x
           JOIN logical_conversations l USING(logical_conversation_id)
           JOIN timeline_outbox o ON o.deterministic_message_id=x.input_ref AND o.target_logical_conversation_id=l.logical_conversation_id
           WHERE l.workspace_id=? AND l.bot_id=? AND l.logical_conversation_id=? AND x.state IN ('queued','suspended') AND x.attempt_kind='foreground'
           AND x.superseded_by_attempt_id IS NULL AND {guard} ORDER BY x.created_at,o.seq,x.attempt_id LIMIT 1"),params![w,b,l],|r|Ok((r.get(0)?,r.get(1)?))).optional()?)
    }

    pub fn queued_foreground(
        &self,
        w: &str,
        b: &str,
        l: &str,
    ) -> Result<Option<(String, InputAdmission)>> {
        let guard = v11::scheduler::MainChatGuard::Input.sql(v11::has_v11_schema(&self.db)?);
        let row=self.db.query_row(&format!("SELECT x.attempt_id,i.binding_json FROM turn_attempts x JOIN logical_conversations l USING(logical_conversation_id)
         JOIN input_admissions i USING(logical_conversation_id,input_id)
         JOIN timeline_outbox o ON o.deterministic_message_id=x.input_ref AND o.target_logical_conversation_id=l.logical_conversation_id
         WHERE l.workspace_id=? AND l.bot_id=? AND l.logical_conversation_id=? AND x.state IN ('queued','suspended')
         AND x.superseded_by_attempt_id IS NULL AND {guard} ORDER BY x.created_at,o.seq,x.attempt_id LIMIT 1"),params![w,b,l],|r|Ok((r.get(0)?,r.get::<_,String>(1)?))).optional()?;
        row.map(|(id, raw)| Ok((id, serde_json::from_str(&raw)?)))
            .transpose()
    }
    pub fn foreground_retry_target(
        &self,
        w: &str,
        b: &str,
        l: &str,
        key: &str,
    ) -> Result<Option<(String, i64)>> {
        let mut q=self.db.prepare("SELECT a.attempt_id,a.version FROM turn_attempts a JOIN logical_conversations c USING(logical_conversation_id)
         WHERE c.workspace_id=?1 AND c.bot_id=?2 AND c.logical_conversation_id=?3 AND a.attempt_kind='foreground' AND (a.state='failed' OR (a.state='cancelled' AND EXISTS(SELECT 1 FROM foreground_user_stops s WHERE s.attempt_id=a.attempt_id AND s.turn_id=a.model_turn_id))) AND a.retryable=1
         AND a.superseded_by_attempt_id IS NULL AND ?4 IN (a.model_turn_id,a.input_ref,a.attempt_id,a.input_id,'input-'||a.input_id,(SELECT original_turn_id FROM foreground_user_stops s WHERE s.attempt_id=a.attempt_id))
         AND NOT EXISTS(SELECT 1 FROM turn_attempts n WHERE n.parent_attempt_id=a.attempt_id) LIMIT 2")?;
        let mut rows = q.query(params![w, b, l, key])?;
        let found = rows
            .next()?
            .map(|r| Ok::<_, rusqlite::Error>((r.get(0)?, r.get(1)?)))
            .transpose()?;
        if rows.next()?.is_some() {
            return Err(Error::Conflict);
        }
        Ok(found)
    }
    pub fn foreground_answer_message(
        &self,
        w: &str,
        b: &str,
        l: &str,
        input: &str,
    ) -> Result<Option<Value>> {
        super::super::erasure::check_pending(&self.db).map_err(|_| Error::Fenced)?;
        let row=self.db.query_row("SELECT t.payload_json,t.payload_digest,t.deterministic_message_id FROM turn_attempts a
        JOIN logical_conversations c USING(logical_conversation_id)
        JOIN timeline_outbox t ON t.target_logical_conversation_id=c.logical_conversation_id AND t.deterministic_message_id=a.timeline_message_id AND (t.entity_id=a.attempt_id OR EXISTS(SELECT 1 FROM child_replies cr WHERE cr.parent=a.attempt_id AND cr.background=t.entity_id AND cr.message_id=a.timeline_message_id))
        JOIN message_index i ON i.message_id=t.deterministic_message_id AND i.payload_digest=t.payload_digest
        WHERE c.workspace_id=? AND c.bot_id=? AND c.logical_conversation_id=? AND a.input_id=? AND a.state='answered'
        AND t.entity_kind='attempt' AND t.purpose='answer' AND t.state IN ('acked','committed')",
        params![w,b,l,input],|r|Ok((r.get::<_,String>(0)?,r.get::<_,String>(1)?,r.get::<_,String>(2)?))).optional()?;
        let Some((raw, digest, id)) = row else {
            return Ok(None);
        };
        if hash(raw.as_bytes()) != digest {
            return Err(Error::DigestConflict);
        }
        Ok(Some(
            json!({"entityKind":"attempt","purpose":"answer","conversation":l,"id":id,"payload":serde_json::from_str::<Value>(&raw)?}),
        ))
    }
}

/// Compatibility diagnostics are a single read snapshot, never an execution cursor.
#[derive(Default)]
pub struct QueueDepth {
    pub queued: usize,
    pub executing: usize,
    pub latest: Option<String>,
    pub terminal: Option<String>,
}
impl MatterKernelV10 {
    pub fn foreground_depth(&self, w: &str, b: &str, l: &str) -> Result<QueueDepth> {
        self.db.query_row("SELECT
            count(*) FILTER(WHERE state='queued'),
            count(*) FILTER(WHERE state IN ('preparing','running','parked','suspended')),
            (SELECT input_id FROM turn_attempts WHERE attempt_kind='foreground' AND logical_conversation_id=?3 ORDER BY created_at DESC,attempt_id DESC LIMIT 1),
            (SELECT input_id FROM turn_attempts WHERE attempt_kind='foreground' AND logical_conversation_id=?3 AND state IN ('answered','failed','cancelled') ORDER BY updated_at DESC,attempt_id DESC LIMIT 1)
            FROM turn_attempts JOIN logical_conversations c USING(logical_conversation_id)
            WHERE c.workspace_id=?1 AND c.bot_id=?2 AND c.logical_conversation_id=?3 AND attempt_kind='foreground' AND state IN ('queued','preparing','running','parked','suspended')
            HAVING EXISTS(SELECT 1 FROM logical_conversations WHERE workspace_id=?1 AND bot_id=?2 AND logical_conversation_id=?3)",
            params![w,b,l],|r|Ok(QueueDepth{queued:r.get(0)?,executing:r.get(1)?,latest:r.get(2)?,terminal:r.get(3)?})).map_err(Into::into)
    }
}

impl MatterKernelV10 {
    pub fn pending_foreground_count(
        &self,
        w: &str,
        bot: &str,
        l: &str,
        matter: Option<&str>,
    ) -> Result<usize> {
        Ok(self.db.query_row("SELECT count(*) FROM turn_attempts a JOIN logical_conversations c USING(logical_conversation_id)
            JOIN timeline_outbox t ON t.target_logical_conversation_id=c.logical_conversation_id AND t.deterministic_message_id=a.input_ref
            WHERE c.workspace_id=? AND c.bot_id=? AND c.logical_conversation_id=? AND a.attempt_kind='foreground'
            AND a.state IN ('queued','preparing','running','parked','suspended') AND t.entity_kind='input' AND (t.payload_json->>'matterId') IS ?",
            params![w,bot,l,matter],|r|r.get(0))?)
    }
}

impl MatterKernelV10 {
    /// A transient configuration lock precedes dispatch. Keep the immutable
    /// admission in its original queue position and anchor a single notice.
    pub fn configuration_hold(
        &mut self,
        f: Fence,
        bot: &str,
        l: &str,
        attempt: &str,
    ) -> Result<()> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        f.check(&tx)?;
        let anchor:String=tx.query_row("SELECT a.input_ref FROM turn_attempts a JOIN logical_conversations c USING(logical_conversation_id)
            JOIN input_admissions i USING(logical_conversation_id,input_id)
            WHERE c.workspace_id=? AND c.bot_id=? AND c.logical_conversation_id=? AND a.attempt_id=? AND a.state IN ('queued','suspended') AND a.attempt_kind='foreground' AND i.binding_json->>'$.binding.kind'='peer'",
            params![f.workspace,bot,l,attempt],|r|r.get(0))?;
        let id = deterministic_message_id(
            f.workspace,
            bot,
            l,
            "attempt",
            attempt,
            "configuration_hold",
        );
        if !tx
            .prepare("SELECT 1 FROM timeline_outbox WHERE deterministic_message_id=?")?
            .exists([&id])?
        {
            let at = crate::lease::stamp(f.now).map_err(|_| Error::Invalid)?;
            v10_timeline::enqueue(
                &tx,
                f,
                l,
                "attempt",
                attempt,
                "configuration_hold",
                &json!({"createdAt":at,"replyTo":[anchor]}),
            )?;
        }
        tx.commit()?;
        Ok(())
    }
}

impl MatterKernelV10 {
    /// A rejected preparation may only return its own still-unadmitted claim.
    /// Preserve seq, priority, body and attachments, including after a lost CAS.
    pub fn reject_delivery_claim(
        &mut self,
        row: &WorkerDeliveryRow,
        reason: &str,
        now: i64,
    ) -> Result<()> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        main_chat_end::check_reservation_writer(&tx, row, now)?;
        Self::return_unadmitted(&tx, row, ClaimReturn::Refused(reason), now)?;
        tx.commit()?;
        Ok(())
    }

    pub(super) fn return_unadmitted(
        tx: &Connection,
        row: &WorkerDeliveryRow,
        cause: ClaimReturn<'_>,
        now: i64,
    ) -> Result<()> {
        if !v11::delivery::check_schema_and_v11_completeness(tx)? {
            return Err(Error::Version(10));
        }
        let kind = DeliveryTargetKind::MainChat;
        let slot = v11::read_scheduler_slot(tx, &row.scope, kind, &row.target_id)?;
        let head =
            v11::get_delivery_head(tx, &row.scope, kind, &row.target_id)?.ok_or(Error::Conflict)?;
        if slot.slot_phase != ExecutionSlotPhase::Preparing
            || slot.active_turn_id.is_some()
            || head.active_turn_id.is_some()
            || head.state != v11::DeliveryHeadState::Running
            || row.target_kind != kind
            || row.target_epoch != head.current_epoch
            || row.delivery_mode == Some(v11::DeliveryMode::SteeredLive)
            || v11::get_delivery_by_id(tx, &row.delivery_id)?.as_ref() != Some(row)
            || row.claim_owner.as_deref()
                != slot
                    .owner_epoch
                    .as_ref()
                    .map(|e| format!("main_chat:{e}"))
                    .as_deref()
        {
            return Err(Error::Fenced);
        }
        one(tx.execute("UPDATE worker_deliveries SET delivery_status='queued',claim_owner=NULL,claim_lease_until=NULL,version=version+1,updated_at=?1 WHERE delivery_id=?2 AND scope=?3 AND target_kind='main_chat' AND target_id=?4 AND claim_owner=?5 AND delivery_status='claimed' AND version=?6 AND claim_lease_until>?1 AND ack_unknown_risk=0 AND NOT EXISTS(SELECT 1 FROM turn_attempts WHERE logical_conversation_id=?4 AND input_id=?2)",params![now,row.delivery_id,row.scope,row.target_id,row.claim_owner,row.version])?)?;
        let (phase, policy, reason, owner) = match cause {
            ClaimReturn::Refused(reason) => (
                ExecutionSlotPhase::Idle,
                QueueDrainPolicy::PausedAfterFailure,
                Some(reason),
                slot.owner_epoch.as_deref(),
            ),
            ClaimReturn::Restart(epoch) => (
                ExecutionSlotPhase::Preparing,
                QueueDrainPolicy::Auto,
                None,
                Some(epoch),
            ),
        };
        v11::set_slot_phase(
            tx,
            &row.scope,
            kind,
            &row.target_id,
            phase,
            None,
            Some(false),
            Some(policy),
            Some(reason),
            owner,
            head.engine_kind,
            head.supports_mid_turn_steer,
            now,
        )?;
        super::queue_control::record_return(tx, row, slot.state_revision, now)?;
        Ok(())
    }
}

pub(super) enum ClaimReturn<'a> {
    Refused(&'a str),
    Restart(&'a str),
}

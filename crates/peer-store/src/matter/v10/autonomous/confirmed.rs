//! Link a verified indexed reply to its unique original result. Expiry is
//! not a negative receipt. Cancelled notices stay cancelled.
use super::*;

const CONFIRMED: &str = "
SELECT r.matter_id,m.revision,r.result_id,r.version,a.attempt_id,
       t.deterministic_message_id,t.payload_json,t.payload_digest,
       i.payload_json,i.payload_digest,b.state,b.version,a.model_turn_id,a.input_id,a.fingerprint,
       a.state,a.version,a.idempotency_key,i.deterministic_message_id
FROM matter_results r
JOIN matters m ON m.scope=r.workspace_id AND m.matter_id=r.matter_id AND m.brief_revision=r.brief_revision
JOIN matter_runs run ON run.run_id=r.run_id AND run.matter_id=m.matter_id AND run.scope=m.scope
       AND run.epoch=r.epoch AND run.state='settled'
JOIN worker_mailbox b ON b.run_id=r.run_id AND b.epoch=r.epoch AND b.matter_id=m.matter_id
       AND b.kind='settled' AND b.state IN ('cancelled','unknown') AND b.ack_at IS NULL
JOIN logical_conversations c ON c.workspace_id=m.scope AND c.bot_id=m.owner_bot_id
       AND c.logical_conversation_id=m.logical_conversation_id
JOIN turn_attempts a ON a.logical_conversation_id=c.logical_conversation_id
       AND a.state IN ('answered','effect_unknown') AND a.attempt_kind='foreground' AND a.superseded_by_attempt_id IS NULL
LEFT JOIN effect_proofs e ON e.attempt_id=a.attempt_id AND e.operation_ref=a.idempotency_key
       AND e.confirmed=1 AND e.evidence_ref=a.timeline_message_id
JOIN timeline_outbox i ON i.deterministic_message_id=a.input_ref AND i.target_logical_conversation_id=c.logical_conversation_id
       AND i.entity_kind='input' AND i.purpose='input' AND i.state='acked'
       AND i.payload_json->>'surface'='autonomous_wake' AND i.payload_json->>'sourceMatterId'=m.matter_id
       AND i.payload_json->>'sourceRunId'=r.run_id AND i.payload_json->>'sourceMailboxRunId'=b.run_id
       AND i.payload_json->>'sourceMailboxEpoch'=b.epoch AND i.payload_json->>'sourceMailboxSeq'=b.seq
       AND i.payload_json->>'sourceLeaseGeneration'=b.lease_generation
       AND i.payload_json->>'sourceResultId'=r.result_id
       AND i.payload_json->>'sourceEvidenceDigest'=r.evidence_digest
JOIN timeline_outbox t ON t.deterministic_message_id=a.timeline_message_id
       AND t.target_logical_conversation_id=c.logical_conversation_id AND t.entity_kind='attempt'
       AND t.entity_id=a.attempt_id AND t.purpose='answer' AND t.state='acked'
       AND t.payload_json->>'attemptId'=a.attempt_id AND t.payload_json->>'$.message.turnId'=a.model_turn_id
       AND t.payload_json->>'$.message.id'=t.deterministic_message_id AND t.payload_json->>'$.message.kind'='agent_reply'
JOIN message_index x ON x.message_id=t.deterministic_message_id AND x.payload_digest=t.payload_digest
JOIN conversation_segments s ON s.segment_id=x.segment_id AND s.logical_conversation_id=c.logical_conversation_id
JOIN control_operations o ON o.scope=m.scope AND o.principal=c.bot_id AND o.subject_id=a.attempt_id
       AND o.operation_id=a.idempotency_key AND o.method='turn_answer' AND o.state='committed'
       AND o.receipt_json->>'messageId'=x.message_id AND o.receipt_json->>'digest'=x.payload_digest
WHERE m.scope=?1 AND m.owner_bot_id=?2 AND m.logical_conversation_id=?3 AND (?4 IS NULL OR a.attempt_id=?4)
       AND m.active_run_id=r.run_id AND r.timeline_delivery_status='none'
       AND ((a.state='answered' AND e.confirmed=1) OR
          (a.state='effect_unknown' AND b.state='unknown' AND ?4 IS NULL
           AND NOT EXISTS(SELECT 1 FROM effect_proofs old WHERE old.attempt_id=a.attempt_id)))
       AND ((m.status='delivered' AND b.state='cancelled' AND r.finalization_status='running'
             AND i.payload_json->>'sourceResultVersion'=r.version)
        OR (m.status IN ('in_progress','delivered') AND b.state='unknown' AND r.finalization_status='unknown'
             AND b.lease_until<=?5 AND b.lease_owner IS NOT NULL
             AND b.payload_json->>'result'=r.result_id
             AND i.payload_json->>'sourceResultVersion'=r.version-1
             AND a.parent_attempt_id IS NULL AND a.lease_owner IS NULL
             AND coalesce(m.cancel_json->>'settling',0)=0
             AND EXISTS(SELECT 1 FROM input_admissions ia
               JOIN foreground_execution_state s USING(logical_conversation_id,generation)
               WHERE ia.logical_conversation_id=c.logical_conversation_id AND ia.input_id=a.input_id
               AND ia.input_ref=a.input_ref AND ia.original_attempt_id=a.attempt_id AND ia.binding_json->>'bot'=c.bot_id
               AND ia.generation=coalesce((SELECT max(generation) FROM foreground_boundaries
                     WHERE logical_conversation_id=c.logical_conversation_id),0)
               AND s.attempt_id=a.attempt_id AND s.turn_id=a.model_turn_id AND s.phase='closed')
             AND NOT EXISTS(SELECT 1 FROM foreground_user_stops WHERE attempt_id=a.attempt_id)
             AND NOT EXISTS(SELECT 1 FROM foreground_approvals WHERE attempt_id=a.attempt_id AND phase!='closed')
             AND NOT EXISTS(SELECT 1 FROM external_protocol_approvals WHERE attempt_id=a.attempt_id AND phase!='closed')
             AND NOT EXISTS(SELECT 1 FROM secondary_read_approvals WHERE attempt_id=a.attempt_id AND phase!='closed')
             AND NOT EXISTS(SELECT 1 FROM control_operations WHERE scope=m.scope AND subject_id=a.attempt_id AND state IN ('pending','unknown'))))
       AND r.finalization_reply_message_id IS NULL AND r.timeline_message_id IS NULL
       AND r.finalization_error_json IS NULL AND r.finalization_summary IS NULL
       AND r.execution_outcome='completed' AND r.verification_status='passed'
GROUP BY r.result_id HAVING count(*)=1";

pub(in crate::matter::v10) fn link(
    db: &Connection,
    f: Fence<'_>,
    bot: &str,
    logical: &str,
    attempt: Option<&str>,
) -> Result<Vec<(String, i64)>> {
    let mut select = db.prepare(CONFIRMED)?;
    let mut rows = select.query(params![f.workspace, bot, logical, attempt, f.now])?;
    let mut ready = Vec::new();
    while let Some(row) = rows.next()? {
        let id = row.get::<_, String>(4)?;
        if row.get::<_, String>(15)? != "answered" {
            continue;
        }
        let message = row.get::<_, String>(5)?;
        let raw = row.get::<_, String>(6)?;
        if deterministic_message_id(f.workspace, bot, logical, "attempt", &id, "answer") != message
            || hash(raw.as_bytes()) != row.get::<_, String>(7)?
            || hash(row.get::<_, String>(8)?.as_bytes()) != row.get::<_, String>(9)?
        {
            continue;
        }
        let body: Value = serde_json::from_str(&raw)?;
        let Some(text) = body["text"].as_str().filter(|s| !s.trim().is_empty()) else {
            continue;
        };
        if body["message"]["content"] != text || body["message"]["role"] != "assistant" {
            continue;
        }
        let expired = row.get::<_, String>(10)? == "unknown";
        let turn = row.get::<_, String>(12)?;
        let wake: Value = serde_json::from_str(&row.get::<_, String>(8)?)?;
        if expired {
            let input = row.get::<_, String>(13)?;
            let entity = hash(json!([logical, input]).to_string().as_bytes());
            if wake["input"] != input
                || deterministic_message_id(f.workspace, bot, logical, "input", &entity, "input")
                    != row.get::<_, String>(18)?
                || wake["text"].as_str().map(|t| hash(t.as_bytes())) != Some(row.get(14)?)
                || !foreground_state::confirmed_stopped(db, logical, &turn)?
            {
                continue;
            }
        }
        ready.push((
            (row.get::<_, String>(0)?, row.get::<_, i64>(1)?),
            row.get::<_, String>(2)?,
            row.get::<_, i64>(3)?,
            message,
            clip_utf8_bytes(text.trim(), MAX_LINKED_SUMMARY_BYTES).to_owned(),
            expired.then_some((wake, row.get::<_, i64>(11)?, turn)),
        ));
    }
    drop(rows);
    let mut changed = Vec::new();
    for (matter, result, version, message, summary, mail) in ready {
        let old = if mail.is_some() { "unknown" } else { "running" };
        if let Some((wake, rev, turn)) = mail {
            one(db.execute("UPDATE worker_mailbox SET state='acked',ack_at=?1,lease_owner=NULL,lease_until=NULL,version=version+1
                WHERE run_id=?2 AND epoch=?3 AND seq=?4 AND lease_generation=?5 AND version=?6
                AND kind='settled' AND state='unknown' AND ack_at IS NULL AND lease_until<=?1 AND payload_json->>'result'=?7",
                params![f.now,wake["sourceMailboxRunId"].as_str(),wake["sourceMailboxEpoch"].as_i64(),wake["sourceMailboxSeq"].as_i64(),
                    wake["sourceLeaseGeneration"].as_i64(),rev,result])?)?;
            crate::matter::v11::scheduler::release_answered_turn(
                db,
                f.workspace,
                logical,
                &turn,
                f.now,
            )?;
        }
        one(db.execute(
            "UPDATE matter_results SET finalization_status='completed',
             finalization_reply_message_id=?1,finalization_summary=?2,
             timeline_delivery_status='acked',timeline_message_id=?1,version=version+1
             WHERE workspace_id=?3 AND result_id=?4 AND version=?5
               AND finalization_status=?6 AND timeline_delivery_status='none'",
            params![message, summary, f.workspace, result, version, old],
        )?)?;
        changed.push(matter);
    }
    Ok(changed)
}

impl MatterKernelV10 {
    // When the outbox wins the race with foreground closure the normal
    // finish hook does the work. In the reverse order the indexed answer is
    // the last missing fact. Never scan history for ordinary messages.
    pub fn restore_after_wake_answer(
        &mut self,
        f: Fence<'_>,
        bot: &str,
        logical: &str,
        message: &str,
    ) -> Result<bool> {
        if !self.db.prepare(
            "SELECT 1 FROM timeline_outbox t JOIN turn_attempts a ON a.attempt_id=t.entity_id
                AND t.target_logical_conversation_id=a.logical_conversation_id
             WHERE t.target_logical_conversation_id=? AND t.deterministic_message_id=?
                AND t.purpose='answer' AND t.entity_kind='attempt' AND t.state='acked'
                AND a.timeline_message_id=t.deterministic_message_id AND a.input_id LIKE 'auto-wake:%'
                AND a.state IN ('answered','effect_unknown')"
            )?.exists(params![logical,message])? {return Ok(false);}
        Ok(!self.restore_confirmed_reports(f, bot, logical)?.is_empty())
    }

    pub fn restore_confirmed_reports(
        &mut self,
        f: Fence<'_>,
        bot: &str,
        logical: &str,
    ) -> Result<Vec<(String, i64)>> {
        // Avoid a history scan on normal starts. Recheck every predicate
        // inside the writer transaction after verifying the physical index.
        if !self.db.prepare(CONFIRMED)?.exists(params![
            f.workspace,
            bot,
            logical,
            None::<&str>,
            f.now
        ])? {
            return Ok(vec![]);
        }
        self.verify_all_segments(f, logical)?;
        // Only the original sealed autonomous answer qualifies. Use the same
        // transition as an explicit reconciliation, and roll it back if any
        // report, proof or closed-execution predicate changes under the writer.
        let mut changes = Vec::new();
        let pending = {
            let mut stmt = self.db.prepare(CONFIRMED)?;
            let mut rows = stmt.query(params![f.workspace, bot, logical, None::<&str>, f.now])?;
            let mut pending = Vec::new();
            while let Some(r) = rows.next()? {
                if r.get::<_, String>(15)? == "effect_unknown"
                    && self.foreground_stopped(logical, &r.get::<_, String>(12)?)?
                {
                    pending.push((
                        (r.get::<_, String>(0)?, r.get::<_, i64>(1)?),
                        r.get::<_, String>(4)?,
                        r.get::<_, i64>(16)?,
                        r.get::<_, String>(17)?,
                        r.get::<_, String>(5)?,
                    ));
                }
            }
            pending
        };
        for (matter, id, version, operation, message) in pending {
            let op = Operation {
                fence: f,
                key: &format!("confirm-wake:{id}:{version}"),
            };
            let proof = Reconciliation {
                operation_ref: &operation,
                evidence_ref: &message,
                effect_confirmed: true,
            };
            match self.move_attempt(
                op,
                &id,
                version,
                Transition::Answered,
                Some(proof),
                true,
                None,
            ) {
                Ok(_) => changes.push(matter),
                Err(Error::Conflict) => continue,
                Err(err) => return Err(err),
            }
        }
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        f.check(&tx)?;
        crate::matter::erasure::check_pending(&tx).map_err(|_| Error::Fenced)?;
        if tx.prepare("SELECT 1 FROM data_migration_markers WHERE workspace_id=?1 AND state IN ('copying','quarantined')
            UNION ALL SELECT 1 FROM legacy_map WHERE workspace_id=?1 AND disposition='unknown'")?.exists([f.workspace])? {
            return Err(Error::Fenced);
        }
        let linked = link(&tx, f, bot, logical, None)?;
        if !linked.is_empty() {
            f.advance(&tx)?;
            changes.extend(linked);
        }
        tx.commit()?;
        Ok(changes)
    }
}

impl MatterActor {
    pub fn restore_confirmed_reports(
        &self,
        f: Fence<'_>,
        bot: &str,
        logical: &str,
    ) -> Result<Vec<(String, i64)>> {
        self.with_kernel(true, |kernel| {
            kernel.restore_confirmed_reports(f, bot, logical)
        })
    }
}

//! Relink old delivered reports only after the owner's existing reconciliation
//! proved the exact indexed answer. Never revive or acknowledge cancelled mail.
use super::*;

const CONFIRMED: &str = "
SELECT r.matter_id,m.revision,r.result_id,r.version,a.attempt_id,
       t.deterministic_message_id,t.payload_json,t.payload_digest,
       i.payload_json,i.payload_digest
FROM matter_results r
JOIN matters m ON m.scope=r.workspace_id AND m.matter_id=r.matter_id AND m.brief_revision=r.brief_revision
JOIN matter_runs run ON run.run_id=r.run_id AND run.matter_id=m.matter_id AND run.scope=m.scope
       AND run.epoch=r.epoch AND run.state='settled'
JOIN worker_mailbox b ON b.run_id=r.run_id AND b.epoch=r.epoch AND b.matter_id=m.matter_id
       AND b.kind='settled' AND b.state='cancelled' AND b.ack_at IS NULL
JOIN logical_conversations c ON c.workspace_id=m.scope AND c.bot_id=m.owner_bot_id
       AND c.logical_conversation_id=m.logical_conversation_id
JOIN turn_attempts a ON a.logical_conversation_id=c.logical_conversation_id
       AND a.state='answered' AND a.attempt_kind='foreground' AND a.superseded_by_attempt_id IS NULL
JOIN effect_proofs e ON e.attempt_id=a.attempt_id AND e.operation_ref=a.idempotency_key
       AND e.confirmed=1 AND e.evidence_ref=a.timeline_message_id
JOIN timeline_outbox i ON i.deterministic_message_id=a.input_ref AND i.target_logical_conversation_id=c.logical_conversation_id
       AND i.entity_kind='input' AND i.purpose='input' AND i.state='acked'
       AND i.payload_json->>'surface'='autonomous_wake' AND i.payload_json->>'sourceMatterId'=m.matter_id
       AND i.payload_json->>'sourceRunId'=r.run_id AND i.payload_json->>'sourceMailboxRunId'=b.run_id
       AND i.payload_json->>'sourceMailboxEpoch'=b.epoch AND i.payload_json->>'sourceMailboxSeq'=b.seq
       AND i.payload_json->>'sourceLeaseGeneration'=b.lease_generation
       AND i.payload_json->>'sourceResultId'=r.result_id AND i.payload_json->>'sourceResultVersion'=r.version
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
       AND m.status='delivered' AND m.active_run_id=r.run_id
       AND r.finalization_status='running' AND r.timeline_delivery_status='none'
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
    let mut rows = select.query(params![f.workspace, bot, logical, attempt])?;
    let mut ready = Vec::new();
    while let Some(row) = rows.next()? {
        let id = row.get::<_, String>(4)?;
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
        ready.push((
            (row.get::<_, String>(0)?, row.get::<_, i64>(1)?),
            row.get::<_, String>(2)?,
            row.get::<_, i64>(3)?,
            message,
            clip_utf8_bytes(text.trim(), MAX_LINKED_SUMMARY_BYTES).to_owned(),
        ));
    }
    drop(rows);
    let mut changed = Vec::new();
    for (matter, result, version, message, summary) in ready {
        one(db.execute(
            "UPDATE matter_results SET finalization_status='completed',
             finalization_reply_message_id=?1,finalization_summary=?2,
             timeline_delivery_status='acked',timeline_message_id=?1,version=version+1
             WHERE workspace_id=?3 AND result_id=?4 AND version=?5
               AND finalization_status='running' AND timeline_delivery_status='none'",
            params![message, summary, f.workspace, result, version],
        )?)?;
        changed.push(matter);
    }
    Ok(changed)
}

impl MatterKernelV10 {
    pub(in crate::matter::v10) fn restore_confirmed_reports(
        &mut self,
        f: Fence<'_>,
        bot: &str,
        logical: &str,
    ) -> Result<Vec<(String, i64)>> {
        // Avoid a history scan on normal starts. Recheck every predicate
        // inside the writer transaction after verifying the physical index.
        if !self
            .db
            .prepare(CONFIRMED)?
            .exists(params![f.workspace, bot, logical, None::<&str>])?
        {
            return Ok(vec![]);
        }
        self.verify_all_segments(f, logical)?;
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        f.check(&tx)?;
        crate::matter::erasure::check_pending(&tx).map_err(|_| Error::Fenced)?;
        if tx.prepare("SELECT 1 FROM data_migration_markers WHERE workspace_id=?1 AND state IN ('copying','quarantined')
            UNION ALL SELECT 1 FROM legacy_map WHERE workspace_id=?1 AND disposition='unknown'")?.exists([f.workspace])? {
            return Err(Error::Fenced);
        }
        let changes = link(&tx, f, bot, logical, None)?;
        if !changes.is_empty() {
            f.advance(&tx)?;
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

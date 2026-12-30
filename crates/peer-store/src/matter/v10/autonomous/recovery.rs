//! Keep the settlement delivery state and its result together. An unknown
//! notification is neither a reply nor permission to replay a model turn.
use super::*;

/// Used by the writer for new interruptions and by the read model for older
/// pairs. The one_settlement index bounds the lookup independent of paging.
pub(in crate::matter::v10) const UNCONFIRMED_RESULT: &str = "
    r.finalization_status='running' AND r.timeline_delivery_status='none'
    AND r.finalization_reply_message_id IS NULL AND r.timeline_message_id IS NULL
    AND r.finalization_summary IS NULL AND r.finalization_error_json IS NULL
    AND EXISTS (SELECT 1 FROM worker_mailbox b
      WHERE b.run_id=r.run_id AND b.epoch=r.epoch AND b.matter_id=r.matter_id
        AND b.kind='settled' AND b.state='unknown' AND b.ack_at IS NULL
        AND b.payload_json->>'result'=r.result_id)";

fn freeze_result(db: &Connection, workspace: &str, run: &str) -> Result<usize> {
    Ok(db.execute(
        &format!(
            "UPDATE matter_results AS r
          SET finalization_status='unknown',version=version+1
          WHERE r.workspace_id=?1 AND r.run_id=?2 AND {UNCONFIRMED_RESULT}"
        ),
        params![workspace, run],
    )?)
}

/// Run only inside the existing bounded scheduler transaction, after
/// recover_unstarted_finalizers has released provably local handoffs.
pub(in crate::matter::v10) fn expire_mail(
    db: &Connection,
    f: Fence<'_>,
    limit: usize,
) -> Result<usize> {
    let mut stmt = db.prepare(
        "UPDATE worker_mailbox SET state='unknown',version=version+1
        WHERE rowid IN (SELECT b.rowid FROM worker_mailbox b
          JOIN matter_runs r USING(matter_id,run_id,epoch)
          WHERE b.state='leased' AND b.lease_until<=? AND r.scope=?
          ORDER BY b.lease_until,b.run_id,b.epoch,b.seq LIMIT ?)
        RETURNING run_id,kind",
    )?;
    let expired = stmt
        .query_map(params![f.now, f.workspace, limit], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for (run, kind) in &expired {
        if kind == "settled" {
            freeze_result(db, f.workspace, run)?;
        }
    }
    Ok(expired.len())
}

impl MatterKernelV10 {
    /// Only a positively pre-dispatch local failure can release a wake.
    /// Outcome uncertainty and user stops never consume the retry budget.
    pub fn reconcile_failed_autonomous_wake(
        &mut self,
        f: Fence,
        logical: &str,
        attempt_id: &str,
        error_code: &str,
    ) -> Result<AutonomousWakeRecoveryOutcome> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        f.check(&tx)?;
        let changes = tx.total_changes();
        let outcome = Self::reconcile_failed_wake_in_tx(&tx, f, logical, attempt_id, error_code)?;
        if tx.total_changes() != changes {
            f.advance(&tx)?;
        }
        tx.commit()?;
        Ok(outcome)
    }

    // The caller holds the writer and advances the projection once, in
    // the same transaction as the attempt, the scheduler and these writes.
    pub(in crate::matter::v10) fn reconcile_failed_wake_in_tx(
        tx: &Connection,
        f: Fence,
        logical: &str,
        attempt_id: &str,
        error_code: &str,
    ) -> Result<AutonomousWakeRecoveryOutcome> {
        let Some((raw_input, input_digest)) = tx
            .query_row(
                "SELECT t.payload_json,t.payload_digest FROM turn_attempts a
                 JOIN timeline_outbox t
                   ON t.deterministic_message_id=a.input_ref
                  AND t.target_logical_conversation_id=a.logical_conversation_id
                 WHERE a.logical_conversation_id=?1 AND a.attempt_id=?2
                   AND t.entity_kind='input' AND t.purpose='input'
                   AND t.payload_json->>'surface'='autonomous_wake'",
                params![logical, attempt_id],
                |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)),
            )
            .optional()?
        else {
            return Ok(AutonomousWakeRecoveryOutcome::AlreadySettled);
        };
        if hash(raw_input.as_bytes()) != input_digest {
            return Err(Error::DigestConflict);
        }
        let payload: Value = serde_json::from_str(&raw_input)?;
        let (Some(run_id), Some(epoch), Some(seq)) = (
            payload["sourceMailboxRunId"].as_str(),
            payload["sourceMailboxEpoch"].as_i64(),
            payload["sourceMailboxSeq"].as_i64(),
        ) else {
            return Ok(AutonomousWakeRecoveryOutcome::AlreadySettled);
        };
        let mail_row: Option<(String, i64)> = tx
            .query_row(
                "SELECT state, attempts FROM worker_mailbox
                 WHERE run_id=?1 AND epoch=?2 AND seq=?3 AND kind='settled'",
                params![run_id, epoch, seq],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        let Some((mail_state, attempts)) = mail_row else {
            return Ok(AutonomousWakeRecoveryOutcome::AlreadySettled);
        };
        if mail_state == "acked" {
            return Ok(AutonomousWakeRecoveryOutcome::AlreadySettled);
        }
        if mail_state == "unknown" {
            return Ok(AutonomousWakeRecoveryOutcome::Unconfirmed);
        }
        validate_wake_lease(tx, f, logical, attempt_id, &payload)?;
        // Dispatch is a persisted fact. A transport error string alone cannot
        // decide whether the model should run again.
        let (state,dispatched):(String,bool)=tx.query_row(
            "SELECT a.state, a.model_turn_id IS NOT NULL
                OR EXISTS(SELECT 1 FROM foreground_execution_records e WHERE e.attempt_id=a.attempt_id)
                OR EXISTS(SELECT 1 FROM effect_proofs p WHERE p.attempt_id=a.attempt_id)
             FROM turn_attempts a WHERE a.attempt_id=?1 AND a.logical_conversation_id=?2
                AND a.attempt_kind='foreground' AND a.superseded_by_attempt_id IS NULL
                AND a.timeline_message_id IS NULL",
            params![attempt_id,logical],|row|Ok((row.get(0)?,row.get(1)?))
        ).optional()?.ok_or(Error::Fenced)?;
        // A user stop keeps the notice and the actual result, without
        // manufacturing an ack, retry or failure card. Only the terminal
        // writer can settle this case, after checking the bound lease.
        if state == "effect_unknown"
            || state == "cancelled"
            || (state == "failed"
                && (dispatched || matches!(error_code, "stopped_by_user" | "CANCELLED")))
        {
            if payload["sourceRunId"].as_str() != Some(run_id) {
                return Err(Error::Fenced);
            }
            one(tx.execute(
                "UPDATE worker_mailbox SET state='unknown',version=version+1,
                    lease_owner=NULL,lease_until=NULL
                 WHERE run_id=?1 AND epoch=?2 AND seq=?3 AND kind='settled'
                   AND state='leased' AND ack_at IS NULL AND lease_generation=?4
                   AND EXISTS(SELECT 1 FROM matter_results r WHERE r.run_id=?1
                     AND r.evidence_digest=?5 AND r.result_id=?6)",
                params![
                    run_id,
                    epoch,
                    seq,
                    payload["sourceLeaseGeneration"].as_i64(),
                    payload["sourceEvidenceDigest"].as_str(),
                    payload["sourceResultId"].as_str()
                ],
            )?)?;
            one(freeze_result(tx, f.workspace, run_id)?)?;
            return Ok(AutonomousWakeRecoveryOutcome::Unconfirmed);
        }
        if matches!(error_code, "stopped_by_user" | "CANCELLED")
            || dispatched
            || !matches!(state.as_str(), "queued" | "failed")
        {
            return Err(Error::Unknown);
        }
        // A queued internal attempt has no driver to produce a terminal diagnostic.
        // Bind a non-retryable diagnostic to this exact attempt in the same transaction.
        let diagnostic = external_exit::fallback_diagnostic(attempt_id, false)?;
        tx.execute(
            "UPDATE turn_attempts SET state='failed',retryable=0,version=version+1,updated_at=?,
            failure_stage=?,failure_cause_code=?,user_safe_message=?,diagnostic_json=?
            WHERE attempt_id=? AND state='queued'",
            params![
                f.now,
                diagnostic["failureStage"].as_str(),
                diagnostic["causeCode"].as_str(),
                diagnostic["userSafeMessage"].as_str(),
                diagnostic.to_string(),
                attempt_id
            ],
        )?;
        let res_id = payload["sourceResultId"].as_str();
        let matter_id = payload["sourceMatterId"].as_str().unwrap_or("");
        if attempts < 3
            && matches!(
                error_code,
                "store_lock_busy" | "runtime_probe_busy" | "runtime_probe_timeout"
            )
        {
            let backoff_ms = 5_000_i64 << (attempts - 1).clamp(0, 2);
            let next_due = f.now.saturating_add(backoff_ms);
            tx.execute(
                "UPDATE worker_mailbox
                 SET state='pending', lease_owner=NULL, lease_until=NULL,
                     next_due_at=?1, version=version+1
                 WHERE run_id=?2 AND epoch=?3 AND seq=?4 AND kind='settled' AND state!='acked'",
                params![next_due, run_id, epoch, seq],
            )?;
            if let Some(rid) = res_id {
                tx.execute(
                    "UPDATE matter_results
                     SET finalization_status='pending', version=version+1
                     WHERE workspace_id=?1 AND result_id=?2 AND finalization_status='running'",
                    params![f.workspace, rid],
                )?;
            }
            return Ok(AutonomousWakeRecoveryOutcome::ReleasedForRetry {
                next_due_at: next_due,
                attempts,
            });
        }

        // Bounded retries exhausted -> atomically ack mailbox & emit deterministic
        // MainChat fallback review card so completion is guaranteed visible to owner.
        tx.execute(
            "UPDATE worker_mailbox
             SET state='acked', ack_at=?1, lease_owner=NULL, lease_until=NULL, version=version+1
             WHERE run_id=?2 AND epoch=?3 AND seq=?4 AND kind='settled' AND state!='acked'",
            params![f.now, run_id, epoch, seq],
        )?;
        let (number, title): (i64, String) = tx
            .query_row(
                "SELECT m.number, coalesce(v.title, m.brief_json->>'title', '')
                 FROM matters m
                 LEFT JOIN matter_view_meta v USING(matter_id)
                 WHERE m.scope=?1 AND m.matter_id=?2",
                params![f.workspace, matter_id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?
            .unwrap_or((0, String::new()));
        let label = if number > 0 {
            if title.trim().is_empty() {
                format!("任务 #{number}")
            } else {
                format!("任务 #{number}「{}」", title.trim())
            }
        } else {
            "子任务".to_owned()
        };
        let summary = format!("{label}已有结果，尚未完成核对。请在任务详情中查看结果与改动。");
        let at = crate::lease::stamp(f.now).map_err(|_| Error::Invalid)?;
        let body = json!({
            "kind": "agent_reply",
            "summary": summary,
            "createdAt": at,
            "matterId": matter_id,
            "runId": run_id,
            "fallbackReviewCard": true,
            "resultId":res_id,
            "wakeAttemptId":attempt_id,
            "errorCode": error_code,
        });
        let msg_id = v10_timeline::enqueue(
            tx,
            f,
            logical,
            "result",
            res_id.ok_or(Error::Fenced)?,
            "reply",
            &body,
        )?;
        if let Some(rid) = res_id {
            tx.execute(
                "UPDATE matter_results
                 SET finalization_status='completed',
                     finalization_reply_message_id=?1,
                     finalization_summary=?2,
                     timeline_delivery_status='pending',
                     version=version+1
                 WHERE workspace_id=?3 AND result_id=?4
                   AND finalization_status IN ('running','pending','no_reply')",
                params![msg_id, summary, f.workspace, rid],
            )?;
        }
        Ok(AutonomousWakeRecoveryOutcome::EmittedFallbackCard { message_id: msg_id })
    }
}

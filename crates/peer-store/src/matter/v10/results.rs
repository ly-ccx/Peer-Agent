use super::*;
#[derive(Serialize)]
pub struct Evidence<'a> {
    pub report_digest: &'a str,
    pub commit: Option<&'a str>,
    pub evidence_refs: Vec<String>,
    pub outcome: &'a str,
    pub lease_token: i64,
}
#[derive(Serialize)]
pub struct Conclusion<'a> {
    pub status: &'a str,
    pub summary: Option<&'a str>,
    pub error: Option<Value>,
    pub action: Option<(&'a str, Value)>,
}
impl MatterKernelV10 {
    pub fn settle_run(&mut self, op: Operation, r: Run, evidence: Evidence) -> Result<String> {
        self.settle_reviewed(op, r, evidence, None)
    }
    /// Publish the worker verdict before the mailbox can be claimed.
    pub fn settle_reviewed(
        &mut self,
        op: Operation,
        r: Run,
        evidence: Evidence,
        review: Option<(&str, &Value)>,
    ) -> Result<String> {
        self.settle_turn(op, r, evidence, review, None)
    }
    pub(super) fn settle_turn(
        &mut self,
        op: Operation,
        r: Run,
        mut evidence: Evidence,
        review: Option<(&str, &Value)>,
        advance: Option<&mut worker_followup::Advance>,
    ) -> Result<String> {
        evidence.evidence_refs.sort();
        evidence.evidence_refs.dedup();
        let digest = hash(&serde_json::to_vec(&(
            evidence.report_digest,
            evidence.commit,
            &evidence.evidence_refs,
            evidence.outcome,
        ))?);
        let fingerprint = if let Some(verdict) = review {
            json!([r, &evidence, verdict])
        } else {
            json!([r, &evidence])
        };
        let result = self.write_tx(op, "settle", Some(r.matter), fingerprint, |db| {
            let f = op.fence;
            if evidence.report_digest.is_empty() || evidence.evidence_refs.is_empty() {
                return Err(Error::Invalid);
            }
            if let Some((prior, old)) = db
                .query_row(
                    "SELECT result_id,evidence_digest FROM matter_results WHERE run_id=? AND workspace_id=? AND
                      matter_id=? AND epoch=?",
                    params![r.run, f.workspace, r.matter, r.epoch],
                    |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)),
                )
                .optional()?
            {
                if old == digest {
                    return Err(Error::Replay(prior));
                }
                db.execute(
                    "INSERT INTO legacy_map VALUES(?,'conflict',?,?,?,?,'unknown') ON CONFLICT DO NOTHING",
                    params![
                        f.workspace,
                        json!([r.run, digest]).to_string(),
                        prior,
                        digest,
                        json!({"run":r.run}).to_string()
                    ],
                )?;
                return Err(Error::EvidenceConflict);
            }
            if let Some(turn)=advance && let Some(claim)=turn.apply(db,op,r,&digest,evidence.report_digest,review.ok_or(Error::Invalid)?.1)? {
                return Ok(claim)
            }
            // Freeze the exact indexed references covered by the result digest
            // before closing this run. A failed lease or slot CAS rolls both back.
            db.execute("UPDATE worker_checkpoints SET progress_json=json_set(progress_json,'$.evidenceRefs',json(?)),version=version+1,updated_at=?
                WHERE run_id=? AND EXISTS(SELECT 1 FROM worker_plan_heads h WHERE h.run_id=worker_checkpoints.run_id AND h.plan_id=worker_checkpoints.plan_id)",
                params![json!(evidence.evidence_refs).to_string(),f.now,r.run])?;
            let id=r.settle(db,op,&digest,evidence.outcome,evidence.lease_token,"pending")?;
            if let Some((status,details))=review {record_review(db,&id,1,status,details)?;}
            Ok(id)
        });
        match result {
            Err(Error::Replay(original)) => Ok(original),
            other => other,
        }
    }
    pub fn record_verification(
        &mut self,
        op: Operation,
        r: Run,
        result: &str,
        version: i64,
        status: &str,
        review: &Value,
    ) -> Result<String> {
        self.write_tx(
            op,
            "verification",
            Some(r.matter),
            (r, result, version, status, review),
            |db| {
                r.check(db, op.fence.workspace)?;
                if !db.prepare("SELECT 1 FROM matter_results t WHERE t.result_id=? AND t.run_id=? AND NOT EXISTS(SELECT 1 FROM review_leases WHERE result_id=t.result_id AND state!='completed')")?.exists(params![result,r.run])?{return Err(Error::Fenced)}
                record_review(db,result,version,status,review)
            },
        )
    }
    pub fn claim_finalization(
        &mut self,
        op: Operation,
        r: Run,
        result: &str,
        version: i64,
        until: i64,
    ) -> Result<String> {
        self.write_tx(
            op,
            "claim_finalization",
            Some(r.matter),
            (r, result, version, until),
            |db| {
                let f = op.fence;
                if r.check(db, f.workspace)? != "settled" || until <= f.now {
                    return Err(Error::Conflict);
                }
                one(db.execute("UPDATE matter_results SET finalization_status='running',version=version+1 WHERE result_id=? AND
                  run_id=? AND version=? AND finalization_status IN ('pending','running','failed')", params![result, r.run, version])?)?;
                db.query_row(
                    "UPDATE worker_mailbox SET
                      state='leased',lease_owner=?,lease_until=?,lease_generation=lease_generation+1,version=version+1,attempts=attempts+1
                      WHERE run_id=? AND epoch=? AND kind='settled' AND state='pending' AND next_due_at<=? RETURNING
                      json_array(seq,lease_generation,version)",
                    params![f.owner, until, r.run, r.epoch, f.now],
                    |row| row.get(0),
                )
                .optional()?
                .ok_or(Error::Conflict)
            },
        )
    }
    pub fn commit_finalization(
        &mut self,
        op: Operation,
        r: Run,
        result: &str,
        version: i64,
        lease: Lease,
        c: &Conclusion,
    ) -> Result<String> {
        if lease.owner != op.fence.owner {
            return Err(Error::Fenced);
        }
        self.write_tx(
            op,
            "finalization",
            Some(r.matter),
            (r, result, version, lease, c),
            |db| {
                let f = op.fence;
                if r.check(db, f.workspace)? != "settled"
                    || !matches!(
                        c.status,
                        "completed" | "failed" | "no_reply" | "unknown" | "superseded"
                    )
                {
                    return Err(Error::Conflict);
                }
                match c.status {
                    "failed" | "unknown" => {
                        db.execute("INSERT INTO finalization_failures(result_id,version,error_json,recorded_at) VALUES(?,?,?,?)",
                            params![result,version,serde_json::to_string(&c.error)?,f.now])?;
                        // Only known failures are eligible for automatic retry. Attempts count claims.
                        let due = f.now.checked_add(1000).ok_or(Error::Invalid)?;
                        one(db.execute(
                            "UPDATE worker_mailbox SET state=CASE WHEN ?='unknown' THEN 'unknown'
                               WHEN attempts>=3 THEN 'dead_letter' ELSE 'pending' END,
                               next_due_at=?,lease_owner=NULL,lease_until=NULL,
                               lease_generation=lease_generation+1,version=version+1
                             WHERE run_id=? AND epoch=? AND seq=? AND kind='settled' AND state='leased'
                               AND lease_until>? AND lease_owner=? AND lease_generation=? AND version=?",
                            params![c.status,due,r.run,r.epoch,lease.seq,f.now,lease.owner,lease.generation,lease.version],
                        )?)?;
                    }
                    _ => r.ack(db, f.now, lease, "settled")?,
                }
                let reply = if c.status == "completed" {
                    let l: String = db.query_row("SELECT logical_conversation_id FROM matters WHERE matter_id=?", [r.matter], |row| row.get(0))?;
                    Some(v10_timeline::enqueue(
                        db,
                        f,
                        &l,
                        "result",
                        result,
                        "reply",
                        &json!({"summary":c.summary.ok_or(Error::Invalid)?,"createdAt":crate::lease::stamp(f.now).map_err(|_|Error::Invalid)?}),
                    )?)
                } else {
                    None
                };
                one(db.execute(
                    "UPDATE matter_results SET
                      finalization_status=?,finalization_reply_message_id=?,finalization_summary=?,finalization_error_json=?,needs_user_action_kind=?,needs_user_action_json=?,timeline_delivery_status=?,version=version+1
                      WHERE result_id=? AND run_id=? AND version=? AND finalization_status='running'",
                    params![
                        c.status,
                        reply,
                        c.summary,
                        c.error.as_ref().map(Value::to_string),
                        c.action.as_ref().map(|a| a.0),
                        c.action.as_ref().map(|a| a.1.to_string()),
                        if reply.is_some() { "pending" } else { "none" },
                        result,
                        r.run,
                        version
                    ],
                )?)?;
                Ok(reply.unwrap_or_else(|| result.into()))
            },
        )
    }
    /// Explicit owner retry resets the bounded automatic claim budget.
    pub fn reopen_finalization(
        &mut self,
        op: Operation,
        r: Run,
        result: &str,
        version: i64,
    ) -> Result<String> {
        self.write_tx(op,"reopen_finalization",Some(r.matter),(r,result,version),|db|{
            let f=op.fence;
            if r.check(db,f.workspace)?!="settled"{return Err(Error::Conflict)}
            one(db.execute(
                "UPDATE matter_results SET finalization_status='pending',finalization_error_json=NULL,
                   needs_user_action_kind=NULL,needs_user_action_json=NULL,version=version+1
                 WHERE result_id=? AND run_id=? AND version=? AND finalization_status='failed'",
                params![result,r.run,version],
            )?)?;
            one(db.execute(
                "UPDATE worker_mailbox SET state='pending',attempts=0,next_due_at=?,lease_owner=NULL,
                   lease_until=NULL,lease_generation=lease_generation+1,version=version+1
                 WHERE run_id=? AND epoch=? AND kind='settled' AND state IN ('pending','dead_letter')",
                params![f.now,r.run,r.epoch],
            )?)?;
            Ok(result.into())
        })
    }
    pub fn amend(
        &mut self,
        op: Operation,
        m: &str,
        result: &str,
        version: i64,
        summary: &str,
    ) -> Result<String> {
        self.write_tx(op, "amend", Some(m), (result, version, summary), |db| {
            let (l, anchor): (String, String) =
                db.query_row("SELECT logical_conversation_id,finalization_reply_message_id FROM matters JOIN matter_results
                  USING(matter_id) WHERE matter_id=? AND result_id=? AND version=? AND
                  finalization_status='completed'", params![m, result, version], |row| {
                    Ok((row.get(0)?, row.get(1)?))
                })?;
            one(db.execute("UPDATE matter_results SET finalization_summary=?,version=version+1 WHERE result_id=? AND
              version=?", params![summary, result, version])?)?;
            v10_timeline::enqueue(
                db,
                op.fence,
                &l,
                "result",
                result,
                &format!("amendment/v{}", version + 1),
                &json!({"anchor":anchor,"summary":summary}),
            )
        })
    }
}

impl Run<'_> {
    pub(super) fn settle(
        self,
        db: &Connection,
        op: Operation,
        digest: &str,
        outcome: &str,
        lease_token: i64,
        verification: &str,
    ) -> Result<String> {
        let f = op.fence;
        let r = self;
        let state = r.check(db, f.workspace)?;
        if !matches!(state.as_str(), "running" | "waiting" | "stopping") {
            return Err(Error::Conflict);
        }
        one(db.execute(
                "UPDATE matter_run_leases SET state='released',updated_at=? WHERE run_id=? AND matter_id=? AND
                  follow_up_epoch=? AND fencing_token=? AND state='active' AND heartbeat_at_ms+ttl_ms>?",
                params![f.now, r.run, r.matter, r.epoch, lease_token, f.now],
            )?)?;
        self.finish_released(db, op, digest, outcome, verification, &state)
    }
    pub(super) fn finish_released(
        self,
        db: &Connection,
        op: Operation,
        digest: &str,
        outcome: &str,
        verification: &str,
        state: &str,
    ) -> Result<String> {
        self.finish_released_at(db, op, digest, outcome, verification, state, op.fence.now)
    }

    // Only the immutable execution end can be historical. Mail, CAS, and
    // follow-up reconciliation must use the current writer's clock.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn finish_released_at(
        self,
        db: &Connection,
        op: Operation,
        digest: &str,
        outcome: &str,
        verification: &str,
        state: &str,
        ended_at: i64,
    ) -> Result<String> {
        let r = self;
        let f = op.fence;
        one(db.execute("UPDATE matter_runs SET state='settled',ended_at=?,version=version+1 WHERE run_id=? AND version=?
              AND state=?", params![ended_at, r.run, r.version, state])?)?;
        let queue = if r.epoch > 0 {
            super::worker_redispatch::handoff::close(db, r.run, f.now, outcome == "cancelled")?
        } else {
            None
        };
        let result = id();
        db.execute("INSERT INTO matter_results(result_id,workspace_id,matter_id,brief_revision,run_id,session_id,epoch,attempt_no,evidence_digest,ended_at,execution_outcome,verification_status,verification_json,finalization_status,timeline_delivery_status)
 SELECT ?,scope,matter_id,brief_revision,run_id,session_id,epoch,attempt_no,?,ended_at,?,?,'{}','pending','none' FROM matter_runs WHERE run_id=?", params![result, digest, outcome, verification, r.run])?;
        if matches!(outcome, "cancelled" | "interrupted") {
            super::super::v11::reconcile_stopped_worker(
                db,
                f.workspace,
                queue.as_deref().unwrap_or(r.run),
                f.now,
            )?;
        }
        r.mail(db, op, "settled", None, &json!({"result":result}))?;
        Ok(result)
    }
}

pub(super) fn record_review(
    db: &Connection,
    result: &str,
    version: i64,
    status: &str,
    review: &Value,
) -> Result<String> {
    let audit = id();
    one(db.execute("INSERT INTO review_history SELECT
                  ?,result_id,review_revision,verification_status,verification_json FROM matter_results WHERE
                  result_id=? AND version=?", params![audit, result, version])?)?;
    one(db.execute(
                    "UPDATE matter_results SET
                      verification_status=?,verification_json=?,review_revision=review_revision+1,version=version+1
                      WHERE result_id=? AND version=?",
                    params![status, review.to_string(), result, version],
                )?)?;
    Ok(audit)
}

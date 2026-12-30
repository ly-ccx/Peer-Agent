//! Only the local supervisor can attest a terminal observation. Neither the
//! proof nor its outcome is deserialized from the public command surface.
use super::*;

#[derive(Clone, Copy, Serialize)]
pub enum TerminationKind {
    ParkedCancelled {
        released_token: i64,
        question_seq: i64,
        checkpoint_version: i64,
    },
    ApprovalDenied,
    QueueCancelled,
    LaunchFailed,
    WorkerFailed {
        lease_token: i64,
    },
    WorkerCancelled {
        lease_token: i64,
    },
    WorkerInterrupted {
        lease_token: i64,
    },
}

#[derive(Clone, Copy, Serialize)]
pub struct HostTermination<'a> {
    pub session: &'a str,
    pub attempt: i64,
    pub kind: TerminationKind,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub failure_code: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub checkout_failure: Option<peer_protocol::project_matter::WorkerCheckoutFailure>,
    /// SHA-256 of the durable, host-authored decision or process-exit receipt.
    pub receipt_digest: &'a str,
}

impl HostTermination<'_> {
    fn verify(&self, db: &Connection, f: Fence, r: Run) -> Result<()> {
        if self.failure_code.is_some_and(|s| {
            s.is_empty()
                || s.len() > 96
                || !s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
        }) || self.receipt_digest.len() != 64
            || !self.receipt_digest.bytes().all(|b| b.is_ascii_hexdigit())
        {
            return Err(Error::Invalid);
        }
        let state = r.check(db, f.workspace)?;
        let started:Option<i64>=db.query_row(
            "SELECT started_at FROM matter_runs WHERE run_id=? AND session_id=? AND attempt_no=?",
            params![r.run,self.session,self.attempt],|row|row.get(0)).optional()?.ok_or(Error::Conflict)?;
        match self.kind {
            TerminationKind::ParkedCancelled{released_token,question_seq,checkpoint_version}=>{
                if state!="waiting" || started.is_none() || !db.prepare(
                    "SELECT 1 FROM matters m JOIN matter_run_leases l USING(matter_id)
                     JOIN worker_plan_heads h ON h.run_id=l.run_id JOIN worker_checkpoints c ON c.run_id=h.run_id AND c.plan_id=h.plan_id
                     JOIN worker_mailbox q ON q.run_id=l.run_id AND q.epoch=l.follow_up_epoch AND q.matter_id=m.matter_id
                     WHERE m.scope=?1 AND m.matter_id=?2 AND m.status='waiting' AND l.run_id=?3 AND l.follow_up_epoch=?4
                     AND l.state='released' AND l.fencing_token=?5 AND m.waiting_json->>'releasedToken'=?5
                     AND m.waiting_json->>'run'=?3 AND m.waiting_json->>'seq'=CAST(?6 AS TEXT) AND m.waiting_json->>'answerSeq' IS NULL
                     AND q.kind='question' AND q.seq=?6
                     AND (q.state='pending' OR (q.state='acked' AND EXISTS(
                       SELECT 1 FROM worker_question_gates x
                       WHERE x.scope=?1 AND x.matter_id=?2 AND x.run_id=?3 AND x.epoch=?4 AND x.question_seq=?6)))
                     AND c.version=?7 AND m.waiting_json->>'checkpointVersion'=?7
                     AND c.progress_json->>'phase'='waiting_agent' AND c.progress_json->>'$.runner.blockedReason'='waiting_parent_agent'
                     AND NOT EXISTS(SELECT 1 FROM worker_mailbox b WHERE b.matter_id=?2 AND (b.state IN ('leased','unknown')
                       OR (b.run_id=?3 AND b.epoch=?4 AND b.kind='answer' AND b.reply_to_seq=?6)))
                     AND NOT EXISTS(SELECT 1 FROM gate_continuation g WHERE g.matter_id=?2 AND (
                       g.state='leased'
                       OR (g.state='unknown' AND NOT EXISTS(
                         SELECT 1 FROM worker_question_gates x
                         WHERE x.gate_id=g.gate_id AND x.scope=?1 AND x.matter_id=?2 AND x.run_id=?3 AND x.epoch=?4 AND x.question_seq=?6))))
                     AND NOT EXISTS(SELECT 1 FROM worker_fences WHERE scope=?1 AND session_id=?8 AND follow_up_epoch=?4
                       AND (fenced=1 OR disposition!='stopped'))
                     AND NOT EXISTS(SELECT 1 FROM control_operations WHERE scope=?1 AND subject_id IN (?2,?3,?8) AND state IN ('pending','unknown'))"
                 )?.exists(params![f.workspace,r.matter,r.run,r.epoch,released_token,question_seq,checkpoint_version,self.session])?{
                    return Err(Error::Conflict)
                }
            }
            TerminationKind::ApprovalDenied | TerminationKind::QueueCancelled | TerminationKind::LaunchFailed => {
                if state!="reserved" || started.is_some() || db.query_row(
                    "SELECT EXISTS(SELECT 1 FROM matter_run_leases WHERE run_id=? AND follow_up_epoch=?)",
                    params![r.run,r.epoch],|row|row.get::<_,bool>(0))? {
                    return Err(Error::Conflict)
                }
            }
            TerminationKind::WorkerFailed{lease_token}
            | TerminationKind::WorkerCancelled{lease_token}
            | TerminationKind::WorkerInterrupted{lease_token}=> {
                if !matches!(state.as_str(),"running"|"waiting"|"stopping") || started.is_none() || !db.query_row(
                    "SELECT EXISTS(SELECT 1 FROM matter_run_leases WHERE run_id=? AND matter_id=? AND follow_up_epoch=?
                       AND state='active' AND fencing_token=? AND heartbeat_at_ms+ttl_ms>?)",
                    params![r.run,r.matter,r.epoch,lease_token,f.now],|row|row.get::<_,bool>(0))? {
                    return Err(Error::Conflict)
                }
            }
        }
        Ok(())
    }
}

impl MatterKernelV10 {
    /// Capture the host observation before applying it. A crash after this
    /// commit leaves an exact, checkable receipt and no inferred outcome.
    pub fn record_termination(
        &mut self,
        op: Operation,
        r: Run,
        proof: HostTermination,
    ) -> Result<String> {
        self.write_tx(op,"record_termination",None,(r,proof),|db|{
            let f=op.fence;
            proof.verify(db,f,r)?;
            let body=serde_json::to_string(&(r,proof))?;
            let digest=hash(body.as_bytes());
            db.execute("INSERT INTO control_operations VALUES(?,'worker-terminal',?,'termination',?,'committed',?,?,?)",
                params![f.workspace,op.key,digest,r.matter,body,f.now])?;
            Ok(digest)
        })
    }

    pub fn terminate_without_report(
        &mut self,
        op: Operation,
        r: Run,
        receipt: &str,
        proof: HostTermination,
    ) -> Result<String> {
        self.terminate_with_opening(op, r, receipt, proof, None)
    }

    pub(super) fn terminate_with_opening(
        &mut self,
        op: Operation,
        r: Run,
        receipt: &str,
        proof: HostTermination,
        stopped: Option<worker_followup::StoppedOpening<'_>>,
    ) -> Result<String> {
        use TerminationKind::*;
        let (method, outcome, token) = match proof.kind {
            ParkedCancelled { .. } => ("settle_without_report", "cancelled", None),
            ApprovalDenied | QueueCancelled => ("reservation_cancelled", "cancelled", None),
            LaunchFailed => ("reservation_failed", "failed", None),
            WorkerFailed { lease_token } => ("settle_without_report", "failed", Some(lease_token)),
            WorkerCancelled { lease_token } => {
                ("settle_without_report", "cancelled", Some(lease_token))
            }
            WorkerInterrupted { lease_token } => {
                ("settle_without_report", "interrupted", Some(lease_token))
            }
        };
        self.write_tx(op,method,Some(r.matter),(r,receipt,proof),|db|{
            let f=op.fence;
            proof.verify(db,f,r)?;
            let body=serde_json::to_string(&(r,proof))?;
            let digest=hash(body.as_bytes());
            if !db.query_row("SELECT EXISTS(SELECT 1 FROM control_operations WHERE scope=? AND principal='worker-terminal'
                AND operation_id=? AND method='termination' AND state='committed' AND subject_id=? AND fingerprint=? AND receipt_json=?)",
                params![f.workspace,receipt,r.matter,digest,body],|row|row.get::<_,bool>(0))? {
                return Err(Error::Unknown)
            }
            if let ParkedCancelled{question_seq,..}=proof.kind {
                let cancelled_pending = db.execute("UPDATE worker_mailbox SET state='cancelled',version=version+1 WHERE matter_id=? AND run_id=? AND epoch=? AND seq=? AND kind='question' AND state='pending'",
                    params![r.matter,r.run,r.epoch,question_seq])?;
                if cancelled_pending == 0 {
                    let escalated = db.prepare(
                        "SELECT 1 FROM worker_mailbox q JOIN worker_question_gates x
                         ON x.scope=?1 AND x.matter_id=q.matter_id AND x.run_id=q.run_id AND x.epoch=q.epoch AND x.question_seq=q.seq
                         WHERE q.matter_id=?2 AND q.run_id=?3 AND q.epoch=?4 AND q.seq=?5 AND q.kind='question' AND q.state='acked'",
                    )?.exists(params![f.workspace,r.matter,r.run,r.epoch,question_seq])?;
                    if !escalated {
                        return Err(Error::Conflict);
                    }
                    let at = crate::lease::stamp(f.now).map_err(|_| Error::Invalid)?;
                    db.execute(
                        "UPDATE decision_gates SET status='cancelled',updated_at=?,version=version+1
                         WHERE scope=? AND matter_id=? AND status='open'
                           AND gate_id IN (SELECT gate_id FROM worker_question_gates WHERE scope=? AND matter_id=? AND run_id=? AND epoch=? AND question_seq=?)",
                        params![at, f.workspace, r.matter, f.workspace, r.matter, r.run, r.epoch, question_seq],
                    )?;
                    db.execute(
                        "UPDATE gate_continuation SET state='committed',lease_owner=NULL,lease_until=NULL,version=version+1
                         WHERE matter_id=? AND run_id=? AND state IN ('pending','unknown')
                           AND gate_id IN (SELECT gate_id FROM worker_question_gates WHERE scope=? AND matter_id=? AND run_id=? AND epoch=? AND question_seq=?)",
                        params![r.matter, r.run, f.workspace, r.matter, r.run, r.epoch, question_seq],
                    )?;
                }
                one(db.execute("UPDATE matters SET status='in_progress',waiting_json=NULL,brief_json=json_remove(brief_json,'$.needsYou','$.openGateId'),revision=revision+1,changed_at=? WHERE scope=? AND matter_id=? AND status='waiting' AND waiting_json->>'run'=?",
                    params![f.now,f.workspace,r.matter,r.run])?)?;
                let evidence=hash(&serde_json::to_vec(&(receipt,digest,outcome))?);
                return r.finish_released(db,op,&evidence,outcome,"skipped","waiting")
            }
            if let Some(token)=token {
                if let Some(stop) = stopped {
                    stop.pause_queue(db, op, r, token)?;
                }
                let evidence=hash(&serde_json::to_vec(&(Option::<String>::None,receipt,digest,outcome))?);
                let result=r.settle(db,op,&evidence,outcome,token,"skipped")?;
                if let Some(code)=proof.failure_code {results::record_review(db,&result,1,"skipped",&json!({"failureReasonCode":code}))?;}
                return Ok(result)
            }
            one(db.execute("UPDATE matter_runs SET state='settled',ended_at=?,version=version+1 WHERE run_id=? AND state='reserved' AND version=? AND started_at IS NULL",
                params![f.now,r.run,r.version])?)?;
            if r.epoch > 0 {
                super::worker_redispatch::handoff::close(db, r.run, f.now, outcome == "cancelled")?;
            }
            let paired=db.prepare("SELECT 1 FROM frozen_review_pairs WHERE scope=? AND matter_id=? AND (review_run=?3 OR primary_run=?3)")?.exists(params![f.workspace,r.matter,r.run])?;
            let l:String=if paired {
                db.query_row("UPDATE matters SET revision=revision+1,changed_at=? WHERE scope=? AND matter_id=?
                    AND EXISTS(SELECT 1 FROM authorized_run_slots WHERE run_id=?) RETURNING logical_conversation_id",
                    params![f.now,f.workspace,r.matter,r.run],|row|row.get(0))?
            } else {
                db.query_row("UPDATE matters SET active_run_id=CASE WHEN EXISTS(
                      SELECT 1 FROM matter_successors s WHERE s.scope=matters.scope AND s.previous=matters.active_run_id AND s.phase='stopping_old'
                      AND s.previous=matters.brief_json->>'$.pendingHandoff.request.previous') THEN active_run_id END,revision=revision+1,changed_at=?,
                    status=CASE WHEN status='cancelled' THEN status ELSE 'pending' END,waiting_json=NULL
                    WHERE scope=? AND matter_id=? AND active_run_id=? RETURNING logical_conversation_id",
                    params![f.now,f.workspace,r.matter,r.run],|row|row.get(0))?
            };
            let payload=json!({"kind":"reservation_ended","matterId":r.matter,"runId":r.run,"outcome":outcome,"receipt":receipt});
            v10_timeline::enqueue(db,f,&l,"reservation",r.run,"notice",&payload)?;
            Ok(receipt.to_owned())
        })
    }

    pub fn retain_unknown_execution(&mut self, op: Operation, r: Run) -> Result<String> {
        self.write_tx(op,"execution_unknown",Some(r.matter),r,|db|{
            if !matches!(r.check(db,op.fence.workspace)?.as_str(),"reserved"|"running"|"waiting"|"stopping") {
                return Err(Error::Conflict)
            }
            if let Some(result)=worker_recovery::interrupt_reader(db,op,r,"worker_exit_unconfirmed")? {return Ok(result)}
            one(db.execute("UPDATE matter_runs SET state='effect_unknown',version=version+1 WHERE run_id=? AND version=?",params![r.run,r.version])?)?;
            notify_unknown(db,op.fence,r.matter,r.run)?;
            Ok(r.run.to_owned())
        })
    }
}

pub(super) fn notify_unknown(db: &Connection, f: Fence, matter: &str, run: &str) -> Result<()> {
    let l:String=db.query_row("UPDATE matters SET revision=revision+1,changed_at=? WHERE scope=? AND matter_id=? RETURNING logical_conversation_id",params![f.now,f.workspace,matter],|row|row.get(0))?;
    let payload = json!({"kind":"outcome_unknown","matterId":matter,"runId":run,"transition":"outcome_unknown"});
    v10_timeline::enqueue(db, f, &l, "execution_unknown", run, "notice", &payload)?;
    Ok(())
}

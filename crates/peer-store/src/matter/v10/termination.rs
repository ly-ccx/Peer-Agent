//! Only the local supervisor can attest a terminal observation. Neither the
//! proof nor its outcome is deserialized from the public command surface.
use super::*;

#[derive(Clone, Copy, Serialize)]
pub enum TerminationKind {
    ApprovalDenied,
    QueueCancelled,
    LaunchFailed,
    WorkerFailed { lease_token: i64 },
    WorkerCancelled { lease_token: i64 },
}

#[derive(Clone, Copy, Serialize)]
pub struct HostTermination<'a> {
    pub session: &'a str,
    pub attempt: i64,
    pub kind: TerminationKind,
    /// SHA-256 of the durable, host-authored decision or process-exit receipt.
    pub receipt_digest: &'a str,
}

impl HostTermination<'_> {
    fn verify(&self, db: &Connection, f: Fence, r: Run) -> Result<()> {
        if self.receipt_digest.len() != 64
            || !self.receipt_digest.bytes().all(|b| b.is_ascii_hexdigit())
        {
            return Err(Error::Invalid);
        }
        let state = r.check(db, f.workspace)?;
        let started:Option<i64>=db.query_row(
            "SELECT started_at FROM matter_runs WHERE run_id=? AND session_id=? AND attempt_no=?",
            params![r.run,self.session,self.attempt],|row|row.get(0)).optional()?.ok_or(Error::Conflict)?;
        match self.kind {
            TerminationKind::ApprovalDenied | TerminationKind::QueueCancelled | TerminationKind::LaunchFailed => {
                if state!="reserved" || started.is_some() || db.query_row(
                    "SELECT EXISTS(SELECT 1 FROM matter_run_leases WHERE run_id=? AND follow_up_epoch=?)",
                    params![r.run,r.epoch],|row|row.get::<_,bool>(0))? {
                    return Err(Error::Conflict)
                }
            }
            TerminationKind::WorkerFailed{lease_token} | TerminationKind::WorkerCancelled{lease_token} => {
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
        use TerminationKind::*;
        let (method, outcome, token) = match proof.kind {
            ApprovalDenied | QueueCancelled => ("reservation_cancelled", "cancelled", None),
            LaunchFailed => ("reservation_failed", "failed", None),
            WorkerFailed { lease_token } => ("settle_without_report", "failed", Some(lease_token)),
            WorkerCancelled { lease_token } => {
                ("settle_without_report", "cancelled", Some(lease_token))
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
            if let Some(token)=token {
                let evidence=hash(&serde_json::to_vec(&(Option::<String>::None,receipt,digest,outcome))?);
                return r.settle(db,op,&evidence,outcome,token,"skipped")
            }
            one(db.execute("UPDATE matter_runs SET state='settled',ended_at=?,version=version+1 WHERE run_id=? AND state='reserved' AND version=? AND started_at IS NULL",
                params![f.now,r.run,r.version])?)?;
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
            one(db.execute("UPDATE matter_runs SET state='effect_unknown',version=version+1 WHERE run_id=? AND version=?",params![r.run,r.version])?)?;
            Ok(r.run.to_owned())
        })
    }
}

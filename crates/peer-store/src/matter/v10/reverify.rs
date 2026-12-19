//! An independent review never re-opens the settled execution or finalization.
use super::*;

pub struct ReviewRequest<'a> {
    pub bot: &'a str,
    pub matter: &'a str,
    pub session: &'a str,
    pub epoch: i64,
    pub attempt: i64,
    pub expected: i64,
    pub revision: &'a str,
    pub request_digest: &'a str,
    pub verifier: &'a str,
}
pub enum ReviewClaim {
    Started,
    Replay(Value),
}

impl MatterKernelV10 {
    pub fn begin_review(
        &mut self,
        op: Operation,
        r: ReviewRequest,
        until: i64,
    ) -> Result<ReviewClaim> {
        let f = op.fence;
        if op.key.is_empty()
            || op.key.len() > 128
            || r.expected < 1
            || r.revision.is_empty()
            || until <= f.now
            || r.verifier.is_empty()
        {
            return Err(Error::Invalid);
        }
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        f.check(&tx)?;
        let (result,rev,status,review):(String,i64,String,String)=tx.query_row("SELECT t.result_id,t.review_revision,t.verification_status,t.verification_json FROM matter_results t
          JOIN authorized_run_slots a ON t.run_id=a.run_id JOIN matters m ON m.matter_id=t.matter_id
          WHERE m.scope=? AND m.owner_bot_id=? AND t.matter_id=? AND t.session_id=? AND t.epoch=? AND t.attempt_no=?
          AND a.state='settled' AND t.execution_outcome='completed' AND t.finalization_status NOT IN ('superseded','unknown')
          AND NOT EXISTS(SELECT 1 FROM worker_mailbox b WHERE b.run_id=t.run_id AND b.state='unknown')",
          params![f.workspace,r.bot,r.matter,r.session,r.epoch,r.attempt],|row|Ok((row.get(0)?,row.get(1)?,row.get(2)?,row.get(3)?))).optional()?.ok_or(Error::Fenced)?;
        if let Some((prior,expected,receipt))=tx.query_row("SELECT request_digest,review_revision,receipt_json FROM review_leases WHERE result_id=? AND operation_id=?",params![result,op.key],|row|Ok((row.get::<_,String>(0)?,row.get::<_,i64>(1)?,row.get::<_,Option<String>>(2)?))).optional()?{
            if prior!=r.request_digest||expected!=r.expected{return Err(Error::OperationConflict)}
            return Ok(ReviewClaim::Replay(serde_json::from_str(&receipt.ok_or(Error::Unknown)?)?))
        }
        // Only new reviews consume the verifier budget. Replaying an existing
        // receipt above is allowed even when the last slot has been used.
        let used:i64=tx.query_row("SELECT count(*) FROM review_history WHERE result_id=? AND json_type(review_json,'$.verifierReceipt.verifierRunId')='text'",[&result],|r|r.get(0))?;
        if used >= 3 {
            return Err(Error::Fenced);
        }
        let old: Value = serde_json::from_str(&review)?;
        if rev != r.expected
            || old["revision"] != r.revision
            || old["deterministic_gate"]["state"] != "passed"
            || status == "blocked"
            || status == "unknown"
        {
            return Err(Error::Fenced);
        }
        if tx
            .prepare("SELECT 1 FROM review_leases WHERE result_id=? AND state!='completed'")?
            .exists([&result])?
        {
            return Err(Error::Unknown);
        }
        tx.execute(
            "INSERT INTO review_leases VALUES(?,?,?,?,?,?,?,?,?,'leased',NULL)",
            params![
                result,
                op.key,
                r.matter,
                rev,
                r.verifier,
                f.owner,
                f.generation,
                r.request_digest,
                until
            ],
        )?;
        f.advance(&tx)?;
        tx.commit()?;
        Ok(ReviewClaim::Started)
    }

    pub fn expire_review(&mut self, f: Fence, verifier: &str) -> Result<()> {
        self.close_unknown_review(f, verifier, true)
    }
    pub fn abandon_review(&mut self, f: Fence, verifier: &str) -> Result<()> {
        self.close_unknown_review(f, verifier, false)
    }
    fn close_unknown_review(&mut self, f: Fence, verifier: &str, expired: bool) -> Result<()> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        f.check(&tx)?;
        one(tx.execute(
            "UPDATE review_leases SET state='unknown' WHERE verifier_id=? AND state='leased'
          AND matter_id IN(SELECT matter_id FROM matters WHERE scope=?)
          AND ((? AND lease_until<=?) OR (NOT ? AND generation=? AND owner=?))",
            params![
                verifier,
                f.workspace,
                expired,
                f.now,
                expired,
                f.generation,
                f.owner
            ],
        )?)?;
        f.advance(&tx)?;
        tx.commit()?;
        Ok(())
    }

    pub fn finish_review(
        &mut self,
        op: Operation,
        verifier: &str,
        status: &str,
        review: &Value,
    ) -> Result<Value> {
        let f = op.fence;
        if !matches!(
            status,
            "passed" | "rejected" | "infra_unavailable" | "skipped"
        ) || review["deterministic_gate"]["state"] != "passed"
            || review["verifierReceipt"]["verifierRunId"] != verifier
        {
            return Err(Error::Invalid);
        }
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        f.check(&tx)?;
        let (result,version,matter,logical,revision):(String,i64,String,String,i64)=tx.query_row(
          "SELECT t.result_id,t.version,m.matter_id,m.logical_conversation_id,t.review_revision FROM review_leases b
           JOIN matter_results t USING(result_id,review_revision,matter_id)
           JOIN authorized_run_slots a ON a.run_id=t.run_id JOIN matters m ON m.matter_id=t.matter_id
           WHERE b.verifier_id=? AND b.operation_id=? AND b.owner=? AND b.generation=? AND b.lease_until>? AND b.state='leased'
           AND m.scope=? AND a.state='settled' AND t.verification_json->>'revision'=? AND t.finalization_status NOT IN ('unknown','superseded')",
           params![verifier,op.key,f.owner,f.generation,f.now,f.workspace,review["revision"].as_str()],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?))).optional()?.ok_or(Error::Fenced)?;
        let timed_out = review["verifierReceipt"]["error"] == "verifier_timeout";
        if review["semantic_verification"]["state"] != status {
            return Err(Error::Invalid);
        }
        if timed_out && status != "infra_unavailable" {
            return Err(Error::Invalid);
        }
        results::record_review(&tx, &result, version, status, review)?;
        let receipt = json!({"resultId":result,"reviewRevision":revision+1,"verificationStatus":status,"reverified":true,"timedOut":timed_out});
        one(tx.execute("UPDATE review_leases SET state='completed',receipt_json=? WHERE verifier_id=? AND state='leased'",params![receipt.to_string(),verifier])?)?;
        if timed_out {
            let activity = id();
            let at = crate::lease::stamp(f.now).map_err(|_| Error::Invalid)?;
            let payload = json!({"resultId":result,"reviewRevision":revision+1,"error":"verifier_timeout","recommendedNextAction":"reverify_or_confirm_manually"});
            let seq:i64=tx.query_row("UPDATE matters SET activity_seq=activity_seq+1,revision=revision+1,changed_at=? WHERE scope=? AND matter_id=? RETURNING activity_seq",params![f.now,f.workspace,matter],|r|r.get(0))?;
            tx.execute("INSERT INTO matter_activities(activity_id,matter_id,seq,kind,actor_kind,body,payload_json,operation_id,created_at) VALUES(?,?,?,'status_changed','host','verifier_timeout',?,?,?)",params![activity,matter,seq,payload.to_string(),op.key,at])?;
            v10_timeline::enqueue(
                &tx,
                f,
                &logical,
                "activity",
                &activity,
                "notice",
                &json!({"text":"verifier_timeout","matterId":matter,"createdAt":at,"payload":payload}),
            )?;
        }
        f.advance(&tx)?;
        tx.commit()?;
        Ok(receipt)
    }
}

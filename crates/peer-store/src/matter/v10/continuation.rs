//! Waiting is a suspension of one execution, not a successor. Only a
//! completed host episode may park its lease. The answer is claimed by
//! updating the current checkpoint and acknowledging its sequence together.
use super::*;
use crate::matter::{MatterStoreError as E, MatterStoreResult as Stored, MatterWrite};

impl MatterWrite<'_> {
    /// Direct owner/parent answers race the scheduler for the same pending
    /// question. The caller appends its collaboration event in this transaction.
    pub fn answer_parked_question(
        &self,
        matter: &str,
        run: &str,
        event: &str,
        key: &str,
        text: &str,
    ) -> Stored<()> {
        let fence = self.fence.ok_or(E::Unavailable)?;
        if text.trim().is_empty() || text.len() > 16384 {
            return Err(E::Invalid);
        }
        let (epoch,version,seq):(i64,i64,i64)=self.db.query_row(
            "SELECT r.epoch,r.version,q.seq FROM authorized_run_slots r
            JOIN matters m USING(scope,matter_id)
            JOIN worker_mailbox q ON q.run_id=r.run_id AND q.epoch=r.epoch AND q.matter_id=m.matter_id
            JOIN worker_plan_heads h ON h.run_id=r.run_id JOIN worker_checkpoints c ON c.run_id=h.run_id
            JOIN matter_run_leases l ON l.run_id=r.run_id AND l.follow_up_epoch=r.epoch
            WHERE m.scope=? AND m.matter_id=? AND r.run_id=? AND m.status='waiting' AND r.state='waiting'
            AND m.waiting_json->>'run'=r.run_id AND m.waiting_json->>'seq'=CAST(q.seq AS TEXT)
            AND q.kind='question' AND q.state='pending' AND q.payload_json->>'eventId'=? AND q.lease_generation=0
            AND l.state='released' AND l.fencing_token=m.waiting_json->>'releasedToken'
            AND c.version=m.waiting_json->>'checkpointVersion' AND c.resume_json->>'matterWaitEventId'=?",
            params![self.scope,matter,run,event,event],|r| Ok((r.get(0)?,r.get(1)?,r.get(2)?))).optional()?.ok_or(E::OperationConflict)?;
        if self.db.execute("UPDATE worker_mailbox SET state='acked',ack_at=?,version=version+1 WHERE run_id=? AND epoch=? AND seq=? AND state='pending' AND lease_generation=0",params![fence.now,run,epoch,seq])?!=1{return Err(E::OperationConflict)}
        Run {
            matter,
            run,
            epoch,
            version,
        }
        .mail(
            self.db,
            Operation { fence, key },
            "answer",
            Some(seq),
            &json!({"answer":text}),
        )
        .map_err(|_| E::OperationConflict)?;
        Ok(())
    }

    pub fn park_worker_question(
        &self,
        run: &str,
        token: i64,
        checkpoint: &WorkerCheckpoint,
        call: &str,
        body: &Value,
    ) -> Stored<()> {
        let f = self.fence.ok_or(E::Unavailable)?;
        let (matter,epoch,version,session):(String,i64,i64,String)=self.db.query_row(
            "SELECT r.matter_id,r.epoch,r.version,r.session_id FROM authorized_run_slots r
             JOIN worker_plan_heads h USING(run_id) JOIN worker_checkpoints c USING(run_id,plan_id)
             JOIN matter_documents m USING(scope,matter_id)
             WHERE r.scope=? AND r.run_id=? AND h.plan_id=? AND r.state='running' AND m.status='in_progress'
             AND c.version=? AND c.resume_json->>'initialAttemptId'=? AND c.resume_json->>'executionGeneration'=?",
             params![self.scope,run,checkpoint.plan_id,checkpoint.version,checkpoint.resume["initialAttemptId"].as_str(),checkpoint.resume["executionGeneration"].as_str()],
             |r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?)))?;
        if call.is_empty()
            || checkpoint.progress["phase"] != "waiting_agent"
            || checkpoint.progress["runner"]["blockedReason"] != "waiting_parent_agent"
        {
            return Err(E::Invalid);
        }
        let payload = if checkpoint.resume["matterWaitEventId"].is_string() {
            if checkpoint.resume["matterWaitEventId"] != call
                || self
                    .open_worker_question(&matter, &session, epoch as u64)?
                    .as_deref()
                    != Some(call)
            {
                return Err(E::OperationConflict);
            }
            let event = self.matter_event(&matter, call)?.ok_or(E::NotFound)?;
            json!({"eventId":call,"question":event.body})
        } else {
            if checkpoint.resume["agentWaitMessageId"] != call || !body["checkpointRef"].is_string()
            {
                return Err(E::Invalid);
            }
            body.clone()
        };
        self.checkpoint_worker(run, checkpoint)?;
        if self.db.execute("UPDATE matter_run_leases SET state='released',updated_at=? WHERE run_id=? AND matter_id=? AND follow_up_epoch=? AND fencing_token=? AND state='active' AND heartbeat_at_ms+ttl_ms>?",params![f.now.to_string(),run,matter,epoch,token,f.now])?!=1{return Err(E::OperationConflict)}
        let r = Run {
            matter: &matter,
            run,
            epoch,
            version,
        };
        let key = hash(json!([run, epoch, token, call]).to_string().as_bytes());
        let seq = r
            .mail(
                self.db,
                Operation {
                    fence: f,
                    key: &key,
                },
                "question",
                None,
                &payload,
            )
            .map_err(|_| E::OperationConflict)?;
        if self.db.execute("UPDATE matter_runs SET state='waiting',version=version+1 WHERE run_id=? AND state='running' AND version=?",params![run,version])?!=1 ||
           self.db.execute("UPDATE matters SET status='waiting',revision=revision+1,waiting_json=? WHERE scope=? AND matter_id=? AND status='in_progress'",
              params![json!({"run":run,"seq":seq,"releasedToken":token,"checkpointVersion":checkpoint.version+1,"reason":"Worker question","source":{"kind":"worker_coordination","ref":session}}).to_string(),self.scope,matter])?!=1{return Err(E::OperationConflict)}
        let seq = seq.parse::<i64>().map_err(|_| E::Invalid)?;
        let item = hash(json!([run, epoch, seq]).to_string().as_bytes());
        let position: i64 = self.db.query_row(
            "SELECT count(*) FROM worker_mailbox WHERE matter_id=? AND kind!='settled'",
            [&matter],
            |row| row.get(0),
        )?;
        self.activity(&matter,&mut crate::matter::Activity{
            activity_id:id(),seq:0,kind:"worker_coordination".into(),actor_kind:"worker".into(),body:String::new(),
            payload:json!({"itemId":item,"sourceSeq":position.to_string(),"sessionId":session,"runId":run,"followUpEpoch":epoch}),
            operation_id:key,created_at:crate::lease::stamp(f.now).map_err(|_|E::Invalid)?,
        })?;
        Ok(())
    }
}
impl MatterKernelV10 {
    pub fn consume_worker_answer(&mut self, op: Operation, bot: &str, key: &str) -> Result<String> {
        let (run, epoch, seq): (String, i64, i64) = serde_json::from_str(key)?;
        let f = op.fence;
        let (matter,session):(String,String)=self.db.query_row("SELECT r.matter_id,r.session_id FROM authorized_run_slots r JOIN matters m USING(scope,matter_id) WHERE r.scope=? AND m.owner_bot_id=? AND r.run_id=? AND r.epoch=?",params![f.workspace,bot,run,epoch],|r|Ok((r.get(0)?,r.get(1)?))).optional()?.ok_or(Error::Conflict)?;
        self.write_tx(op,"worker_answer_received",Some(&matter),(bot,key),|db|{
            let (text,version,external):(String,i64,bool)=db.query_row("SELECT CASE WHEN EXISTS(SELECT 1 FROM worker_question_gates x JOIN gate_continuation g USING(gate_id)
              WHERE x.run_id=a.run_id AND x.epoch=a.epoch AND x.question_seq=a.reply_to_seq AND x.gate_id=a.payload_json->>'gateId' AND g.state='committed')
              THEN 'Recorded user decision: ' || (a.payload_json->>'answer') ELSE a.payload_json->>'answer' END,c.version,c.resume_json->>'matterWaitEventId' IS NOT NULL
              FROM worker_mailbox a JOIN worker_mailbox q ON q.run_id=a.run_id AND q.epoch=a.epoch AND q.seq=a.reply_to_seq
              JOIN authorized_run_slots r ON r.run_id=a.run_id AND r.epoch=a.epoch AND r.matter_id=a.matter_id
              JOIN matters m ON m.matter_id=r.matter_id JOIN worker_plan_heads h ON h.run_id=r.run_id
              JOIN worker_checkpoints c ON c.run_id=h.run_id JOIN matter_run_leases l ON l.run_id=r.run_id AND l.follow_up_epoch=r.epoch
              WHERE m.scope=? AND m.owner_bot_id=? AND m.matter_id=? AND m.status='waiting' AND r.state='waiting'
              AND a.run_id=? AND a.epoch=? AND a.seq=? AND a.kind='answer' AND a.state='pending' AND a.next_due_at<=?
              AND q.kind='question' AND q.state='acked' AND m.waiting_json->>'run'=r.run_id AND m.waiting_json->>'seq'=CAST(q.seq AS TEXT)
              AND l.state='released' AND l.fencing_token=m.waiting_json->>'releasedToken'
              AND c.version=m.waiting_json->>'checkpointVersion' AND c.progress_json->>'phase'='waiting_agent'",
              params![f.workspace,bot,matter,run,epoch,seq,f.now],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?))).optional()?.ok_or(Error::Conflict)?;
            if text.trim().is_empty() || text.len()>16384{return Err(Error::Invalid)}
            let generation=id();
            let attempt=id();
            one(db.execute("UPDATE worker_checkpoints SET version=version+1,updated_at=?,
              resume_json=json_set(json_remove(resume_json,'$.runtimeAdmission','$.matterWaitEventId','$.agentWaitMessageId','$.activeAttemptId'),
              '$.followUpPrompt',?,'$.executionGeneration',?,'$.initialAttemptId',?,'$.continueWorkerConversation',json(?)),
              progress_json=json_set(progress_json,'$.phase','queued','$.runner',json_object('status','running'),'$.updatedAt',?)
              WHERE run_id=? AND version=?",params![f.now,text,generation,attempt,if external{"false"}else{"true"},crate::lease::stamp(f.now).map_err(|_|Error::Invalid)?,run,version])?)?;
            one(db.execute("UPDATE worker_mailbox SET state='acked',ack_at=?,version=version+1 WHERE run_id=? AND epoch=? AND seq=? AND state='pending'",params![f.now,run,epoch,seq])?)?;
            // Receipt is not proof of resumed execution. Only a subsequent
            // execution lease can advance the run and publish progress.
            one(db.execute("UPDATE matters SET waiting_json=json_set(waiting_json,'$.answerSeq',?,'$.generation',?),revision=revision+1 WHERE matter_id=? AND status='waiting'",params![seq,generation,matter])?)?;
            Ok(json!({"session":session,"answerSeq":seq,"executionGeneration":generation,"nativeAttempt":attempt}).to_string())
        })
    }
}

impl MatterWrite<'_> {
    pub(in crate::matter) fn admit_answered_worker(
        &self,
        matter: &str,
        run: &str,
        epoch: u64,
        now: i64,
    ) -> Stored<()> {
        let (seq,token,generation):(i64,i64,String)=self.db.query_row(
            "SELECT a.seq,l.fencing_token,m.waiting_json->>'generation' FROM authorized_run_slots r
             JOIN matters m USING(scope,matter_id) JOIN worker_plan_heads h USING(run_id)
             JOIN worker_checkpoints c USING(run_id,plan_id) JOIN matter_run_leases l USING(run_id)
             JOIN worker_mailbox a ON a.run_id=r.run_id AND a.epoch=r.epoch AND a.seq=m.waiting_json->>'answerSeq'
             WHERE r.scope=? AND r.matter_id=? AND r.run_id=? AND r.epoch=? AND r.state='waiting'
             AND m.status='waiting' AND m.waiting_json->>'run'=r.run_id AND a.kind='answer' AND a.state='acked'
             AND l.state='released' AND l.follow_up_epoch=r.epoch AND l.fencing_token=m.waiting_json->>'releasedToken'
             AND c.resume_json->>'executionGeneration'=m.waiting_json->>'generation'",
            params![self.scope,matter,run,epoch],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?))).optional()?.ok_or(E::OperationConflict)?;
        let key = hash(json!([run, epoch, seq, generation]).to_string().as_bytes());
        let receipt = json!({"runId":run,"epoch":epoch,"answerSeq":seq,"executionGeneration":generation,"fencingToken":token.checked_add(1).ok_or(E::Invalid)?});
        self.db.execute("INSERT INTO control_operations VALUES(?,'worker-continuation',?,'resume_worker',?,'committed',?,?,?)",
            params![self.scope,key,hash(receipt.to_string().as_bytes()),matter,receipt.to_string(),now])?;
        if self.db.execute("UPDATE matter_runs SET state='running',version=version+1 WHERE run_id=? AND state='waiting'",[run])?!=1 ||
           self.db.execute("UPDATE matters SET status='in_progress',waiting_json=NULL,revision=revision+1 WHERE matter_id=? AND status='waiting'",[matter])?!=1{return Err(E::OperationConflict)}
        Ok(())
    }
}

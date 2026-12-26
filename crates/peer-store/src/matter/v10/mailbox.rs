use super::*;
#[derive(Clone, Copy, Serialize)]
pub struct Run<'a> {
    pub matter: &'a str,
    pub run: &'a str,
    pub epoch: i64,
    pub version: i64,
}
#[derive(Clone, Copy, Serialize)]
pub struct Lease<'a> {
    pub seq: i64,
    pub owner: &'a str,
    pub generation: i64,
    pub version: i64,
}
#[derive(Clone, Copy, Serialize)]
pub enum Retry {
    RevisionRequest,
    HandoffRun,
}
impl Run<'_> {
    pub(super) fn check(self, db: &Connection, w: &str) -> Result<String> {
        db.query_row(
            "SELECT r.state FROM authorized_run_slots r WHERE r.scope=? AND
              r.matter_id=? AND r.run_id=? AND r.epoch=? AND r.version=?",
            params![w, self.matter, self.run, self.epoch, self.version],
            |r| r.get(0),
        )
        .optional()?
        .ok_or(Error::Conflict)
    }
    pub(super) fn mail(
        self,
        db: &Connection,
        op: Operation,
        kind: &str,
        reply: Option<i64>,
        payload: &Value,
    ) -> Result<String> {
        let seq: i64 = db.query_row(
            "SELECT coalesce(max(seq),0)+1 FROM worker_mailbox WHERE run_id=? AND epoch=?",
            params![self.run, self.epoch],
            |r| r.get(0),
        )?;
        let body = payload.to_string();
        db.execute(
            "INSERT INTO
              worker_mailbox(matter_id,run_id,epoch,seq,kind,reply_to_seq,idempotency_key,fingerprint,state,next_due_at,payload_json,created_at)
              VALUES(?,?,?,?,?,?,?,?,'pending',?,?,?)",
            params![
                self.matter,
                self.run,
                self.epoch,
                seq,
                kind,
                reply,
                op.scoped(),
                hash(body.as_bytes()),
                op.fence.now,
                body,
                op.fence.now
            ],
        )?;
        Ok(seq.to_string())
    }
    pub(super) fn ack(self, db: &Connection, now: i64, lease: Lease, kind: &str) -> Result<()> {
        one(db.execute(
            "UPDATE worker_mailbox SET state='acked',ack_at=?,version=version+1 WHERE run_id=? AND epoch=? AND
              seq=? AND kind=? AND state='leased' AND lease_until>? AND lease_owner=? AND lease_generation=? AND
              version=?",
            params![
                now,
                self.run,
                self.epoch,
                lease.seq,
                kind,
                now,
                lease.owner,
                lease.generation,
                lease.version
            ],
        )?)
    }
}
impl MatterKernelV10 {
    /// A Worker may retry the same tool call after the first question moved its
    /// run to waiting. Compare the immutable mail identity before another CAS.
    pub fn worker_mail_receipt(
        &self,
        op: Operation,
        run: Run,
        kind: &str,
        body: &Value,
    ) -> Result<Option<String>> {
        let tx = self.db.unchecked_transaction()?;
        op.fence.check(&tx)?;
        run.check(&tx, op.fence.workspace)?;
        let receipt = tx
            .query_row(
                "SELECT seq, matter_id=? AND run_id=? AND epoch=? AND kind=? AND fingerprint=?
            FROM worker_mailbox WHERE idempotency_key=?",
                params![
                    run.matter,
                    run.run,
                    run.epoch,
                    kind,
                    hash(body.to_string().as_bytes()),
                    op.scoped()
                ],
                |row| Ok((row.get::<_, i64>(0)?, row.get::<_, bool>(1)?)),
            )
            .optional()?;
        match receipt {
            Some((seq, true)) => Ok(Some(seq.to_string())),
            Some((_, false)) => Err(Error::OperationConflict),
            None => Ok(None),
        }
    }

    pub fn post_question(
        &mut self,
        op: Operation,
        r: Run,
        revision: i64,
        body: &Value,
    ) -> Result<String> {
        self.write_tx(op, "question", Some(r.matter), (r, revision, body), |db| {
            if r.check(db, op.fence.workspace)? != "running" {
                return Err(Error::Conflict);
            }
            let seq = r.mail(db, op, "question", None, body)?;
            one(db.execute("UPDATE matter_runs SET state='waiting',version=version+1 WHERE run_id=? AND version=? AND
              state='running'", params![r.run, r.version])?)?;
            one(db.execute(
                "UPDATE matters SET status='waiting',waiting_json=?,revision=revision+1 WHERE matter_id=? AND
                  revision=? AND status='in_progress'",
                params![
                    json!({"run":r.run,"seq":seq}).to_string(),
                    r.matter,
                    revision
                ],
            )?)?;
            Ok(seq)
        })
    }
    pub fn post_answer(
        &mut self,
        op: Operation,
        r: Run,
        lease: Lease,
        body: &Value,
    ) -> Result<String> {
        if lease.owner != op.fence.owner {
            return Err(Error::Fenced);
        }
        self.write_tx(op, "answer", Some(r.matter), (r, lease, body), |db| {
            if r.check(db, op.fence.workspace)? != "waiting" {
                return Err(Error::Conflict);
            }
            r.ack(db, op.fence.now, lease, "question")?;
            r.mail(db, op, "answer", Some(lease.seq), body)
        })
    }
    pub fn post_notice(&mut self, op: Operation, r: Run, body: &Value) -> Result<String> {
        self.write_tx(op, "notice", Some(r.matter), (r, body), |db| {
            r.check(db, op.fence.workspace)?;
            r.mail(db, op, "notice", None, body)
        })
    }
    pub fn claim_due_mail(&mut self, op: Operation, r: Run, until: i64) -> Result<String> {
        self.write_tx(op, "claim", Some(r.matter), (r, until), |db| {
            let f = op.fence;
            r.check(db, f.workspace)?;
            if until <= f.now {
                return Err(Error::Invalid);
            }
            db.query_row(
                "UPDATE worker_mailbox SET
                  state='leased',lease_owner=?1,lease_until=?2,lease_generation=lease_generation+1,version=version+1,attempts=attempts+1
                  WHERE rowid=(SELECT rowid FROM worker_mailbox WHERE state='pending' AND next_due_at<=?3 AND
                  run_id=?4 AND epoch=?5 AND kind!='settled' ORDER BY next_due_at,seq LIMIT 1) AND state='pending'
                  RETURNING json_array(seq,lease_generation,version)",
                params![f.owner, until, f.now, r.run, r.epoch],
                |row| row.get(0),
            )
            .optional()?
            .ok_or(Error::Conflict)
        })
    }
    pub fn reclaim_expired_mail_leases(&mut self, op: Operation, r: Run) -> Result<String> {
        self.write_tx(op, "reclaim", Some(r.matter), r, |db| {
            r.check(db, op.fence.workspace)?;
            Ok(db
                .execute("UPDATE worker_mailbox SET
                  state='pending',lease_generation=lease_generation+1,version=version+1,lease_owner=NULL,lease_until=NULL
                  WHERE state='leased' AND lease_until<=? AND run_id=? AND epoch=?
                    AND (kind!='settled' OR NOT EXISTS(
                      SELECT 1 FROM turn_attempts a JOIN timeline_outbox t
                      ON t.deterministic_message_id=a.input_ref AND t.target_logical_conversation_id=a.logical_conversation_id
                      WHERE t.payload_json->>'surface'='autonomous_wake'
                        AND t.payload_json->>'sourceMailboxRunId'=worker_mailbox.run_id
                        AND t.payload_json->>'sourceMailboxEpoch'=worker_mailbox.epoch
                        AND t.payload_json->>'sourceMailboxSeq'=worker_mailbox.seq
                        AND t.payload_json->>'sourceLeaseGeneration'=worker_mailbox.lease_generation))", params![op.fence.now, r.run, r.epoch])?
                .to_string())
        })
    }
    pub fn evaluate_and_record_autonomous_retry(
        &mut self,
        op: Operation,
        r: Run,
        revision: i64,
        kind: Retry,
        progress: bool,
        stale: bool,
    ) -> Result<String> {
        self.write_tx(
            op,
            "retry",
            Some(r.matter),
            (r, revision, kind, progress, stale),
            |db| {
                let f = op.fence;
                r.check(db, f.workspace)?;
                if stale {
                    return Ok("stale".into());
                }
                let (blocked, l): (bool, String) = db
                    .query_row("SELECT retry_idle>=3 OR retry_total>=6,logical_conversation_id FROM matters WHERE matter_id=? AND
                      revision=? AND status IN ('in_progress','waiting')", params![r.matter, revision], |row| {
                        Ok((row.get(0)?, row.get(1)?))
                    })
                    .optional()?
                    .ok_or(Error::Conflict)?;
                if !blocked {
                    one(db.execute("UPDATE matters SET retry_idle=CASE WHEN ? THEN 0 ELSE retry_idle+1
                      END,retry_total=retry_total+1,revision=revision+1 WHERE matter_id=? AND revision=?", params![progress, r.matter, revision])?)?;
                    return Ok("allowed".into());
                }
                if let Some(gate) = db
                    .query_row("SELECT gate_id FROM decision_gates WHERE matter_id=? AND status='open'", [r.matter], |row| row.get(0))
                    .optional()?
                {
                    return Ok(gate);
                }
                let gate = id();
                db.execute(
                    "INSERT INTO decision_gates VALUES(?,?,?,?,'autonomous_retry_limit','[{\"questionId\":\"continue\",\"prompt\":\"Continue?\",\"options\":[],\"allowFreeText\":true}]','open',NULL,?,?,?,1)",
                    params![gate, f.workspace, r.matter, revision, r.run, f.now, f.now],
                )?;
                let body = json!({"gate":gate,"matterId":r.matter,"createdAt":crate::lease::stamp(f.now).map_err(|_|Error::Invalid)?});
                r.mail(db, op, "escalation", None, &body)?;
                v10_timeline::enqueue(db, f, &l, "gate", &gate, "escalation", &body)?;
                Ok(gate)
            },
        )
    }
    pub fn reset_retry_budget_on_owner_action(
        &mut self,
        op: Operation,
        r: Run,
        revision: i64,
        owner_event: &str,
    ) -> Result<String> {
        self.write_tx(
            op,
            "owner_action",
            Some(r.matter),
            (r, revision, owner_event),
            |db| {
                r.check(db, op.fence.workspace)?;
                one(db.execute("UPDATE matters SET retry_total=0,retry_idle=0,revision=revision+1 WHERE matter_id=? AND
                  revision=? AND EXISTS(SELECT 1 FROM matter_events WHERE matter_id=? AND event_id=? AND
                  author_role='owner')", params![r.matter, revision, r.matter, owner_event])?)?;
                db.execute("INSERT INTO owner_retry_resets VALUES(?,?,?)",params![owner_event,r.matter,revision])?;
                db.execute(
                    "UPDATE decision_gates SET
                      status='answered',answers_json=json_array(?),version=version+1,updated_at=? WHERE matter_id=? AND
                      status='open' AND context_md='autonomous_retry_limit' AND expected_matter_version=?",
                    params![owner_event, op.fence.now, r.matter, revision],
                )?;
                Ok(owner_event.into())
            },
        )
    }
}

impl MatterKernelV10 {
    /// A failed model preparation never impersonates a Worker answer.
    pub fn fail_question_turn(
        &mut self,
        op: Operation,
        r: Run,
        lease: Lease,
        uncertain: bool,
    ) -> Result<String> {
        if lease.owner != op.fence.owner {
            return Err(Error::Fenced);
        }
        self.write_tx(op,"question_turn_failed",Some(r.matter),(r,lease,uncertain),|db|{
            if r.check(db,op.fence.workspace)?!="waiting"{return Err(Error::Conflict)}
            let now=op.fence.now;
            one(db.execute("UPDATE worker_mailbox SET state=CASE WHEN ? THEN 'unknown' WHEN attempts>=3 THEN 'dead_letter' ELSE 'pending' END,
                lease_owner=NULL,lease_until=NULL,version=version+1,lease_generation=lease_generation+1,next_due_at=?
                WHERE run_id=? AND epoch=? AND seq=? AND kind='question' AND state='leased' AND lease_until>?
                AND lease_owner=? AND lease_generation=? AND version=?",
                params![uncertain,now.checked_add(1000).ok_or(Error::Invalid)?,r.run,r.epoch,lease.seq,now,lease.owner,lease.generation,lease.version])?)?;
            Ok(lease.seq.to_string())
        })
    }
}

impl crate::matter::MatterRead<'_> {
    /// Independent workers have no row here. Use the registered owner, never a
    /// plan filename or caller-supplied conversation, to select the reader.
    pub fn coordination_matter(
        &self,
        session: &str,
    ) -> crate::matter::MatterStoreResult<Option<String>> {
        Ok(self
            .db
            .query_row(
                "SELECT matter_id FROM matter_runs WHERE scope=? AND session_id=? LIMIT 1",
                params![self.scope, session],
                |r| r.get(0),
            )
            .optional()?)
    }
    pub fn coordination_count(
        &self,
        bot: &str,
        matter: &str,
        session: Option<&str>,
        epoch: Option<u64>,
    ) -> crate::matter::MatterStoreResult<u64> {
        self.matter_logical_parent(bot, matter)?;
        Ok(self.db.query_row("SELECT count(*) FROM worker_mailbox b JOIN matter_runs r USING(matter_id,run_id,epoch) WHERE r.scope=?1 AND r.matter_id=?2 AND (?3 IS NULL OR r.session_id=?3) AND (?4 IS NULL OR b.epoch=?4) AND b.kind!='settled'",params![self.scope,matter,session,epoch],|r|r.get(0))?)
    }
    pub fn coordination_page(
        &self,
        bot: &str,
        matter: &str,
        session: Option<&str>,
        epoch: Option<u64>,
        before: u64,
        limit: u16,
    ) -> crate::matter::MatterStoreResult<Vec<Value>> {
        self.matter_logical_parent(bot, matter)?;
        let mut q=self.db.prepare("WITH mail AS (
           SELECT row_number() OVER (ORDER BY b.rowid) position,r.session_id,b.* FROM worker_mailbox b JOIN matter_runs r USING(matter_id,run_id,epoch)
           WHERE r.scope=?1 AND r.matter_id=?2 AND (?3 IS NULL OR r.session_id=?3) AND (?4 IS NULL OR b.epoch=?4) AND b.kind!='settled')
           SELECT position,run_id,session_id,epoch,seq,kind,reply_to_seq,created_at,payload_json,state FROM mail WHERE position<?5 ORDER BY position DESC LIMIT ?6")?;
        let rows=q.query_map(params![self.scope,matter,session,epoch,before,limit.min(51)],|r|{
            let raw:String=r.get(8)?;
            Ok(json!({"position":r.get::<_,u64>(0)?,"run":r.get::<_,String>(1)?,"session":r.get::<_,String>(2)?,"epoch":r.get::<_,u64>(3)?,"seq":r.get::<_,i64>(4)?,"kind":r.get::<_,String>(5)?,"reply":r.get::<_,Option<i64>>(6)?,"at":r.get::<_,i64>(7)?,"body":serde_json::from_str::<Value>(&raw).unwrap_or_default(),"state":r.get::<_,String>(9)?}))
        })?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }
}

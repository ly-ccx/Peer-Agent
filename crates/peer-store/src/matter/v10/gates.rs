//! Only an immutable escalation link can route a decision to Worker mail.
use super::*;
use crate::matter::{MatterStoreError as E, MatterStoreResult as Stored, MatterWrite};

#[derive(Clone, Debug, Serialize, serde::Deserialize)]
pub struct GateLease {
    pub gate: String,
    pub gate_version: i64,
    pub worker_question: bool,
    pub run: String,
    pub matter: String,
    pub epoch: i64,
    pub generation: i64,
    pub until: i64,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, serde::Deserialize)]
pub struct HealedWorkerGate {
    pub gate_id: String,
    pub gate_version: i64,
    pub matter_id: String,
    pub run_id: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, serde::Deserialize)]
pub struct StrandedMainBotGate {
    pub gate_id: String,
    pub gate_version: i64,
    pub matter_id: String,
    pub bot_id: String,
    pub logical_conversation_id: String,
    pub questions_json: String,
    pub answers_json: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StrandedGateHealReport {
    pub worker_gates: Vec<HealedWorkerGate>,
    pub main_bot_gates: Vec<StrandedMainBotGate>,
}

pub(super) fn answer(
    db: &Connection,
    f: Fence,
    gate: &str,
    version: i64,
    answers: &Value,
) -> Result<()> {
    f.check(db)?;
    let at = crate::lease::stamp(f.now).map_err(|_| Error::Invalid)?;
    let (matter,run):(String,Option<String>)=db.query_row(
        "UPDATE decision_gates SET status='answered',answers_json=?,updated_at=?,version=version+1
         WHERE scope=? AND gate_id=? AND version=? AND status='open' AND EXISTS(
           SELECT 1 FROM matters m WHERE m.scope=decision_gates.scope AND m.matter_id=decision_gates.matter_id
           AND m.status IN ('pending','in_progress','waiting') AND m.revision=decision_gates.expected_matter_version)
         RETURNING matter_id,created_by_run_id",
        params![answers.to_string(),at,f.workspace,gate,version],|r|Ok((r.get(0)?,r.get(1)?))).optional()?.ok_or(Error::Conflict)?;
    if let Some(q)=db.query_row("SELECT g.questions_json FROM worker_question_gates x JOIN decision_gates g USING(gate_id) WHERE x.gate_id=?",[gate],|r|r.get::<_,String>(0)).optional()?{
        owner_choice(&serde_json::from_str(&q)?,answers)?;
    }
    db.execute(
        "UPDATE matters SET retry_total=0,retry_idle=0 WHERE scope=? AND matter_id=? AND (retry_total>0 OR retry_idle>0)",
        params![f.workspace, matter],
    )?;
    let new_version = version + 1;
    let settled_current_run = match run.as_deref() {
        Some(run_id) => {
            !db.prepare("SELECT 1 FROM current_gate_run WHERE gate_id=?1 AND gate_version=?2 AND run_id=?3")?
                .exists(params![gate, new_version, run_id])?
                && db.prepare("SELECT 1 FROM authorized_run_slots WHERE scope=?1 AND matter_id=?2 AND run_id=?3 AND state='settled'")?
                    .exists(params![f.workspace, matter, run_id])?
        }
        None => false,
    };
    if let Some(run) = run.filter(|_| !settled_current_run) {
        db.execute("INSERT INTO gate_continuation(gate_id,gate_version,matter_id,run_id,state,next_due_at)
            VALUES(?1,?2,?3,?4,CASE WHEN EXISTS(SELECT 1 FROM current_gate_run WHERE gate_id=?1 AND gate_version=?2 AND run_id=?4)
            THEN 'pending' ELSE 'unknown' END,?5)",params![gate,new_version,matter,run,f.now])?;
    } else {
        let l: String = db.query_row(
            "SELECT logical_conversation_id FROM matters WHERE scope=? AND matter_id=?",
            params![f.workspace, matter],
            |r| r.get(0),
        )?;
        v10_timeline::enqueue(
            db,
            f,
            &l,
            "gate",
            gate,
            &format!("answered/v{new_version}"),
            &json!({"gateId":gate,"matterId":matter,"version":new_version,"createdAt":at,"kind":"decision_answered"}),
        )?;
    }
    Ok(())
}
impl MatterWrite<'_> {
    pub fn answer_owner_gate(&self, gate: &str, version: i64, answers: &Value) -> Stored<()> {
        answer(
            self.db,
            self.fence.ok_or(E::Unavailable)?,
            gate,
            version,
            answers,
        )
        .map_err(|e| match e {
            Error::Conflict => E::OperationConflict,
            _ => E::Unavailable,
        })
    }

    pub fn reset_retry_budget(&self, matter: &str) -> Stored<()> {
        self.fence
            .ok_or(E::Unavailable)?
            .check(self.db)
            .map_err(|_| E::Unavailable)?;
        self.db.execute(
            "UPDATE matters SET retry_total=0,retry_idle=0 WHERE scope=? AND matter_id=? AND (retry_total>0 OR retry_idle>0)",
            params![self.scope, matter],
        )?;
        Ok(())
    }
}
impl MatterKernelV10 {
    pub fn claim_gate(
        &mut self,
        op: Operation,
        bot: &str,
        gate: &str,
        until: i64,
    ) -> Result<Option<GateLease>> {
        let f = op.fence;
        if until <= f.now {
            return Err(Error::Invalid);
        }
        let receipt=self.write_tx(op,"claim_gate",None,(bot,gate,until),|db|{
            let row:Option<(String,String,i64)>=db.query_row("SELECT c.matter_id,c.run_id,c.gate_version FROM gate_continuation c JOIN matters m USING(matter_id)
                WHERE m.scope=? AND m.owner_bot_id=? AND c.gate_id=? AND c.state='pending' AND c.next_due_at<=?
                AND NOT EXISTS(SELECT 1 FROM turn_attempts busy WHERE busy.logical_conversation_id=m.logical_conversation_id AND busy.attempt_kind='foreground' AND busy.state='effect_unknown')
                AND NOT EXISTS(SELECT 1 FROM worker_mailbox b WHERE b.matter_id=c.matter_id AND b.kind IN ('question','settled') AND b.state='leased')
                AND NOT EXISTS(SELECT 1 FROM gate_continuation b WHERE b.matter_id=c.matter_id AND b.state='leased')",
                params![f.workspace,bot,gate,f.now],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?))).optional()?;
            let Some((matter,run,gate_version))=row else{return Err(Error::Conflict)};
            let epoch=db.query_row("SELECT r.epoch FROM current_gate_run g JOIN matter_runs r USING(run_id) WHERE g.gate_id=? AND g.gate_version=? AND g.run_id=?",
                params![gate,gate_version,run],|r|r.get::<_,i64>(0)).optional()?;
            let Some(epoch)=epoch else{
                one(db.execute("UPDATE gate_continuation SET state='unknown',version=version+1 WHERE gate_id=? AND gate_version=? AND state='pending'",params![gate,gate_version])?)?;
                return Ok("null".into())
            };
            let generation=db.query_row("UPDATE gate_continuation SET state='leased',lease_generation=lease_generation+1,lease_owner=?,lease_until=?,version=version+1
                WHERE gate_id=? AND gate_version=? AND state='pending' RETURNING lease_generation",params![f.owner,until,gate,gate_version],|r|r.get(0))?;
            let worker_question=db.prepare("SELECT 1 FROM worker_question_gates WHERE gate_id=?")?.exists([gate])?;
            Ok(serde_json::to_string(&GateLease{gate:gate.into(),gate_version,worker_question,run,matter,epoch,generation,until})?)
        })?;
        Ok(serde_json::from_str(&receipt)?)
    }
    pub fn expire_gate(&mut self, op: Operation, gate: &str) -> Result<()> {
        let f = op.fence;
        self.write_tx(op,"expire_gate",None,gate,|db|{
            one(db.execute("UPDATE gate_continuation SET state='unknown',lease_owner=NULL,lease_until=NULL,version=version+1
                WHERE gate_id=? AND state='leased' AND lease_until<=? AND matter_id IN (SELECT matter_id FROM matters WHERE scope=?)",
                params![gate,f.now,f.workspace])?)?;
            Ok(gate.into())
        })?;
        Ok(())
    }
    pub fn release_gate_claim(
        &mut self,
        op: Operation,
        claim: &GateLease,
        backoff_ms: i64,
    ) -> Result<()> {
        let f = op.fence;
        let due = f.now.saturating_add(backoff_ms.max(0));
        self.write_tx(op, "release_gate_claim", None, (claim, backoff_ms), |db| {
            one(db.execute(
                "UPDATE gate_continuation SET state='pending',lease_owner=NULL,lease_until=NULL,
                 lease_generation=CASE WHEN lease_generation>0 THEN lease_generation-1 ELSE 0 END,
                 next_due_at=?,version=version+1
                 WHERE gate_id=? AND gate_version=? AND matter_id=? AND run_id=? AND state='leased'
                   AND lease_generation=? AND lease_owner=? AND lease_until=?
                   AND matter_id IN (SELECT matter_id FROM matters WHERE scope=?)",
                params![
                    due,
                    claim.gate,
                    claim.gate_version,
                    claim.matter,
                    claim.run,
                    claim.generation,
                    f.owner,
                    claim.until,
                    f.workspace
                ],
            )?)?;
            Ok("released".into())
        })?;
        Ok(())
    }
    pub fn fail_gate_turn(
        &mut self,
        op: Operation,
        claim: &GateLease,
        uncertain: bool,
    ) -> Result<String> {
        let f = op.fence;
        self.write_tx(op, "fail_gate_turn", None, (claim, uncertain), |db| {
            let retry = !uncertain && claim.generation < 3;
            let state = if retry { "pending" } else { "unknown" };
            let next_due = if retry {
                f.now
                    .saturating_add(2000_i64.saturating_mul(claim.generation.max(1)))
            } else {
                f.now
            };
            one(db.execute(
                "UPDATE gate_continuation SET state=?,lease_owner=NULL,lease_until=NULL,
                 next_due_at=?,version=version+1
                 WHERE gate_id=? AND gate_version=? AND matter_id=? AND run_id=? AND state='leased'
                   AND lease_generation=? AND lease_owner=? AND lease_until=? AND lease_until>?
                   AND matter_id IN (SELECT matter_id FROM matters WHERE scope=?)",
                params![
                    state,
                    next_due,
                    claim.gate,
                    claim.gate_version,
                    claim.matter,
                    claim.run,
                    claim.generation,
                    f.owner,
                    claim.until,
                    f.now,
                    f.workspace
                ],
            )?)?;
            Ok(if retry {
                "retrying".into()
            } else {
                "pending_reconciliation".into()
            })
        })
    }
    pub fn finish_gate_turn(
        &mut self,
        op: Operation,
        claim: &GateLease,
        reply: Option<&str>,
    ) -> Result<String> {
        let f = op.fence;
        self.write_tx(op,"finish_gate_turn",None,(claim,reply),|db|{
            let l=db.query_row("SELECT logical_conversation_id FROM current_gate_run WHERE scope=? AND gate_id=? AND gate_version=? AND run_id=? AND matter_id=?",
                params![f.workspace,claim.gate,claim.gate_version,claim.run,claim.matter],|r|r.get::<_,String>(0)).optional()?;
            let linked=db.prepare("SELECT 1 FROM worker_question_gates WHERE gate_id=?")?.exists([&claim.gate])?;
            let target=if linked {
                db.query_row("SELECT x.question_seq,r.version,g.questions_json,g.answers_json FROM worker_question_gates x
                    JOIN decision_gates g USING(gate_id,scope,matter_id)
                    JOIN authorized_run_slots r USING(scope,matter_id,run_id,epoch,attempt_no,session_id,brief_revision)
                    JOIN matters m USING(scope,matter_id,brief_revision,logical_conversation_id)
                    JOIN worker_mailbox q ON q.run_id=x.run_id AND q.epoch=x.epoch AND q.seq=x.question_seq
                    WHERE x.gate_id=? AND x.scope=? AND x.run_id=? AND x.epoch=? AND x.matter_id=? AND x.writer_generation<=? AND x.bot_id=m.owner_bot_id
                    AND q.state='acked' AND q.kind='question' AND r.state='waiting' AND m.status='waiting'
                    AND m.waiting_json->>'run'=x.run_id AND CAST(m.waiting_json->>'seq' AS TEXT)=CAST(x.question_seq AS TEXT)
                    AND g.status='answered' AND g.version=? AND g.created_by_run_id=x.run_id
                    AND NOT EXISTS(SELECT 1 FROM worker_mailbox a WHERE a.run_id=x.run_id AND a.epoch=x.epoch AND a.reply_to_seq=x.question_seq AND a.kind='answer')",
                    params![claim.gate,f.workspace,claim.run,claim.epoch,claim.matter,f.generation,claim.gate_version],|r|Ok((r.get::<_,i64>(0)?,r.get::<_,i64>(1)?,r.get::<_,String>(2)?,r.get::<_,String>(3)?))).optional()?
            }else{None};
            let answer=reply.filter(|_|linked==claim.worker_question && (!linked || target.is_some())).filter(|s|!s.trim().is_empty() && s.len()<=16384).zip(l);
            one(db.execute("UPDATE gate_continuation SET state=?,lease_owner=NULL,lease_until=NULL,version=version+1
                WHERE gate_id=? AND gate_version=? AND matter_id=? AND run_id=? AND state='leased' AND lease_generation=? AND lease_owner=?
                  AND lease_until=? AND lease_until>? AND matter_id IN (SELECT matter_id FROM matters WHERE scope=?)",
                params![if answer.is_some(){"committed"}else{"unknown"},claim.gate,claim.gate_version,claim.matter,claim.run,claim.generation,f.owner,claim.until,f.now,f.workspace])?)?;
            let Some((text,l))=answer else{return Ok("pending_reconciliation".into())};
            if let Some((seq,version,questions,answers))=target {
                let choice=owner_choice(&serde_json::from_str(&questions)?,&serde_json::from_str(&answers)?)?;
                return Run{matter:&claim.matter,run:&claim.run,epoch:claim.epoch,version}.mail(db,op,"answer",Some(seq),
                    &json!({"answer":choice,"gateId":claim.gate,"gateVersion":claim.gate_version,"decision":serde_json::from_str::<Value>(&answers)?}))
            }
            let at=crate::lease::stamp(f.now).map_err(|_|Error::Invalid)?;
            v10_timeline::enqueue(db,f,&l,"gate",&claim.gate,&format!("reply/v{}",claim.gate_version),
                &json!({"gateId":claim.gate,"matterId":claim.matter,"text":text,"createdAt":at}))
        })
    }

    pub fn has_effect_unknown_for_matter(&self, workspace: &str, matter_id: &str) -> Result<bool> {
        self.db
            .query_row(
                "SELECT EXISTS(
                   SELECT 1 FROM matter_runs r WHERE r.scope=?1 AND r.matter_id=?2 AND r.state='effect_unknown'
                 ) OR EXISTS(
                   SELECT 1 FROM turn_attempts ta JOIN matters m USING(logical_conversation_id)
                   WHERE m.scope=?1 AND m.matter_id=?2 AND ta.state='effect_unknown'
                 )",
                params![workspace, matter_id],
                |r| r.get(0),
            )
            .map_err(Into::into)
    }

    pub fn read_answered_gate_wake_target(
        &self,
        workspace: &str,
        gate_id: &str,
    ) -> Result<Option<StrandedMainBotGate>> {
        self.db
            .query_row(
                "SELECT g.gate_id,g.version,g.matter_id,m.owner_bot_id,m.logical_conversation_id,
                        g.questions_json,coalesce(g.answers_json,'[]')
                 FROM decision_gates g
                 JOIN matters m ON m.scope=g.scope AND m.matter_id=g.matter_id
                 WHERE g.scope=?1 AND g.gate_id=?2 AND g.status='answered'
                   AND m.status IN ('pending','in_progress','waiting')
                   AND (g.created_by_run_id IS NULL OR EXISTS(
                     SELECT 1 FROM authorized_run_slots r
                     WHERE r.scope=g.scope AND r.matter_id=g.matter_id
                       AND r.run_id=g.created_by_run_id AND r.state='settled'))
                   AND NOT EXISTS(SELECT 1 FROM gate_continuation gc WHERE gc.gate_id=g.gate_id AND gc.gate_version=g.version AND gc.state IN ('pending','leased'))
                   AND NOT EXISTS(SELECT 1 FROM matter_runs er WHERE er.scope=m.scope AND er.matter_id=m.matter_id AND er.state='effect_unknown')
                   AND NOT EXISTS(SELECT 1 FROM turn_attempts ta WHERE ta.logical_conversation_id=m.logical_conversation_id AND ta.state='effect_unknown')",
                params![workspace, gate_id],
                |r| {
                    Ok(StrandedMainBotGate {
                        gate_id: r.get(0)?,
                        gate_version: r.get(1)?,
                        matter_id: r.get(2)?,
                        bot_id: r.get(3)?,
                        logical_conversation_id: r.get(4)?,
                        questions_json: r.get(5)?,
                        answers_json: r.get(6)?,
                    })
                },
            )
            .optional()
            .map_err(Into::into)
    }

    pub fn record_gate_self_heal_receipt(
        &mut self,
        f: Fence,
        matter_id: &str,
        gate_id: &str,
        gate_version: i64,
        method: &str,
        receipt: &Value,
    ) -> Result<bool> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        f.check(&tx)?;
        let op_id = format!("gate-self-heal:{gate_id}:{gate_version}");
        let exists = tx
            .prepare("SELECT 1 FROM control_operations WHERE scope=? AND principal='gate-self-heal' AND operation_id=?")?
            .exists(params![f.workspace, op_id])?;
        if exists {
            tx.commit()?;
            return Ok(false);
        }
        let body = receipt.to_string();
        tx.execute(
            "INSERT INTO control_operations(scope,principal,operation_id,method,fingerprint,state,subject_id,receipt_json,updated_at_ms)
             VALUES(?,'gate-self-heal',?,?,?,'committed',?,?,?)",
            params![
                f.workspace,
                op_id,
                method,
                hash(body.as_bytes()),
                matter_id,
                body,
                f.now
            ],
        )?;
        tx.commit()?;
        Ok(true)
    }

    /// Startup-only once-per-gate self-heal for previously answered Decision Gates
    /// stranded in `waiting` (e.g. poisoned by an earlier `writer_generation`
    /// mismatch across upgrade/restart, or answered after the worker settled).
    /// Never runs on the 60s idle heartbeat and never touches `effect_unknown`.
    pub fn heal_stranded_answered_gates(&mut self, f: Fence) -> Result<StrandedGateHealReport> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        f.check(&tx)?;
        let mut report = StrandedGateHealReport::default();

        // Branch 1D-Worker: parked worker whose escalated gate was answered,
        // no answer mail was ever written, and gate_continuation is missing or 'unknown'.
        let worker_rows: Vec<(String, i64, String, String)> = {
            let mut stmt = tx.prepare(
                "SELECT g.gate_id,g.version,g.matter_id,x.run_id
                 FROM worker_question_gates x
                 JOIN decision_gates g USING(gate_id,scope,matter_id)
                 JOIN authorized_run_slots r USING(scope,matter_id,run_id,epoch,attempt_no,session_id,brief_revision)
                 JOIN matters m USING(scope,matter_id,brief_revision,logical_conversation_id)
                 JOIN worker_mailbox q ON q.run_id=x.run_id AND q.epoch=x.epoch AND q.seq=x.question_seq
                 JOIN matter_run_leases l ON l.run_id=r.run_id AND l.follow_up_epoch=r.epoch
                 JOIN worker_plan_heads h ON h.run_id=r.run_id
                 JOIN worker_checkpoints c ON c.run_id=h.run_id AND c.plan_id=h.plan_id
                 WHERE x.scope=?1 AND x.writer_generation<=?2 AND x.bot_id=m.owner_bot_id
                   AND g.status='answered' AND g.created_by_run_id=x.run_id
                   AND m.status='waiting' AND r.state='waiting'
                   AND q.kind='question' AND q.state='acked'
                   AND m.waiting_json->>'run'=x.run_id
                   AND CAST(m.waiting_json->>'seq' AS TEXT)=CAST(x.question_seq AS TEXT)
                   AND m.waiting_json->>'answerSeq' IS NULL
                   AND l.state='released' AND l.fencing_token=m.waiting_json->>'releasedToken'
                   AND c.version=m.waiting_json->>'checkpointVersion'
                   AND c.progress_json->>'phase'='waiting_agent'
                   AND NOT EXISTS(SELECT 1 FROM decision_gates og WHERE og.scope=m.scope AND og.matter_id=m.matter_id AND og.status='open')
                   AND NOT EXISTS(SELECT 1 FROM matter_runs er WHERE er.scope=m.scope AND er.matter_id=m.matter_id AND er.state='effect_unknown')
                   AND NOT EXISTS(SELECT 1 FROM turn_attempts ta WHERE ta.logical_conversation_id=m.logical_conversation_id AND ta.state='effect_unknown')
                   AND NOT EXISTS(SELECT 1 FROM worker_mailbox b WHERE b.matter_id=m.matter_id AND (
                     b.state IN ('leased','unknown')
                     OR (b.run_id=x.run_id AND b.epoch=x.epoch AND b.kind='answer' AND b.reply_to_seq=x.question_seq)))
                   AND NOT EXISTS(SELECT 1 FROM worker_fences wf WHERE wf.scope=m.scope AND wf.session_id=r.session_id AND wf.follow_up_epoch=r.epoch AND (wf.fenced=1 OR wf.disposition!='stopped'))
                   AND NOT EXISTS(SELECT 1 FROM control_operations co WHERE co.scope=m.scope AND co.subject_id IN (m.matter_id,r.run_id,r.session_id) AND co.state IN ('pending','unknown'))
                   AND NOT EXISTS(SELECT 1 FROM dispatch_preparations dp WHERE dp.scope=m.scope AND dp.matter_id=m.matter_id AND dp.state='unknown')
                   AND NOT EXISTS(SELECT 1 FROM gate_continuation gc WHERE gc.matter_id=m.matter_id AND gc.state IN ('pending','leased'))
                   AND NOT EXISTS(SELECT 1 FROM control_operations h_op WHERE h_op.scope=m.scope AND h_op.principal='gate-self-heal' AND h_op.operation_id=('gate-self-heal:' || g.gate_id || ':' || g.version))",
            )?;
            stmt.query_map(params![f.workspace, f.generation], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?
        };

        for (gate_id, gate_version, matter_id, run_id) in worker_rows {
            let op_id = format!("gate-self-heal:{gate_id}:{gate_version}");
            let receipt = json!({
                "kind": "worker_question_gate",
                "gateId": gate_id,
                "gateVersion": gate_version,
                "matterId": matter_id,
                "runId": run_id,
            })
            .to_string();
            tx.execute(
                "INSERT INTO control_operations(scope,principal,operation_id,method,fingerprint,state,subject_id,receipt_json,updated_at_ms)
                 VALUES(?,'gate-self-heal',?,'heal_worker_gate',?,'committed',?,?,?)",
                params![
                    f.workspace,
                    op_id,
                    hash(receipt.as_bytes()),
                    matter_id,
                    receipt,
                    f.now
                ],
            )?;
            tx.execute(
                "INSERT INTO gate_continuation(gate_id,gate_version,matter_id,run_id,state,next_due_at)
                 VALUES(?1,?2,?3,?4,'pending',?5)
                 ON CONFLICT(gate_id,gate_version) DO UPDATE SET
                   state='pending',next_due_at=excluded.next_due_at,
                   lease_owner=NULL,lease_until=NULL,lease_generation=0,version=version+1
                 WHERE state='unknown'",
                params![gate_id, gate_version, matter_id, run_id, f.now],
            )?;
            report.worker_gates.push(HealedWorkerGate {
                gate_id,
                gate_version,
                matter_id,
                run_id,
            });
        }

        // Branch 1D-MainBot: matter waiting with latest gate answered and no live run.
        let main_bot_rows: Vec<StrandedMainBotGate> = {
            let mut stmt = tx.prepare(
                "SELECT g.gate_id,g.version,g.matter_id,m.owner_bot_id,m.logical_conversation_id,
                        g.questions_json,coalesce(g.answers_json,'[]')
                 FROM matters m
                 JOIN decision_gates g ON g.scope=m.scope AND g.matter_id=m.matter_id
                 WHERE m.scope=?1 AND m.status='waiting'
                   AND g.status='answered'
                   AND g.gate_id=(
                     SELECT g2.gate_id FROM decision_gates g2
                     WHERE g2.scope=m.scope AND g2.matter_id=m.matter_id
                     ORDER BY g2.updated_at DESC, g2.version DESC, g2.gate_id DESC LIMIT 1)
                   AND (
                     (g.created_by_run_id IS NULL AND (m.active_run_id IS NULL OR EXISTS(
                       SELECT 1 FROM matter_runs r WHERE r.run_id=m.active_run_id AND r.state='settled')))
                     OR (g.created_by_run_id IS NOT NULL AND m.active_run_id=g.created_by_run_id AND EXISTS(
                       SELECT 1 FROM authorized_run_slots r WHERE r.scope=m.scope AND r.matter_id=m.matter_id AND r.run_id=g.created_by_run_id AND r.state='settled'))
                   )
                   AND NOT EXISTS(SELECT 1 FROM decision_gates og WHERE og.scope=m.scope AND og.matter_id=m.matter_id AND og.status='open')
                   AND NOT EXISTS(SELECT 1 FROM matter_runs ar WHERE ar.scope=m.scope AND ar.matter_id=m.matter_id AND ar.state IN ('reserved','running','waiting','stopping','effect_unknown'))
                   AND NOT EXISTS(SELECT 1 FROM turn_attempts ta WHERE ta.logical_conversation_id=m.logical_conversation_id AND ta.state='effect_unknown')
                   AND NOT EXISTS(SELECT 1 FROM worker_mailbox b WHERE b.matter_id=m.matter_id AND b.state IN ('leased','unknown'))
                   AND NOT EXISTS(SELECT 1 FROM gate_continuation gc WHERE gc.matter_id=m.matter_id AND gc.state IN ('pending','leased'))
                   AND NOT EXISTS(SELECT 1 FROM control_operations co WHERE co.scope=m.scope AND co.subject_id=m.matter_id AND co.state IN ('pending','unknown'))
                   AND NOT EXISTS(SELECT 1 FROM dispatch_preparations dp WHERE dp.scope=m.scope AND dp.matter_id=m.matter_id AND dp.state='unknown')
                   AND NOT EXISTS(SELECT 1 FROM turn_attempts prev WHERE prev.logical_conversation_id=m.logical_conversation_id AND prev.input_id=('gate-resume:' || g.gate_id || ':v' || g.version))
                   AND NOT EXISTS(SELECT 1 FROM control_operations h_op WHERE h_op.scope=m.scope AND h_op.principal='gate-self-heal' AND h_op.operation_id=('gate-self-heal:' || g.gate_id || ':' || g.version))",
            )?;
            stmt.query_map(params![f.workspace], |r| {
                Ok(StrandedMainBotGate {
                    gate_id: r.get(0)?,
                    gate_version: r.get(1)?,
                    matter_id: r.get(2)?,
                    bot_id: r.get(3)?,
                    logical_conversation_id: r.get(4)?,
                    questions_json: r.get(5)?,
                    answers_json: r.get(6)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?
        };
        report.main_bot_gates = main_bot_rows;
        tx.commit()?;
        Ok(report)
    }
}

impl MatterKernelV10 {
    /// Consume the question lease without inventing a Worker answer. The
    /// immutable link and the unique answer index form the continuation receipt.
    pub fn escalate_question(
        &mut self,
        op: Operation,
        r: Run,
        lease: Lease,
        bot: &str,
        questions: &Value,
    ) -> Result<String> {
        let f = op.fence;
        if f.owner != lease.owner
            || questions.as_array().is_none_or(|v| v.len() != 1)
            || questions.to_string().len() > 16384
        {
            return Err(Error::Invalid);
        }
        self.write_tx(op,"emit_decision_gate",Some(r.matter),(r,lease,bot,questions),|db|{
            if r.check(db,f.workspace)?!="waiting"{return Err(Error::Conflict)}
            r.ack(db,f.now,lease,"question")?;
            let gate=id();
            let at=crate::lease::stamp(f.now).map_err(|_|Error::Invalid)?;
            let (revision,l):(i64,String)=db.query_row("UPDATE matters SET revision=revision+1,activity_seq=activity_seq+1,changed_at=?,
                brief_json=json_set(brief_json,'$.needsYou',json('true'),'$.openGateId',?)
                WHERE scope=? AND owner_bot_id=? AND matter_id=? AND status='waiting'
                AND waiting_json->>'run'=? AND CAST(waiting_json->>'seq' AS TEXT)=CAST(? AS TEXT)
                AND NOT EXISTS(SELECT 1 FROM worker_mailbox WHERE run_id=? AND epoch=? AND reply_to_seq=? AND kind='answer')
                RETURNING revision,logical_conversation_id",params![f.now,gate,f.workspace,bot,r.matter,r.run,lease.seq,r.run,r.epoch,lease.seq],|row|Ok((row.get(0)?,row.get(1)?))).optional()?.ok_or(Error::Conflict)?;
            db.execute("INSERT INTO decision_gates VALUES(?,?,?,?,'',?,'open',NULL,?,?,?,1)",params![gate,f.workspace,r.matter,revision,questions.to_string(),r.run,at,at])?;
            one(db.execute("INSERT INTO worker_question_gates SELECT ?,scope,?,?,matter_id,brief_revision,run_id,session_id,epoch,attempt_no,?,?
              FROM authorized_run_slots WHERE scope=? AND matter_id=? AND run_id=? AND epoch=? AND version=? AND state='waiting'",
              params![gate,bot,l,lease.seq,f.generation,f.workspace,r.matter,r.run,r.epoch,r.version])?)?;
            let payload=json!({"gateId":gate,"matterId":r.matter,"questions":questions,"createdAt":at,"kind":"decision_asked","expectedMatterVersion":revision,"version":1});
            db.execute("INSERT INTO matter_activities(activity_id,matter_id,seq,kind,actor_kind,body,payload_json,operation_id,created_at)
              SELECT ?,matter_id,activity_seq,'decision_asked','main_bot','',?,?,? FROM matters WHERE matter_id=?",
              params![id(),json!({"gateId":gate}).to_string(),op.key,at,r.matter])?;
            v10_timeline::enqueue(db,f,&l,"gate",&gate,"question",&payload)?;
            Ok(gate)
        })
    }
}

fn owner_choice(questions: &Value, answers: &Value) -> Result<String> {
    let q = &questions[0];
    let a = &answers[0];
    if answers.as_array().is_none_or(|v| v.len() != 1)
        || a.as_object().is_none_or(|o| o.len() != 2)
        || !q["questionId"].is_string()
        || a["questionId"] != q["questionId"]
    {
        return Err(Error::Invalid);
    }
    let choice = match (a["optionId"].as_str(), a["text"].as_str()) {
        (Some(id), None) => q["options"]
            .as_array()
            .and_then(|opts| opts.iter().find(|v| v["id"] == id))
            .and_then(|o| o["label"].as_str()),
        (None, Some(text)) if q["allowFreeText"] == true => Some(text),
        _ => None,
    };
    choice
        .filter(|v| !v.trim().is_empty() && v.len() <= 2048)
        .map(|v| v.trim().to_owned())
        .ok_or(Error::Invalid)
}

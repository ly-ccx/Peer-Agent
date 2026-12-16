//! An external runner may have tools outside the host's observation. Its event
//! count and even a protocol terminal frame cannot certify the absence of writes.
use super::*;
use peer_protocol::projection::{CauseCode, FailureFacts, FailureStage, FailureSubjectV1};

#[derive(Clone, Copy)]
pub enum ExternalExit {
    RejectedBeforeLaunch,
    Stopped,
    Unconfirmed,
}

fn external(db: &Connection, c: ForegroundExecution) -> Result<()> {
    c.check(db, false)?;
    if !db.prepare("SELECT 1 FROM turn_attempts a JOIN input_admissions i USING(logical_conversation_id,input_id)
        WHERE a.attempt_id=? AND a.attempt_kind='foreground' AND i.binding_json->>'$.binding.kind' IN ('codex','claude_code','acp')
        AND i.binding_json->>'$.binding.kind'=i.binding_json->>'$.locked.kind'")?.exists([c.attempt])? {return Err(Error::Fenced)}
    Ok(())
}

impl MatterKernelV10 {
    /// A replacement ACP connection may only be established before the
    /// first user intake, dispatch or tool state for this model turn.
    pub fn acp_before_intake(&self, c: ForegroundExecution) -> Result<()> {
        let tx = self.db.unchecked_transaction()?;
        c.check(&tx, false)?;
        let (raw,digest):(String,String)=tx.query_row("SELECT record_json,digest FROM foreground_execution_records WHERE attempt_id=?1 AND turn_id=?2 AND logical_conversation_id=?3 AND generation=?4 AND record_id='launch:'||turn_id
          AND NOT EXISTS(SELECT 1 FROM foreground_execution_records WHERE attempt_id=?1 AND record_id!='launch:'||?2)
          AND NOT EXISTS(SELECT 1 FROM foreground_execution_state WHERE attempt_id=?1)
          AND EXISTS(SELECT 1 FROM turn_attempts a JOIN input_admissions i USING(logical_conversation_id,input_id) WHERE a.attempt_id=?1 AND i.original_attempt_id=?1 AND i.binding_json->>'$.binding.kind'='acp')",
            params![c.attempt,c.turn,c.logical,c.generation],|r|Ok((r.get(0)?,r.get(1)?)))?;
        if hash(raw.as_bytes()) != digest
            || serde_json::from_str::<Value>(&raw)?["externalLaunchAuthorized"] != true
        {
            return Err(Error::Fenced);
        }
        Ok(())
    }

    /// Must precede the first opportunity to start a gateway, driver or MCP host.
    pub fn authorize_external_launch(&mut self, c: ForegroundExecution) -> Result<()> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        external(&tx, c)?;
        let id = format!("launch:{}", c.turn);
        let record=json!({"id":id,"kind":"execution_progress","turnId":c.turn,"externalLaunchAuthorized":true}).to_string();
        one(tx.execute("INSERT INTO foreground_execution_records VALUES(?,?,?,?,?,?,?,'[]') ON CONFLICT DO NOTHING",
            params![c.logical,c.generation,c.attempt,c.turn,id,hash(record.as_bytes()),record])?)?;
        tx.commit()?;
        Ok(())
    }

    /// Rejection and authorization serialize on the same running lease. In
    /// particular a lost callback after launch can never turn into a refusal.
    pub fn end_external_foreground(
        &mut self,
        c: ForegroundExecution,
        end: ExternalExit,
    ) -> Result<()> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        external(&tx, c)?;
        let pristine = !tx
            .prepare(
                "SELECT 1 FROM foreground_execution_records WHERE attempt_id=?1
            UNION ALL SELECT 1 FROM foreground_execution_state WHERE attempt_id=?1",
            )?
            .exists([c.attempt])?;
        let mut diagnostic = Value::Null;
        let state = match end {
            ExternalExit::RejectedBeforeLaunch if pristine => {
                let failure =
                    FailureFacts::new(FailureStage::Admission, CauseCode::AdmissionDenied)
                        .bind(
                            FailureSubjectV1::Attempt {
                                attempt_id: c.attempt.to_owned(),
                            },
                            None,
                            false,
                            true,
                        )
                        .map_err(|_| Error::Invalid)?;
                diagnostic = serde_json::to_value(failure)?;
                v10_timeline::enqueue(
                    &tx,
                    c.fence,
                    c.logical,
                    "attempt",
                    c.attempt,
                    "failure",
                    &diagnostic,
                )?;
                "failed"
            }
            ExternalExit::Stopped if pristine => "cancelled",
            _ => "effect_unknown",
        };
        if pristine && state != "effect_unknown" {
            let record=json!({"id":c.turn,"kind":"agent_turn","turnKind":"user","turnId":c.turn,
                "meta":{"externalPreflight":state,"dispatched":false,"userStopped":state=="cancelled"}}).to_string();
            one(tx.execute(
                "INSERT INTO foreground_execution_records VALUES(?,?,?,?,?,?,?,'[]')",
                params![
                    c.logical,
                    c.generation,
                    c.attempt,
                    c.turn,
                    c.turn,
                    hash(record.as_bytes()),
                    record
                ],
            )?)?;
        }
        one(tx.execute("UPDATE turn_attempts SET state=?,retryable=0,version=version+1,updated_at=?,lease_owner=NULL,lease_until=NULL,
            failure_stage=?,failure_cause_code=?,user_safe_message=?,diagnostic_json=? WHERE state='running' AND attempt_id=? AND timeline_message_id IS NULL",
            params![state,c.fence.now,diagnostic["failureStage"].as_str(),diagnostic["causeCode"].as_str(),diagnostic["userSafeMessage"].as_str(),(!diagnostic.is_null()).then(||diagnostic.to_string()),c.attempt])?)?;
        if state == "effect_unknown" {
            tx.execute("UPDATE foreground_execution_state SET phase='unknown',revision=revision+1 WHERE attempt_id=? AND phase='running'",[c.attempt])?;
        }
        tx.commit()?;
        Ok(())
    }
}

/// A confirmed permission refusal does not prove the absence of external writes.
/// The foreground stays unknown. Only independently rooted Classic events may
/// use the now-closed execution slot, after the host verifies their source.
pub(super) fn check_inbox(
    tx: &Connection,
    f: Fence,
    bot: &str,
    l: &str,
    generation: i64,
    independent: impl Fn(&InputAdmission, i64) -> bool,
) -> Result<()> {
    let mut q = tx.prepare(
        "SELECT a.attempt_id,a.model_turn_id,a.created_at,i.binding_json,a.lease_generation
        FROM turn_attempts a LEFT JOIN input_admissions i USING(logical_conversation_id,input_id)
        WHERE a.logical_conversation_id=? AND a.state='effect_unknown'",
    )?;
    let mut rows = q.query([l])?;
    while let Some(row) = rows.next()? {
        let attempt: String = row.get(0)?;
        let turn = row.get::<_, Option<String>>(1)?.ok_or(Error::Conflict)?;
        let a: InputAdmission =
            serde_json::from_str(&row.get::<_, Option<String>>(3)?.ok_or(Error::Conflict)?)?;
        if a.generation!=generation || a.bot!=bot || a.binding.kind!=peer_protocol::runtime_harness::RuntimeKind::Acp
          || a.locked.kind!=a.binding.kind || !tx.prepare("SELECT 1 FROM turn_attempts a
          JOIN timeline_outbox o ON o.target_logical_conversation_id=a.logical_conversation_id AND o.deterministic_message_id=a.input_ref
          WHERE a.attempt_id=?1 AND a.attempt_kind='foreground' AND a.timeline_message_id IS NULL AND a.lease_owner IS NULL
          AND o.entity_kind='input' AND o.purpose='input' AND json_type(o.payload_json,'$.matterId') IS NULL
          AND NOT EXISTS(SELECT 1 FROM control_operations WHERE scope=?2 AND state!='committed')
          AND NOT EXISTS(SELECT 1 FROM foreground_children WHERE attempt_id=?1)
          AND NOT EXISTS(SELECT 1 FROM foreground_approvals WHERE attempt_id=?1 AND phase!='closed')
          AND NOT EXISTS(SELECT 1 FROM external_protocol_approvals WHERE attempt_id=?1 AND phase!='closed')
          AND NOT EXISTS(SELECT 1 FROM secondary_read_approvals WHERE attempt_id=?1 AND phase!='closed')
          AND NOT EXISTS(SELECT 1 FROM foreground_execution_state WHERE attempt_id=?1 AND phase!='closed')")?
            .exists(params![attempt,f.workspace])? {return Err(Error::Conflict)}
        let c = ForegroundExecution {
            fence: f,
            bot,
            logical: l,
            generation,
            attempt: &attempt,
            turn: &turn,
            lease_generation: row.get(4)?,
        };
        if !foreground_state::stopped(tx, c)?
            || MatterKernelV10::external_session_proof(tx, c, &attempt, &turn, &a)?.is_none()
        {
            return Err(Error::Conflict);
        }
        let record = |id: &str| -> Result<Value> {
            let (raw,digest):(String,String)=tx.query_row("SELECT record_json,digest FROM foreground_execution_records WHERE logical_conversation_id=? AND generation=? AND attempt_id=? AND turn_id=? AND record_id=? AND record_json IS NOT NULL",params![l,generation,attempt,turn,id],|r|Ok((r.get(0)?,r.get(1)?))).optional()?.ok_or(Error::Conflict)?;
            if hash(raw.as_bytes()) != digest {
                return Err(Error::DigestConflict);
            }
            let v: Value = serde_json::from_str(&raw)?;
            if v["turnId"] != turn || v["id"] != id {
                return Err(Error::Conflict);
            }
            Ok(v)
        };
        let closure = record(&format!("acp-closed:{turn}"))?;
        let terminal = record(&turn)?;
        if record(&format!("launch:{turn}"))?["externalLaunchAuthorized"] != true
            || closure["processStopped"] != true
            || closure["transportClosed"] != true
            || closure["denial"]["denialReasonCode"] != "managed_worktree_write_denied"
            || terminal["kind"] != "agent_turn"
            || terminal["turnKind"] != "user"
            || terminal["meta"]["diagnostic"] != closure["denial"]
            || terminal["meta"]["externalFailureCode"] != "acp_permission_interrupted"
            || !independent(&a, row.get(2)?)
        {
            return Err(Error::Conflict);
        }
    }
    Ok(())
}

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

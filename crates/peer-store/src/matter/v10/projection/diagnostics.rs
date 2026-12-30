//! Only the rejection classification and attempt ID leave the erasure-fenced
//! snapshot. Never project a tool command, file name, private output or receipt.
use super::*;
use peer_protocol::projection::{CauseCode, FailureStage, FailureSubjectV1, FailureV1};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConfirmedRejection {
    ReasoningEffort,
    AcpCommand,
    AcpTool,
}

fn candidate(a: &AttemptRecord) -> Option<ConfirmedRejection> {
    if a.state != "failed" || a.timeline_message_id.is_some() || a.input_ref.starts_with("archive:")
    {
        return None;
    }
    match (
        a.failure_stage.as_deref()?,
        a.failure_cause_code.as_deref()?,
    ) {
        ("model_load", "UNKNOWN") => Some(ConfirmedRejection::ReasoningEffort),
        ("acp_turn", "ENGINE_ERROR") => Some(ConfirmedRejection::AcpCommand),
        _ => None,
    }
}

fn confirmed_denial(a: &AttemptRecord, receipt: &Value, end: &Value) -> bool {
    let denial = &receipt["denial"];
    let meta = &end["meta"];
    let interruption = &meta["externalInterruption"];
    let Some(failure) = a
        .diagnostic_json
        .as_deref()
        .and_then(|raw| serde_json::from_str::<FailureV1>(raw).ok())
    else {
        return false;
    };
    let Ok(interrupted) = serde_json::from_value::<FailureV1>(interruption["failure"].clone())
    else {
        return false;
    };
    let f = failure.fields();
    let mut original = interrupted.fields().clone();
    // Older settlements changed only the retry flag after the driver stopped.
    // It is not proof that the engine never received the request.
    original.retryable = f.retryable;
    original == *f
        && f.failure_stage == FailureStage::AcpTurn
        && f.cause_code == CauseCode::EngineError
        && f.stop_confirmed == Some(true)
        && matches!(&f.subject, FailureSubjectV1::Attempt{attempt_id} if attempt_id == &a.attempt_id)
        && receipt["processStopped"] == true
        && receipt["transportClosed"] == true
        && meta["diagnostic"] == *denial
        && meta["externalFailureCode"] == "acp_permission_interrupted"
        && interruption["engine"] == "acp"
        && interruption["stopConfirmed"] == true
        && end["turnKind"] == "user"
}

/// Use the same signed-off terminal records for the offer, the conditional
/// write and the new attempt's preflight. A superseded row is relevant only
/// when rechecking its own already-created child.
pub(in crate::matter::v10) fn stopped_command(
    db: &Connection,
    parent: &str,
    child: Option<&str>,
) -> Result<bool> {
    let (attempt, bot) = db.query_row(
        "SELECT a.*, l.bot_id FROM turn_attempts a
         JOIN logical_conversations l USING(logical_conversation_id)
         WHERE a.attempt_id=? AND a.attempt_kind='foreground'",
        [parent],
        |r| Ok((AttemptRecord::read(r)?, r.get::<_, String>("bot_id")?)),
    )?;
    Ok(confirmed(
        db,
        std::slice::from_ref(&attempt),
        &attempt.logical_conversation_id,
        &bot,
        child,
    )?
    .get(parent)
        == Some(&ConfirmedRejection::AcpCommand))
}

pub(super) fn confirmed_rejections(
    tx: &Connection,
    attempts: &[AttemptRecord],
    logical: &str,
    bot: &str,
) -> Result<BTreeMap<String, ConfirmedRejection>> {
    confirmed(tx, attempts, logical, bot, None)
}

fn confirmed(
    tx: &Connection,
    attempts: &[AttemptRecord],
    logical: &str,
    bot: &str,
    child: Option<&str>,
) -> Result<BTreeMap<String, ConfirmedRejection>> {
    let mut confirmed = BTreeMap::new();
    let mut candidates = attempts
        .iter()
        .filter(|a| {
            a.superseded_by_attempt_id
                .as_deref()
                .is_none_or(|next| Some(next) == child)
        })
        .filter_map(|a| {
            let turn = a.model_turn_id.as_deref().filter(|s| !s.is_empty())?;
            Some((a, turn, candidate(a)?))
        })
        .peekable();
    if candidates.peek().is_none() {
        return Ok(confirmed);
    }
    let mut query = tx.prepare(
        "SELECT r.record_json, r.digest, t.record_json, t.digest
         FROM input_admissions i
         JOIN foreground_execution_records r USING(logical_conversation_id, generation)
         JOIN foreground_execution_records t USING(logical_conversation_id, generation, attempt_id, turn_id)
         WHERE i.logical_conversation_id=?1 AND i.input_id=?2 AND i.input_ref=?3
           AND i.binding_json->>'bot'=?4
           AND r.attempt_id=?5 AND r.turn_id=?6 AND r.record_id=?7
           AND t.record_id=?6 AND r.record_json IS NOT NULL AND t.record_json IS NOT NULL
           AND NOT EXISTS(SELECT 1 FROM effect_proofs WHERE attempt_id=?5)
           AND (NOT ?8 OR (
                i.binding_json->>'$.binding.kind'='acp' AND i.binding_json->>'$.locked.kind'='acp'
                AND EXISTS(SELECT 1 FROM foreground_execution_state s
                    WHERE s.logical_conversation_id=i.logical_conversation_id AND s.generation=i.generation
                    AND s.attempt_id=?5 AND s.turn_id=?6 AND s.phase='closed')))",
    )?;
    for (a, turn, mut rejection) in candidates {
        let receipt_id = match rejection {
            ConfirmedRejection::ReasoningEffort => format!("provider-failure-{turn}"),
            ConfirmedRejection::AcpCommand | ConfirmedRejection::AcpTool => {
                format!("acp-closed:{turn}")
            }
        };
        let matched = query
            .query_row(
                params![
                    logical,
                    a.input_id,
                    a.input_ref,
                    bot,
                    a.attempt_id,
                    turn,
                    receipt_id,
                    rejection == ConfirmedRejection::AcpCommand
                ],
                |row| {
                    let verified = |index| -> rusqlite::Result<Option<Value>> {
                        let raw: String = row.get(index)?;
                        let digest: String = row.get(index + 1)?;
                        if hash(raw.as_bytes()) != digest {
                            return Ok(None);
                        }
                        Ok(serde_json::from_str(&raw).ok())
                    };
                    let (Some(receipt), Some(end)) = (verified(0)?, verified(2)?) else {
                        return Ok(false);
                    };
                    let d = &receipt["diagnostic"];
                    Ok(receipt["kind"] == "execution_progress"
                        && receipt["id"] == receipt_id
                        && receipt["turnId"] == turn
                        && end["kind"] == "agent_turn"
                        && end["id"] == turn
                        && end["turnId"] == turn
                        && end["role"] == "assistant"
                        && end["content"] == ""
                        && match rejection {
                            ConfirmedRejection::ReasoningEffort => {
                                d["errorCode"] == "model_http_rejected"
                                    && d["httpStatus"] == 400
                                    && d["providerCode"] == "invalid_request_error"
                                    && d["providerParam"] == "reasoning.effort"
                                    && end["meta"]["modelRejected"] == true
                                    && end["rounds"].as_array().is_some_and(Vec::is_empty)
                            }
                            ConfirmedRejection::AcpCommand | ConfirmedRejection::AcpTool => {
                                let denial = &receipt["denial"];
                                if !confirmed_denial(a, &receipt, &end) {
                                    false
                                } else if denial["denialReasonCode"] == "protected_command_denied"
                                    && denial["deniedTool"] == "command"
                                    && denial["deniedTargetCategory"] == "command_policy"
                                {
                                    true
                                } else if denial["denialReasonCode"] == "runtime_policy_denied"
                                    && denial["deniedTargetCategory"] == "runtime_policy"
                                    && denial["deniedTool"] == "command"
                                    && denial["deniedToolName"] == "call_mcp_tool"
                                    && end["rounds"]
                                        .as_array()
                                        .and_then(|rounds| rounds.last())
                                        .and_then(|r| r["toolCalls"].as_array())
                                        .and_then(|steps| steps.last())
                                        .is_some_and(|s| {
                                            s["effectStatus"] == "denied"
                                                && s["result"]["denial"] == *denial
                                        })
                                {
                                    // Old execute-wrapped MCP denials were flattened to ENGINE_ERROR.
                                    // Explain the verified refusal without minting a command retry.
                                    rejection = ConfirmedRejection::AcpTool;
                                    true
                                } else {
                                    false
                                }
                            }
                        })
                },
            )
            .optional()?;
        if matched == Some(true) {
            confirmed.insert(a.attempt_id.clone(), rejection);
        }
    }
    Ok(confirmed)
}

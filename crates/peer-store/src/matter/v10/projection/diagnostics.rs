//! Match the private provider receipt and the terminal turn inside the same
//! erasure-fenced snapshot. Only the matching attempt IDs leave this module.
use super::*;

pub(super) fn effort_rejections(
    tx: &Connection,
    attempts: &[AttemptRecord],
    logical: &str,
    bot: &str,
) -> Result<BTreeSet<String>> {
    let mut confirmed = BTreeSet::new();
    let candidates = attempts.iter().filter(|a| {
        a.state == "failed"
            && a.failure_stage.as_deref() == Some("model_load")
            && a.failure_cause_code.as_deref() == Some("UNKNOWN")
            && a.timeline_message_id.is_none()
            && a.superseded_by_attempt_id.is_none()
            && a.model_turn_id.is_some()
            && !a.input_ref.starts_with("archive:")
    });
    let mut candidates = candidates.peekable();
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
           AND r.attempt_id=?5 AND r.turn_id=?6 AND r.record_id='provider-failure-'||?6
           AND t.record_id=?6 AND r.record_json IS NOT NULL AND t.record_json IS NOT NULL
           AND NOT EXISTS(SELECT 1 FROM effect_proofs WHERE attempt_id=?5)",
    )?;
    for a in candidates {
        let Some(turn) = a.model_turn_id.as_deref().filter(|s| !s.is_empty()) else {
            continue;
        };
        let matched = query
            .query_row(
                params![logical, a.input_id, a.input_ref, bot, a.attempt_id, turn],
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
                        && receipt["id"] == format!("provider-failure-{turn}")
                        && receipt["turnId"] == turn
                        && d["errorCode"] == "model_http_rejected"
                        && d["httpStatus"] == 400
                        && d["providerCode"] == "invalid_request_error"
                        && d["providerParam"] == "reasoning.effort"
                        && end["kind"] == "agent_turn"
                        && end["id"] == turn
                        && end["turnId"] == turn
                        && end["role"] == "assistant"
                        && end["meta"]["modelRejected"] == true
                        && end["content"] == ""
                        && end["rounds"].as_array().is_some_and(Vec::is_empty))
                },
            )
            .optional()?;
        if matched == Some(true) {
            confirmed.insert(a.attempt_id.clone());
        }
    }
    Ok(confirmed)
}

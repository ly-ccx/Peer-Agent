//! A retry cannot infer "never dispatched" from a failed status, a later
//! transport refusal or silence. V10 can prove a preparation-only predecessor
//! when the original input is intact and no ancestor ever acquired a turn.
use super::*;

pub(super) fn check(db: &Connection, attempt: &str, include_self: bool) -> Result<()> {
    let (logical, input, reference, fingerprint, parent): (String,String,String,String,Option<String>) =
        db.query_row("SELECT logical_conversation_id,input_id,input_ref,fingerprint,parent_attempt_id
            FROM turn_attempts WHERE attempt_id=? AND attempt_kind='foreground'", [attempt],
            |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?)))?;
    if !include_self && parent.is_none() {
        return Ok(());
    }
    let (root, body, digest): (String,String,String) = db.query_row(
        "SELECT i.original_attempt_id,t.payload_json,t.payload_digest FROM input_admissions i
        JOIN timeline_outbox t ON t.deterministic_message_id=i.input_ref
        AND t.target_logical_conversation_id=i.logical_conversation_id
        WHERE i.logical_conversation_id=? AND i.input_id=? AND i.input_ref=?
        AND t.entity_kind='input' AND t.purpose='input'",
        params![logical,input,reference], |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?)))
        .optional()?.ok_or(Error::Fenced)?;
    let value: Value = serde_json::from_str(&body)?;
    if hash(body.as_bytes()) != digest || value["input"] != input
        || value["text"].as_str().is_none_or(|v| hash(v.as_bytes()) != fingerprint) {
        return Err(Error::Corrupt);
    }
    let mut next = if include_self { Some(attempt.to_owned()) } else { parent };
    let mut child = (!include_self).then(|| attempt.to_owned());
    let mut visited = std::collections::HashSet::new();
    while let Some(id) = next {
        if !visited.insert(id.clone()) || foreground_effects::may_have_pending_write(db, &id)? {
            return Err(Error::Fenced);
        }
        next = db.query_row("SELECT parent_attempt_id FROM turn_attempts a
            WHERE attempt_id=? AND logical_conversation_id=? AND input_id=? AND input_ref=?
            AND fingerprint=? AND state='failed' AND model_turn_id IS NULL AND timeline_message_id IS NULL
            AND (superseded_by_attempt_id IS NULL OR superseded_by_attempt_id=?)
            AND NOT EXISTS(SELECT 1 FROM foreground_execution_records WHERE attempt_id=a.attempt_id)
            AND NOT EXISTS(SELECT 1 FROM foreground_execution_state WHERE attempt_id=a.attempt_id)
            AND NOT EXISTS(SELECT 1 FROM foreground_slices WHERE attempt_id=a.attempt_id)",
            params![id,logical,input,reference,fingerprint,child], |r| r.get::<_,Option<String>>(0))
            .optional()?.ok_or(Error::Fenced)?;
        if next.is_none() && id != root {
            return Err(Error::Fenced);
        }
        child = Some(id);
    }
    Ok(())
}

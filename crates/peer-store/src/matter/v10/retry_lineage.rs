//! A retry cannot infer "never dispatched" from a failed status, a later
//! transport refusal or silence. V10 can prove a preparation-only predecessor
//! when the original input is intact and no ancestor ever acquired a turn.
use super::*;

pub(super) fn check(db: &Connection, attempt: &str, include_self: bool) -> Result<Option<Value>> {
    let (logical, input, reference, fingerprint, parent): (
        String,
        String,
        String,
        String,
        Option<String>,
    ) = db.query_row(
        "SELECT logical_conversation_id,input_id,input_ref,fingerprint,parent_attempt_id
            FROM turn_attempts WHERE attempt_id=? AND attempt_kind='foreground'",
        [attempt],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
    )?;
    if !include_self && parent.is_none() {
        return Ok(None);
    }
    let (root, body, digest): (String, String, String) = db
        .query_row(
            "SELECT i.original_attempt_id,t.payload_json,t.payload_digest FROM input_admissions i
        JOIN timeline_outbox t ON t.deterministic_message_id=i.input_ref
        AND t.target_logical_conversation_id=i.logical_conversation_id
        WHERE i.logical_conversation_id=? AND i.input_id=? AND i.input_ref=?
        AND t.entity_kind='input' AND t.purpose='input'",
            params![logical, input, reference],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?
        .ok_or(Error::Fenced)?;
    let value: Value = serde_json::from_str(&body)?;
    if hash(body.as_bytes()) != digest
        || value["input"] != input
        || value["text"]
            .as_str()
            .is_none_or(|v| hash(v.as_bytes()) != fingerprint)
    {
        return Err(Error::Corrupt);
    }
    let mut next = if include_self {
        Some(attempt.to_owned())
    } else {
        parent
    };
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
    Ok(Some(value))
}

// The read offer and the conditional write must use the same original.
// Do not infer an ordinary desktop message from a task, wake, or queued row.
pub(super) fn desktop(
    db: &Connection,
    workspace: &str,
    bot: &str,
    logical: &str,
    parent: &str,
    version: i64,
    body: &Value,
) -> Result<(InputAdmission, Value)> {
    let input = body["input"].as_str().ok_or(Error::Corrupt)?;
    let raw: String = db
        .query_row(
            "SELECT i.binding_json FROM turn_attempts a
         JOIN logical_conversations l USING(logical_conversation_id)
         JOIN input_admissions i USING(logical_conversation_id,input_id)
         WHERE l.workspace_id=? AND l.bot_id=? AND a.logical_conversation_id=?
           AND a.attempt_id=? AND a.version=? AND a.input_id=? AND a.input_ref=i.input_ref
           AND a.attempt_kind='foreground' AND a.state='failed' AND a.retryable=1
           AND lower(trim(a.failure_cause_code)) NOT IN ('','unknown','effect_unknown',
              'execution_outcome_unknown','outcome_unknown','awaiting_outcome','submit_timeout',
              'submit_protocol_error','submit_disconnected','model_timeout','runtime_protocol_timeout','upstream_timeout')
           AND a.superseded_by_attempt_id IS NULL AND a.model_turn_id IS NULL
           AND a.timeline_message_id IS NULL AND i.binding_json IS NOT NULL
           AND NOT EXISTS(SELECT 1 FROM turn_attempts c WHERE c.parent_attempt_id=a.attempt_id)
           AND i.generation=coalesce((SELECT max(b.generation) FROM foreground_boundaries b
                   WHERE b.logical_conversation_id=a.logical_conversation_id),0)",
            params![workspace, bot, logical, parent, version, input],
            |row| row.get(0),
        )
        .optional()?
        .ok_or(Error::Conflict)?;
    let mut message = body["message"].clone();
    if crate::matter::v11::delivery::desktop_admission_in_tx(db, bot, logical, input)?.is_none()
        || !body["text"].is_string()
        || message["content"] != body["text"]
        || message["inputId"] != input
        || message["role"] != "user"
        || message["kind"] != "user_input"
    {
        return Err(Error::Fenced);
    }
    message["workspaceId"] = json!(workspace);
    message["text"] = body["text"].clone();
    Ok((serde_json::from_str(&raw)?, message))
}

impl MatterKernelV10 {
    /// Publication is a read-only hint. retry_desktop rechecks under the write fence.
    pub fn desktop_retry_available(
        &self,
        workspace: &str,
        bot: &str,
        logical: &str,
        attempt: &str,
        expected: i64,
        authorize: impl FnOnce(&InputAdmission, &Value) -> bool,
    ) -> Result<bool> {
        let tx = self.db.unchecked_transaction()?;
        version(&tx)?;
        super::super::erasure::check_pending(&tx).map_err(|_| Error::Fenced)?;
        // Avoid parsing every historical outbox and probing attachments on
        // each projection when a turn was already handed to an executor.
        if !tx
            .prepare_cached(
                "SELECT 1 FROM turn_attempts WHERE attempt_id=? AND model_turn_id IS NULL
              AND timeline_message_id IS NULL AND state='failed' AND retryable=1",
            )?
            .exists([attempt])?
        {
            return Ok(false);
        }
        let body = check(&tx, attempt, true)?.ok_or(Error::Fenced)?;
        let (admission, message) = desktop(&tx, workspace, bot, logical, attempt, expected, &body)?;
        Ok(authorize(&admission, &message))
    }

    /// Rejection cannot synthesize a failed child or displace the original.
    pub fn retry_desktop(
        &mut self,
        op: Operation,
        bot: &str,
        logical: &str,
        parent: &str,
        expected: i64,
        authorize: impl FnOnce(&InputAdmission, &Value) -> bool,
    ) -> Result<String> {
        self.retry_with(op, parent, expected, |db, body, _| {
            let (admission, message) =
                desktop(db, op.fence.workspace, bot, logical, parent, expected, body)?;
            authorize(&admission, &message)
                .then_some(true)
                .ok_or(Error::Fenced)
        })
    }
}

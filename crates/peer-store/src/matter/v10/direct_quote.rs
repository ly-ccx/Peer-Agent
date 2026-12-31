//! A direct quote is a one-hop read of an earlier, visible conversation
//! fact. The client excerpt, prior tool logs and nested references are not
//! model input. Retry admission and foreground execution share this read.
use super::*;

pub struct DirectQuote {
    pub role: String,
    pub text: String,
    pub attachments: Vec<Value>,
}

pub(super) fn resolve(
    db: &Connection,
    root: &std::path::Path,
    workspace: &str,
    bot: &str,
    logical: &str,
    message: &Value,
) -> Result<Option<DirectQuote>> {
    let Some(refs) = message.get("quoteRefs") else {
        return Ok(None);
    };
    let id = match refs.as_array().map(Vec::as_slice) {
        Some([]) => return Ok(None),
        Some([Value::String(id)] | [Value::String(id), Value::String(_)])
            if !id.trim().is_empty() && id.len() <= 512 =>
        {
            id
        }
        _ => return Err(Error::Invalid),
    };
    let head = foreground::head(db, workspace, bot, logical)?;
    let current = message["inputId"].as_str().ok_or(Error::Corrupt)?;
    let before: i64 = db
        .query_row(
            "SELECT t.seq FROM input_admissions i
         JOIN timeline_outbox t ON t.deterministic_message_id=i.input_ref
          AND t.target_logical_conversation_id=i.logical_conversation_id
         WHERE i.logical_conversation_id=? AND i.input_id=? AND i.generation=?
           AND t.entity_kind='input' AND t.purpose='input'",
            params![logical, current, head.generation],
            |r| r.get(0),
        )
        .optional()?
        .ok_or(Error::Fenced)?;
    read_visible(db, root, logical, id, head.first_seq, Some(before))
}

/// Before admission there is no current input row. Only a committed public
/// predecessor in the same logical generation can be quoted. At execution
/// `resolve` checks the actual input's sequence as a second, stricter bound.
fn read_visible(
    db: &Connection,
    root: &std::path::Path,
    logical: &str,
    id: &str,
    first: i64,
    before: Option<i64>,
) -> Result<Option<DirectQuote>> {
    let row = legacy_window::indexed_message(db, root, logical, id)?;
    if row["seq"]
        .as_i64()
        .is_none_or(|seq| seq < first || before.is_some_and(|end| seq >= end))
    {
        return Err(Error::Fenced);
    }
    let payload = &row["payload"];
    if !payload["matterId"].is_null()
        || matches!(
            payload["surface"].as_str(),
            Some("decision_gate" | "autonomous_wake")
        )
    {
        return Err(Error::Fenced);
    }
    let m = &payload["message"];
    let (role, kind) = match (row["entityKind"].as_str(), row["purpose"].as_str()) {
        (Some("input"), Some("input"))
            if m["inputId"].is_string()
                && m["inputId"] == payload["input"]
                && m["content"] == payload["text"]
                && !matches!(
                    m["surface"].as_str(),
                    Some("decision_gate" | "autonomous_wake")
                ) =>
        {
            ("user", "user_input")
        }
        (Some("attempt"), Some("answer"))
            if payload["attemptId"].is_string() && payload["attemptId"] == row["entityId"] =>
        {
            // commit_turn_answer also has a text-only representation.
            if payload.get("message").is_none() {
                let text = payload["text"]
                    .as_str()
                    .filter(|s| !s.trim().is_empty())
                    .ok_or(Error::Fenced)?;
                return Ok(Some(DirectQuote {
                    role: "assistant".into(),
                    text: text.into(),
                    attachments: Vec::new(),
                }));
            }
            ("assistant", "agent_reply")
        }
        _ => return Err(Error::Fenced),
    };
    if m["role"] != role || m["kind"] != kind || m["meta"]["crossProjectObservation"] == true {
        return Err(Error::Fenced);
    }
    let text = m["content"].as_str().ok_or(Error::Corrupt)?.to_owned();
    let attachments = match m.get("attachments") {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::Array(items)) => items.clone(),
        _ => return Err(Error::Corrupt),
    };
    if text.trim().is_empty() && attachments.is_empty() {
        return Err(Error::Fenced);
    }
    Ok(Some(DirectQuote {
        role: role.into(),
        text,
        attachments,
    }))
}

impl MatterKernelV10 {
    /// Verify a reference while the complete message still belongs to the
    /// editor or to the tray. Never rely on a client-provided excerpt.
    pub fn pending_desktop_quote(
        &self,
        ws: &str,
        bot: &str,
        logical: &str,
        generation: i64,
        id: &str,
    ) -> Result<DirectQuote> {
        let tx = self.db.unchecked_transaction()?;
        crate::matter::erasure::check_pending(&tx).map_err(|_| Error::Fenced)?;
        let h = foreground::head(&tx, ws, bot, logical)?;
        if h.generation != generation || id.trim().is_empty() || id.len() > 512 {
            return Err(Error::Fenced);
        }
        read_visible(&tx, &self.root, logical, id, h.first_seq, None)?.ok_or(Error::Fenced)
    }

    /// Re-read the reference from the admitted submission, never from a
    /// renderer-supplied path or the last message in the conversation.
    pub fn foreground_quote(&self, c: ForegroundExecution) -> Result<Option<DirectQuote>> {
        let tx = self.db.unchecked_transaction()?;
        c.check(&tx, false)?;
        crate::matter::erasure::check_pending(&tx).map_err(|_| Error::Fenced)?;
        let (input, raw, digest): (String, String, String) = tx.query_row(
            "SELECT a.input_id,t.payload_json,t.payload_digest FROM turn_attempts a
             JOIN timeline_outbox t ON t.deterministic_message_id=a.input_ref
               AND t.target_logical_conversation_id=a.logical_conversation_id
             WHERE a.attempt_id=? AND a.logical_conversation_id=? AND a.attempt_kind='foreground'
               AND t.entity_kind='input' AND t.purpose='input'",
            params![c.attempt, c.logical],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )?;
        let body: Value = serde_json::from_str(&raw)?;
        if hash(raw.as_bytes()) != digest
            || body["input"] != input
            || body["message"]["inputId"] != input
        {
            return Err(Error::DigestConflict);
        }
        resolve(
            &tx,
            &self.root,
            c.fence.workspace,
            c.bot,
            c.logical,
            &body["message"],
        )
    }
}

/// A display-only quote on a retry answer. Read it under the same conversation
/// snapshot even when the original lies outside this page. Never change the
/// admitted request, expose an attachment path, or follow the original's quote.
pub(super) fn attach_retry_preview(
    db: &Connection,
    logical: &str,
    answer: &mut Value,
) -> Result<()> {
    let attempt = answer["entityId"].as_str().ok_or(Error::Corrupt)?;
    let id = answer["id"].as_str().ok_or(Error::Corrupt)?;
    let mut query = db.prepare_cached(
        "SELECT a.input_ref,a.input_id,t.payload_json,t.payload_digest FROM turn_attempts a
         JOIN turn_attempts p ON p.attempt_id=a.parent_attempt_id AND p.input_ref=a.input_ref
            AND p.logical_conversation_id=a.logical_conversation_id AND p.input_id=a.input_id
         JOIN timeline_outbox t ON t.target_logical_conversation_id=a.logical_conversation_id
            AND t.deterministic_message_id=a.input_ref AND t.entity_kind='input' AND t.purpose='input'
         WHERE a.logical_conversation_id=? AND a.attempt_id=? AND a.timeline_message_id=?
            AND a.attempt_kind='foreground' AND a.state='answered' AND t.state IN ('committed','acked')"
    )?;
    let mut rows = query.query(params![logical, attempt, id])?;
    let Some(row) = rows.next()? else {
        return Ok(());
    };
    let anchor: String = row.get(0)?;
    let input: String = row.get(1)?;
    let raw: String = row.get(2)?;
    if hash(raw.as_bytes()) != row.get::<_, String>(3)? {
        return Err(Error::DigestConflict);
    }
    let body: Value = serde_json::from_str(&raw)?;
    let msg = &body["message"];
    if !body["matterId"].is_null()
        || [&body["surface"], &msg["surface"]]
            .iter()
            .any(|s| matches!(s.as_str(), Some("decision_gate" | "autonomous_wake")))
        || body["input"] != input
        || msg["inputId"] != input
        || msg["content"] != body["text"]
    {
        return Ok(());
    }
    let text = body["text"].as_str().unwrap_or_default().trim();
    let excerpt = if text.is_empty() {
        msg["attachments"][0]["name"].as_str().unwrap_or_default()
    } else {
        text
    };
    if !excerpt.is_empty() {
        answer["retryQuote"] = json!([anchor, excerpt.chars().take(160).collect::<String>()]);
    }
    Ok(())
}

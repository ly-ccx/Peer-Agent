//! Only the registered desktop may explicitly request a fresh answer after
//! a proven, stopped command denial. Generic retry still requires no dispatch.
//! Claims must prove their parentage again, including after a restart.
use super::*;
use peer_protocol::projection::RecordedRetryKind;
mod progress;

/// The risk decision is scoped to this parent and this version, never an
/// authorization for the next attempt's tools.
#[derive(Clone, Copy)]
pub struct DesktopRetryRequest<'a> {
    pub parent: &'a str,
    pub expected: i64,
    pub kind: RecordedRetryKind,
}

pub(super) const METHOD: &str = "retry_input";

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Point {
    General,
    Offer,
    Desktop(RecordedRetryKind),
    Claim,
}

impl Point {
    pub(super) fn method(self) -> &'static str {
        match self {
            Self::Desktop(RecordedRetryKind::ConfirmEffects) => "retry_input_confirmed",
            _ => METHOD,
        }
    }
}

/// Read a committed click without rerunning admission or creating another
/// child. The same record identifies an authorized successor after restart.
fn click_receipt(
    db: &Connection,
    workspace: &str,
    bot: &str,
    logical: &str,
    request: DesktopRetryRequest<'_>,
) -> Result<Option<String>> {
    let DesktopRetryRequest {
        parent,
        expected,
        kind,
    } = request;
    let key = format!("retry-{parent}-{expected}");
    let digest = MatterKernelV10::operation_fingerprint(
        workspace,
        Point::Desktop(kind).method(),
        None,
        (parent, expected),
    )?;
    Ok(db
        .query_row(
            "SELECT c.attempt_id FROM matter_idempotency m
           JOIN logical_conversations l ON l.workspace_id=m.scope
           JOIN turn_attempts c USING(logical_conversation_id)
           JOIN turn_attempts p ON p.attempt_id=c.parent_attempt_id AND p.input_ref=c.input_ref
             AND p.logical_conversation_id=c.logical_conversation_id AND p.input_id=c.input_id
          WHERE m.scope=? AND l.bot_id=? AND l.logical_conversation_id=? AND p.attempt_id=?
            AND m.operation_id=? AND m.fingerprint=? AND m.receipt_json=json_quote(c.attempt_id)",
            params![workspace, bot, logical, parent, key, digest],
            |r| r.get(0),
        )
        .optional()?)
}

pub(super) fn check(
    db: &Connection,
    attempt: &str,
    point: Point,
) -> Result<Option<(Value, RecordedRetryKind)>> {
    let include_self = point != Point::Claim;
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
    let mut chain = Vec::new();
    while let Some(id) = next {
        if !visited.insert(id.clone()) || foreground_effects::may_have_pending_write(db, &id)? {
            return Err(Error::Fenced);
        }
        let (ancestor, started, version, replaced, workspace, bot, retryable) = db.query_row(
            "SELECT a.parent_attempt_id, a.model_turn_id IS NOT NULL, a.version,
                    a.superseded_by_attempt_id IS NOT NULL, l.workspace_id, l.bot_id,a.retryable
             FROM turn_attempts a JOIN logical_conversations l USING(logical_conversation_id)
             WHERE attempt_id=? AND logical_conversation_id=? AND input_id=? AND input_ref=?
               AND fingerprint=? AND state='failed' AND timeline_message_id IS NULL
               AND (superseded_by_attempt_id IS NULL OR superseded_by_attempt_id=?)
               AND NOT EXISTS(SELECT 1 FROM foreground_slices WHERE attempt_id=a.attempt_id)
               AND (model_turn_id IS NOT NULL OR (
                    NOT EXISTS(SELECT 1 FROM foreground_execution_records WHERE attempt_id=a.attempt_id)
                AND NOT EXISTS(SELECT 1 FROM foreground_execution_state WHERE attempt_id=a.attempt_id)))",
            params![id,logical,input,reference,fingerprint,child],
            |r| Ok((r.get::<_,Option<String>>(0)?, r.get::<_,bool>(1)?, r.get::<_,i64>(2)?,
                r.get::<_,bool>(3)?,r.get::<_,String>(4)?,r.get::<_,String>(5)?,r.get::<_,bool>(6)?))
        ).optional()?.ok_or(Error::Fenced)?;
        let risk = match (started, retryable) {
            (false, true) => RecordedRetryKind::Direct,
            (false, false) => return Err(Error::Fenced),
            (true, _) if point == Point::General => return Err(Error::Fenced),
            (true, true) if projection::stopped_command(db, &id, child.as_deref())? => {
                RecordedRetryKind::Direct
            }
            (true, true) => return Err(Error::Fenced),
            (true, false) => progress::classify(db, &id, &logical, &bot, &workspace)?,
        };
        // Running a child advances its parent's version exactly once.
        let at_click = version
            .checked_sub(i64::from(replaced))
            .ok_or(Error::Fenced)?;
        chain.push((
            id.clone(),
            at_click,
            child.take(),
            workspace,
            bot,
            started,
            risk,
        ));
        next = ancestor;
        if next.is_none() && id != root {
            return Err(Error::Fenced);
        }
        child = Some(id);
    }
    // A preflight failure after an earlier write must not lose the warning.
    // Each receipt covers exactly the accumulated risk at that click.
    let mut kind = RecordedRetryKind::Direct;
    for (id, expected, child, workspace, bot, started, risk) in chain.into_iter().rev() {
        if risk == RecordedRetryKind::ConfirmEffects {
            kind = risk;
        }
        if let Some(child) = child
            && (started || kind == RecordedRetryKind::ConfirmEffects)
            && click_receipt(
                db,
                &workspace,
                &bot,
                &logical,
                DesktopRetryRequest {
                    parent: &id,
                    expected,
                    kind,
                },
            )? != Some(child)
        {
            return Err(Error::Fenced);
        }
    }
    if let Point::Desktop(requested) = point
        && requested != kind
    {
        return Err(Error::Fenced);
    }
    Ok(Some((value, kind)))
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
           AND a.attempt_kind='foreground' AND a.state='failed' AND (a.retryable=1 OR a.model_turn_id IS NOT NULL)
           AND lower(trim(a.failure_cause_code)) NOT IN ('','unknown','effect_unknown',
              'execution_outcome_unknown','outcome_unknown','awaiting_outcome','submit_timeout',
              'submit_protocol_error','submit_disconnected','model_timeout','runtime_protocol_timeout','upstream_timeout')
           AND a.superseded_by_attempt_id IS NULL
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
    pub fn desktop_retry_receipt(
        &self,
        workspace: &str,
        bot: &str,
        logical: &str,
        request: DesktopRetryRequest<'_>,
    ) -> Result<Option<String>> {
        let tx = self.db.unchecked_transaction()?;
        version(&tx)?;
        super::super::erasure::check_pending(&tx).map_err(|_| Error::Fenced)?;
        click_receipt(&tx, workspace, bot, logical, request)
    }

    /// Publication is a read-only hint. retry_desktop rechecks under the write fence.
    pub fn inspect_desktop_retry<T>(
        &self,
        workspace: &str,
        bot: &str,
        logical: &str,
        attempt: &str,
        expected: i64,
        inspect: impl FnOnce(&InputAdmission, &Value, Option<&DirectQuote>) -> T,
    ) -> Result<Option<(T, RecordedRetryKind)>> {
        let tx = self.db.unchecked_transaction()?;
        version(&tx)?;
        super::super::erasure::check_pending(&tx).map_err(|_| Error::Fenced)?;
        // Discard unrelated historical turns before loading the original.
        if !tx
            .prepare_cached(
                "SELECT 1 FROM turn_attempts WHERE attempt_id=?
              AND ((retryable=1 AND model_turn_id IS NULL)
                OR (failure_stage='acp_turn' AND model_turn_id IS NOT NULL
                    AND failure_cause_code IN ('ENGINE_ERROR','ADMISSION_DENIED')))
              AND timeline_message_id IS NULL AND state='failed' ",
            )?
            .exists([attempt])?
        {
            return Ok(None);
        }
        let (body, kind) = check(&tx, attempt, Point::Offer)?.ok_or(Error::Fenced)?;
        let (admission, message) = desktop(&tx, workspace, bot, logical, attempt, expected, &body)?;
        let quote = direct_quote::resolve(&tx, &self.root, workspace, bot, logical, &message)
            .map_err(|e| match e {
                // The parent has already passed its authority and generation checks.
                // A fenced quote is not a replacement for a verified original.
                Error::Fenced => Error::Invalid,
                other => other,
            })?;
        Ok(Some((inspect(&admission, &message, quote.as_ref()), kind)))
    }

    /// Rejection cannot synthesize a failed child or displace the original.
    pub fn retry_desktop(
        &mut self,
        op: Operation,
        bot: &str,
        logical: &str,
        request: DesktopRetryRequest<'_>,
        authorize: impl FnOnce(&InputAdmission, &Value, Option<&DirectQuote>) -> bool,
    ) -> Result<String> {
        let root = self.root.clone();
        let DesktopRetryRequest {
            parent,
            expected,
            kind,
        } = request;
        self.retry_with(op, parent, expected, Point::Desktop(kind), |db, body, _| {
            if op.key != format!("retry-{parent}-{expected}") && (kind == RecordedRetryKind::ConfirmEffects || db.prepare_cached(
                "SELECT 1 FROM turn_attempts WHERE attempt_id=? AND model_turn_id IS NOT NULL"
            )?.exists([parent])?) {
                return Err(Error::Fenced);
            }
            let (admission, message) =
                desktop(db, op.fence.workspace, bot, logical, parent, expected, body)?;
            let quote =
                direct_quote::resolve(db, &root, op.fence.workspace, bot, logical, &message)?;
            authorize(&admission, &message, quote.as_ref())
                .then_some(true)
                .ok_or(Error::Fenced)
        })
    }
}

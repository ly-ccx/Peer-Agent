//! The foreground input fence concerns unreceipted tool dispatches, not loss of
//! a model stream. Read the journal inside the same transaction as settlement.
use super::*;
use peer_protocol::{ConversationDispatchPhase, ConversationExecution};

pub(super) fn read_only(cap: &str) -> bool {
    matches!(
        cap,
        "local.file.read"
            | "local.file.list"
            | "local.objective.list"
            | "local.delegation.get_session"
            | "local.file.search"
            | "local.file.glob"
            | "local.git.query"
            | "local.search.aggregate"
            | "codex.webSearch"
            | "claude.Read"
            | "claude.Grep"
            | "claude.Glob"
            | "acp.read"
            | "acp.search"
            | "acp.read_file"
    )
}

fn unresolved(call: &Value) -> bool {
    if call["dispatchOutcome"] == "not_dispatched"
        || read_only(call["capabilityId"].as_str().unwrap_or_default())
    {
        return false;
    }
    call["dispatchOutcome"] == "unknown"
        || !matches!(
            call["effectStatus"].as_str(),
            Some("success" | "error" | "failed" | "denied" | "cancelled")
        )
        || call["evidenceRef"].as_str().is_none_or(str::is_empty)
}

pub(super) fn may_have_pending_write(db: &Connection, attempt: &str) -> Result<bool> {
    // A sealed reply has a separate, indexed-answer reconciliation path. Do
    // not convert it (or background coordination) into a repeatable input.
    if !db.prepare("SELECT 1 FROM turn_attempts WHERE attempt_id=?1 AND attempt_kind='foreground'
        AND timeline_message_id IS NULL AND NOT EXISTS(SELECT 1 FROM foreground_artifacts WHERE attempt_id=?1 AND commit_state IN ('pending','pending_revoked'))
        AND NOT EXISTS(SELECT 1 FROM foreground_approvals WHERE attempt_id=?1 AND phase='dispatched')")?.exists([attempt])? {
        return Ok(true)
    }
    let mut states =
        db.prepare("SELECT coordination_json FROM foreground_execution_state WHERE attempt_id=?")?;
    for row in states.query_map([attempt], |row| row.get::<_, String>(0))? {
        let Ok(run) = serde_json::from_str::<ConversationExecution>(&row?) else {
            return Ok(true);
        };
        if !run.valid()
            || !run.handles.is_empty()
            || run.pending_tools.iter().any(|p| {
                p.phase != ConversationDispatchPhase::Prepared && !read_only(&p.capability_id)
            })
        {
            return Ok(true);
        }
    }
    let mut records=db.prepare("SELECT record_json,digest FROM foreground_execution_records WHERE attempt_id=? AND
        (record_id=turn_id OR record_id LIKE 'effect:%' OR record_json->>'kind'='direct_tool_step')")?;
    let mut pending = std::collections::HashSet::new();
    let mut settled = std::collections::HashSet::new();
    for row in records.query_map([attempt], |r| {
        Ok((r.get::<_, Option<String>>(0)?, r.get::<_, String>(1)?))
    })? {
        let (raw, digest) = row?;
        let Some(raw) = raw.filter(|s| hash(s.as_bytes()) == digest) else {
            return Ok(true);
        };
        let v: Value = serde_json::from_str(&raw)?;
        if v["observationGap"] == true {
            return Ok(true);
        }
        if let Some(key) = v["externalToolKey"].as_str() {
            if v["terminal"] == true {
                settled.insert(key.to_owned());
            } else if !read_only(v["capabilityId"].as_str().unwrap_or_default()) {
                pending.insert(key.to_owned());
            }
        }
        if v["kind"] == "direct_tool_step" && v["dispatchOutcome"] == "unknown" && unresolved(&v) {
            return Ok(true);
        }
        for call in v["rounds"]
            .as_array()
            .into_iter()
            .flatten()
            .flat_map(|r| r["toolCalls"].as_array().into_iter().flatten())
        {
            if call["capabilityId"].is_string() && unresolved(call) {
                return Ok(true);
            }
        }
    }
    Ok(!pending.is_subset(&settled))
}

pub(super) fn interrupted_state(
    db: &Connection,
    attempt: &str,
    diagnostic: &mut Value,
) -> Result<&'static str> {
    let pending = may_have_pending_write(db, attempt)?;
    let denied =
        diagnostic["failureStage"] == "acp_turn" && diagnostic["causeCode"] == "ADMISSION_DENIED";
    diagnostic["retryable"] =
        json!(!pending && !denied && diagnostic["causeCode"] != "TIMELINE_FAILED");
    Ok(if pending { "effect_unknown" } else { "failed" })
}

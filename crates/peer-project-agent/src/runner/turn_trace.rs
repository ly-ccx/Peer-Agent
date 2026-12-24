use super::*;

fn is_safe_turn_trace_id(turn_id: &str) -> bool {
    let trimmed = turn_id.trim();
    !trimmed.is_empty()
        && trimmed.len() <= 200
        && !trimmed.contains(['/', '\\', '\0'])
        && !trimmed.contains("..")
}

pub(crate) fn turn_trace_path(
    data_home: &Path,
    workspace_id: &str,
    turn_id: &str,
) -> Option<PathBuf> {
    if !is_valid_workspace_id(workspace_id) || !is_safe_turn_trace_id(turn_id) {
        return None;
    }
    Some(
        data_home
            .join("project-runtime")
            .join(workspace_id)
            .join("turns")
            .join(format!("{}.json", turn_id.trim())),
    )
}

pub(super) fn write_agent_turn_trace(
    data_home: &Path,
    workspace_id: &str,
    turn_id: &str,
    rounds: &[Value],
    public_updates: &[Value],
    diagnostic_timing: &Value,
    provider_checkpoint: Option<&ProviderCheckpoint>,
) -> bool {
    let Some(path) = turn_trace_path(data_home, workspace_id, turn_id) else {
        return false;
    };
    let mut payload = json!({
        "schemaVersion": 1,
        "turnId": turn_id,
        "rounds": rounds,
        "publicUpdates": public_updates,
        "diagnosticTiming": diagnostic_timing,
    });
    if let Some(checkpoint) = provider_checkpoint
        && !checkpoint.messages.is_empty()
        && let Ok(bytes) = serde_json::to_vec(checkpoint)
        && bytes.len() as u64 <= provider_checkpoint::MAX_BYTES
        && let Ok(value) = serde_json::from_slice::<Value>(&bytes)
    {
        payload["providerCheckpoint"] = value;
    }
    let Ok(bytes) = serde_json::to_vec(&payload) else {
        return false;
    };
    atomic_write(&path, &bytes).is_ok()
}

pub(super) fn read_provider_checkpoint(
    data_home: &Path,
    workspace_id: &str,
    turn_id: &str,
) -> Option<ProviderCheckpoint> {
    use std::io::Read;
    let path = turn_trace_path(data_home, workspace_id, turn_id)?;
    let limit = provider_checkpoint::MAX_BYTES * 2;
    let mut bytes = Vec::new();
    std::fs::File::open(path)
        .ok()?
        .take(limit + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.len() as u64 > limit {
        return None;
    }
    let mut trace: Value = serde_json::from_slice(&bytes).ok()?;
    if trace["schemaVersion"] != 1 || trace["turnId"] != turn_id {
        return None;
    }
    serde_json::from_value(trace.get_mut("providerCheckpoint")?.take()).ok()
}

/// Hydrate an offloaded `agent_turn` stub (`traceRef`) with its persisted `rounds` and
/// `publicUpdates` from `project-runtime/<workspaceId>/turns/<turnId>.json`.
/// Legacy inline `agent_turn` rows (without `traceRef` or already carrying `rounds`) are untouched.
pub fn hydrate_agent_turn_record(data_home: &Path, workspace_id: &str, msg: &mut Value) {
    if msg["kind"].as_str() != Some("agent_turn") {
        return;
    }
    let needs_rounds = msg.get("rounds").is_none_or(Value::is_null);
    let needs_updates = msg.get("publicUpdates").is_none_or(Value::is_null);
    if !needs_rounds && !needs_updates {
        return;
    }
    let Some(trace_ref) = msg["traceRef"]
        .as_str()
        .or_else(|| msg["turnId"].as_str())
        .or_else(|| msg["id"].as_str())
        .filter(|s| !s.is_empty())
    else {
        return;
    };
    let trace_ref = trace_ref.to_owned();
    let Some(path) = turn_trace_path(data_home, workspace_id, &trace_ref) else {
        return;
    };
    let Ok(raw) = std::fs::read(&path) else {
        return;
    };
    let Ok(trace) = serde_json::from_slice::<Value>(&raw) else {
        return;
    };
    if let Some(obj) = msg.as_object_mut() {
        if trace["schemaVersion"] == 1
            && trace["turnId"].as_str() == Some(trace_ref.as_str())
            && trace["diagnosticTiming"]["modelSpans"].is_array()
        {
            obj.insert(
                "traceModelSpans".to_owned(),
                trace["diagnosticTiming"]["modelSpans"].clone(),
            );
        }
        if needs_rounds && let Some(rounds) = trace.get("rounds").filter(|v| v.is_array()) {
            obj.insert("rounds".to_owned(), rounds.clone());
        }
        if needs_updates && let Some(updates) = trace.get("publicUpdates").filter(|v| v.is_array())
        {
            obj.insert("publicUpdates".to_owned(), updates.clone());
        }
    }
}

/// Reconstruct factual continuity from the latest stopped/failed `agent_turn` for
/// `current_input_anchors` (before any answering `agent_reply`).
/// Only the latest record for these exact input anchors can authorize a continuation.
/// In particular, a later stop, failure, or delivered reply retires any old yield.
pub(super) fn yielded_user_slice<'a>(
    messages: &'a [Value],
    anchors: &[String],
) -> Option<(&'a str, u64)> {
    if anchors.is_empty() {
        return None;
    }
    let anchors_json = json!(anchors);
    for message in messages.iter().rev() {
        if message["kind"] == "agent_reply"
            && message["replyTo"].as_array().is_some_and(|ids| {
                ids.iter().any(|id| {
                    id.as_str()
                        .is_some_and(|id| anchors.iter().any(|anchor| anchor == id))
                })
            })
        {
            return None;
        }
        if message["kind"] == "agent_turn"
            && message["turnKind"] == "user"
            && message["userInputs"] == anchors_json
        {
            if message["meta"]["diagnosticTiming"]["outcome"] != "yielded" {
                return None;
            }
            return Some((
                message["turnId"].as_str()?,
                message["meta"]["yieldCount"].as_u64()?,
            ));
        }
    }
    None
}

pub fn read_retry_continuity(
    messages: &[Value],
    current_input_anchors: &[String],
    exclude_turn_id: Option<&str>,
) -> Option<Value> {
    read_retry_continuity_in(None, None, messages, current_input_anchors, exclude_turn_id)
}

pub(super) fn read_retry_continuity_in(
    data_home: Option<&Path>,
    workspace_id: Option<&str>,
    messages: &[Value],
    current_input_anchors: &[String],
    exclude_turn_id: Option<&str>,
) -> Option<Value> {
    if current_input_anchors.is_empty() {
        return None;
    }
    let anchor_set: HashSet<&str> = current_input_anchors.iter().map(String::as_str).collect();
    let mut found_turn: Option<Value> = None;
    for msg in messages.iter().rev() {
        let kind = msg["kind"].as_str().unwrap_or("");
        if kind == "agent_reply" {
            let overlaps = msg["replyTo"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .any(|a| anchor_set.contains(a));
            if overlaps {
                return None;
            }
            continue;
        }
        if kind != "agent_turn" {
            continue;
        }
        let tid = msg["turnId"]
            .as_str()
            .or_else(|| msg["id"].as_str())
            .unwrap_or("");
        if exclude_turn_id.is_some_and(|ex| ex == tid) {
            continue;
        }
        let outcome = msg["meta"]["diagnosticTiming"]["outcome"]
            .as_str()
            .unwrap_or("");
        if !matches!(outcome, "stopped" | "error") {
            continue;
        }
        let overlaps = msg["userInputs"]
            .as_array()
            .or_else(|| msg["replyTo"].as_array())
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .any(|a| anchor_set.contains(a));
        if overlaps {
            let mut cloned = msg.clone();
            if let (Some(home), Some(ws)) = (data_home, workspace_id) {
                hydrate_agent_turn_record(home, ws, &mut cloned);
            }
            found_turn = Some(cloned);
            break;
        }
    }
    let turn = found_turn?;
    let prev_turn_id = turn["turnId"]
        .as_str()
        .or_else(|| turn["id"].as_str())
        .unwrap_or("")
        .to_owned();
    let outcome = turn["meta"]["diagnosticTiming"]["outcome"]
        .as_str()
        .unwrap_or("stopped")
        .to_owned();

    let card_partial = messages
        .iter()
        .rev()
        .find(|m| {
            m["kind"] == "system_card"
                && m["card"] == "agent_stopped"
                && m["turnId"].as_str() == Some(prev_turn_id.as_str())
        })
        .and_then(|m| m["partialReply"].as_str())
        .map(|s| redact_continuity_text(s, 1200))
        .filter(|s| !s.is_empty());

    let raw_partial = card_partial
        .or_else(|| {
            turn["publicUpdates"]
                .as_array()
                .into_iter()
                .flatten()
                .rev()
                .filter_map(|u| u["text"].as_str())
                .map(|s| redact_continuity_text(s, 1200))
                .find(|s| !s.is_empty())
        })
        .or_else(|| {
            turn["rounds"]
                .as_array()
                .into_iter()
                .flatten()
                .rev()
                .filter_map(|r| r["text"].as_str())
                .map(|s| redact_continuity_text(s, 1200))
                .find(|s| !s.is_empty())
        })
        .unwrap_or_default();

    let mut completed_tools = Vec::new();
    for round in turn["rounds"].as_array().into_iter().flatten() {
        for tc in round["toolCalls"].as_array().into_iter().flatten() {
            if completed_tools.len() >= 16 {
                break;
            }
            let name = tc["name"].as_str().unwrap_or("");
            if name.is_empty() {
                continue;
            }
            let ok = tc["result"]["ok"] == true;
            completed_tools.push(json!({
                "name": name,
                "ok": ok,
                "summary": tool_continuity_summary(&tc["result"], ok),
            }));
        }
    }
    if completed_tools.is_empty()
        && let Some(summary_arr) = turn["meta"]["completedToolsSummary"].as_array()
    {
        for item in summary_arr.iter().take(16) {
            if item["name"].as_str().is_some_and(|n| !n.is_empty()) {
                completed_tools.push(item.clone());
            }
        }
    }

    Some(json!({
        "previousTurnId": prev_turn_id,
        "outcome": outcome,
        "partialReply": raw_partial,
        "completedTools": completed_tools,
        "note": "Continue from this factual continuity without repeating already-committed side effects.",
    }))
}

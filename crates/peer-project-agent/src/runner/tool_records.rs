use super::*;

pub(crate) fn activity_tool_summary(name: &str, args: &Value) -> Option<String> {
    if name == "post_reply" {
        return None;
    }
    let candidate = match name {
        "read_file" | "read_files" | "list_files" | "list_directory" | "view_image"
        | "read_image" | "analyze_image" | "edit_file" | "write_file" => {
            args["path"].as_str().or_else(|| args["file"].as_str())
        }
        "search_files" | "search_conversation" | "web_search" => {
            args["query"].as_str().or_else(|| args["path"].as_str())
        }
        "git_query" => args["path"]
            .as_str()
            .filter(|s| {
                let t = s.trim();
                !t.is_empty() && t != "."
            })
            .or_else(|| args["operation"].as_str())
            .or_else(|| args["query"].as_str())
            .or_else(|| args["kind"].as_str())
            .or_else(|| args["op"].as_str()),
        _ => None,
    }?;
    let trimmed = candidate.trim();
    if trimmed.is_empty()
        || trimmed.chars().any(char::is_control)
        || memory_secret_reason(trimmed).is_some()
    {
        return None;
    }
    Some(tool_preview::summary(trimmed))
}

fn compact_persisted_value(value: &Value, key: Option<&str>, depth: usize) -> Value {
    const MAX_STRING_CHARS: usize = 2_000;
    const MAX_ARRAY_ITEMS: usize = 25;
    const PROTECTED_KEYS: [&str; 12] = [
        "path",
        "kind",
        "tool",
        "status",
        "error",
        "reason",
        "sessionId",
        "planId",
        "messageId",
        "conversationId",
        "evidenceRef",
        "verdictRef",
    ];
    if depth >= 6 {
        return value.clone();
    }
    match value {
        Value::String(s) => {
            if key.is_some_and(|k| PROTECTED_KEYS.contains(&k))
                || s.chars().count() <= MAX_STRING_CHARS
            {
                Value::String(s.clone())
            } else {
                let clipped: String = s.chars().take(MAX_STRING_CHARS).collect();
                Value::String(format!("{clipped}…[truncated]"))
            }
        }
        Value::Array(items) => {
            let compacted: Vec<Value> = items
                .iter()
                .take(MAX_ARRAY_ITEMS)
                .map(|item| compact_persisted_value(item, None, depth + 1))
                .collect();
            Value::Array(compacted)
        }
        Value::Object(map) => {
            let mut out = serde_json::Map::with_capacity(map.len());
            for (k, v) in map {
                let compacted = compact_persisted_value(v, Some(k.as_str()), depth + 1);
                if let (Value::Array(orig), Value::Array(kept)) = (v, &compacted)
                    && orig.len() > kept.len()
                {
                    out.insert(format!("{k}TruncatedCount"), json!(orig.len()));
                }
                out.insert(k.clone(), compacted);
            }
            Value::Object(out)
        }
        _ => value.clone(),
    }
}

/// Compact oversized tool outputs before persisting them into `agent_turn` JSONL rows
/// so conversation history does not balloon across turns while keeping small payloads
/// and structural navigation/status fields intact.
pub(super) fn compact_persisted_tool_result(value: &Value) -> Value {
    const COMPACT_THRESHOLD_BYTES: usize = 4_096;
    if serde_json::to_string(value).map_or(0, |s| s.len()) <= COMPACT_THRESHOLD_BYTES {
        return value.clone();
    }
    compact_persisted_value(value, None, 0)
}

pub(crate) fn clip_utf8_bytes(s: &str, max_bytes: usize) -> &str {
    if s.len() <= max_bytes {
        return s;
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

#[cfg(test)]
pub(super) fn format_tool_outcome_output(outcome: &EffectOutcome) -> Value {
    if outcome.status == "success" {
        return outcome.output.clone();
    }
    if let Some(input) = outcome.input_diagnostic.as_deref() {
        return json!({
            "ok": false, "status": outcome.status, "error": input.tool_error(),
            "dispatchOutcome": "not_dispatched",
        });
    }
    if let Some(obj) = outcome.output.as_object()
        && !obj.is_empty()
    {
        let mut out = obj.clone();
        if let Some(code) = outcome.error
            && !out.contains_key("error")
            && !out.contains_key("reason")
        {
            out.insert("ok".to_owned(), json!(false));
            out.insert("error".to_owned(), json!(code));
        }
        return Value::Object(out);
    }
    json!({
        "ok": false,
        "status": outcome.status,
        "error": outcome.error.unwrap_or("tool_failed"),
    })
}

pub(crate) fn redact_continuity_text(text: &str, max_chars: usize) -> String {
    let stripped = strip_literal_tool_call_blocks(text);
    let trimmed = stripped.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    if memory_secret_reason(trimmed).is_some() {
        return "[REDACTED]".to_owned();
    }
    trimmed.chars().take(max_chars).collect()
}

pub(crate) fn tool_continuity_summary(result: &Value, ok: bool) -> String {
    let error = result.get("resultError").unwrap_or(&result["error"]);
    if let Some(code) = error["code"].as_str() {
        let safe_code = redact_continuity_text(code, 100);
        // Tool payloads can contain arbitrary provider text. Rebuild the
        // recognized diagnostics from fixed messages and measured counts.
        if let Some(input) = InputDiagnostic::from_recorded_error(error) {
            return redact_continuity_text(
                &format!("{safe_code} ({}): {}", input.reason_code(), input.message()),
                200,
            );
        }
        if let Some(message) = CapabilityError::failure_message_for(code) {
            return redact_continuity_text(&format!("{safe_code}: {message}"), 200);
        }
        return safe_code;
    }
    let raw = error
        .as_str()
        .or_else(|| result["status"].as_str())
        .unwrap_or(if ok { "ok" } else { "failed" });
    redact_continuity_text(raw, 200)
}

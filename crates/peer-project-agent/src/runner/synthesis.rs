use super::*;

pub(super) fn record_attempt_usage(
    accounting: &mut RuntimeUsageAccounting,
    result: &Result<ModelTurn, ModelError>,
    capacity_bearing: bool,
) {
    observe_usage(accounting, result, capacity_bearing, UsagePurpose::Agent);
}

pub(super) fn record_summary_usage(
    accounting: &mut RuntimeUsageAccounting,
    result: &Result<ModelTurn, ModelError>,
) {
    observe_usage(accounting, result, false, UsagePurpose::CompactionSummary);
}

fn observe_usage(
    accounting: &mut RuntimeUsageAccounting,
    result: &Result<ModelTurn, ModelError>,
    capacity_bearing: bool,
    purpose: UsagePurpose,
) {
    match result {
        Ok(turn) => {
            let _ = accounting.observe_request(
                turn.usage_amounts(),
                RequestMetadata {
                    fingerprint: Some(&turn.request_fingerprint),
                    purpose,
                    capacity_bearing,
                },
                turn.request_spend.clone(),
            );
        }
        Err(err) => {
            if let Some(obs) = err.observation.as_deref() {
                let _ = accounting.observe_request(
                    obs.usage.clone(),
                    RequestMetadata {
                        fingerprint: Some(&obs.request_fingerprint),
                        purpose,
                        capacity_bearing,
                    },
                    obs.request_spend.clone(),
                );
            }
        }
    }
}

fn clip_chars(text: &str, max_chars: usize) -> String {
    let mut out: String = text.chars().take(max_chars).collect();
    if text.chars().count() > max_chars {
        out.push('…');
    }
    out
}

fn format_synthesis_observations(entries: &[String]) -> String {
    const MAX_OBSERVATIONS_BYTES: usize = 24 * 1024;
    let mut kept_rev: Vec<&str> = Vec::new();
    let mut used = 0usize;
    for entry in entries.iter().rev() {
        let len = entry.len() + 1;
        if !kept_rev.is_empty() && used + len > MAX_OBSERVATIONS_BYTES {
            break;
        }
        used += len;
        kept_rev.push(entry.as_str());
    }
    kept_rev.reverse();
    let omitted = entries.len().saturating_sub(kept_rev.len());
    let mut lines = vec![
        "[Tool execution observations from this turn — read-only context; tools are now disabled]"
            .to_owned(),
    ];
    if omitted > 0 {
        lines.push(format!("[Earlier tool observations omitted: {omitted}]"));
    }
    lines.extend(kept_rev.into_iter().map(str::to_owned));
    lines.push("[/Tool execution observations]".to_owned());
    lines.join("\n")
}

pub(super) fn flatten_history_for_prose_synthesis(messages: &[Value]) -> Vec<Value> {
    let mut out: Vec<Value> = Vec::new();
    let mut call_meta: HashMap<String, (String, String)> = HashMap::new();
    let mut pending_observations: Vec<String> = Vec::new();

    let flush_observations = |out: &mut Vec<Value>, obs: &mut Vec<String>| {
        if obs.is_empty() {
            return;
        }
        let body = format_synthesis_observations(obs);
        obs.clear();
        out.push(json!({
            "role": "user",
            "content": body,
        }));
    };

    for msg in messages {
        match msg["role"].as_str() {
            Some("user") => {
                flush_observations(&mut out, &mut pending_observations);
                out.push(msg.clone());
            }
            Some("assistant") => {
                if let Some(calls) = msg["toolCalls"].as_array().filter(|a| !a.is_empty()) {
                    for call in calls {
                        let id = call["id"].as_str().unwrap_or("");
                        let name = call["name"].as_str().unwrap_or("unknown").to_owned();
                        let args = clip_chars(
                            &neutralize_tool_call_syntax(&strip_literal_tool_call_blocks(
                                call["arguments"].as_str().unwrap_or("{}"),
                            )),
                            240,
                        );
                        if !id.is_empty() {
                            call_meta.insert(id.to_owned(), (name, args));
                        }
                    }
                }
                if let Some(raw) = msg["content"].as_str() {
                    let cleaned = neutralize_tool_call_syntax(&strip_literal_tool_call_blocks(raw));
                    if !cleaned.trim().is_empty() {
                        flush_observations(&mut out, &mut pending_observations);
                        out.push(json!({
                            "role": "assistant",
                            "content": cleaned,
                        }));
                    }
                }
            }
            Some("tool") => {
                let id = msg["toolCallId"].as_str().unwrap_or("");
                let (name, args) = call_meta.get(id).cloned().unwrap_or_else(|| {
                    (
                        msg["name"].as_str().unwrap_or("tool").to_owned(),
                        "{}".to_owned(),
                    )
                });
                let raw_out = msg["content"].as_str().unwrap_or("");
                let cleaned_out = clip_chars(
                    &neutralize_tool_call_syntax(&strip_literal_tool_call_blocks(raw_out)),
                    1200,
                );
                pending_observations.push(format!("- {name}({args}) => {cleaned_out}"));
            }
            _ => {}
        }
    }
    flush_observations(&mut out, &mut pending_observations);
    out
}

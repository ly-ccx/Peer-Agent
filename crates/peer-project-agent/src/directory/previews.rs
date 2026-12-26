use super::*;

fn clip(value: &str, limit: usize) -> String {
    let collapsed = value.split_whitespace().collect::<Vec<_>>().join(" ");
    collapsed.chars().take(limit).collect()
}

pub(crate) fn message_kind(message: &Value) -> &str {
    message["kind"]
        .as_str()
        .or_else(|| message["type"].as_str())
        .or_else(|| message["messageKind"].as_str())
        .unwrap_or("")
}

fn message_text(message: &Value) -> String {
    let raw = message["content"]
        .as_str()
        .or_else(|| message["text"].as_str())
        .unwrap_or("");
    let text = if !raw.trim().is_empty()
        && (message["role"].as_str() == Some("assistant")
            || matches!(message_kind(message), "agent_reply" | "agent_activity"))
    {
        strip_literal_tool_call_blocks(raw)
    } else {
        raw.to_owned()
    };
    if !text.trim().is_empty() {
        return text;
    }
    message["attachments"]
        .as_array()
        .map(|arr| {
            arr.iter()
                .filter_map(|item| item["name"].as_str())
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>()
                .join(", ")
        })
        .unwrap_or_default()
}

pub(super) fn message_at(message: &Value) -> &str {
    message["createdAt"]
        .as_str()
        .filter(|s| !s.is_empty())
        .or_else(|| message["at"].as_str().filter(|s| !s.is_empty()))
        .unwrap_or("")
}

pub(crate) fn present_interactions(
    selected: &[Value],
    turns: &HashMap<String, Value>,
) -> Vec<Value> {
    let mut page = Vec::with_capacity(selected.len() + turns.len());
    let mut included = HashSet::new();
    for message in selected {
        let mut presentation = message.clone();
        let turn = message["turnId"].as_str().and_then(|id| turns.get(id));
        if let Some(turn) = turn {
            crate::bot_interactions::attach_direct_steps(&mut presentation, turn);
            for key in ["traceSummary", "workTrace"] {
                if turn["meta"][key].is_object()
                    && (presentation["meta"].is_null() || presentation["meta"].is_object())
                {
                    presentation["meta"][key] = turn["meta"][key].clone();
                }
            }
            if let Some(kind) = turn["turnKind"].as_str() {
                presentation["turnKind"] = json!(kind);
            }
            if let Some(started_at) = turn["meta"]["diagnosticTiming"]["startedAt"].as_str()
                && (presentation["meta"].is_null() || presentation["meta"].is_object())
                && (presentation["meta"]["diagnosticTiming"].is_null()
                    || presentation["meta"]["diagnosticTiming"].is_object())
            {
                presentation["meta"]["diagnosticTiming"]["startedAt"] = json!(started_at);
            }
        }
        page.push(presentation);
        let Some(turn_id) = message["turnId"].as_str().filter(|id| included.insert(*id)) else {
            continue;
        };
        let Some(turn) = turns.get(turn_id) else {
            continue;
        };
        if !turn["publicUpdates"]
            .as_array()
            .is_some_and(|updates| !updates.is_empty())
        {
            continue;
        }
        // Keep the linked public narration in the interaction page while
        // tool diagnostics remain available through processFor only.
        page.push(json!({
            "id": turn_id,
            "role": "assistant",
            "kind": "agent_turn",
            "content": "",
            "turnId": turn_id,
            "turnKind": turn["turnKind"],
            "createdAt": turn["createdAt"],
            "replyTo": turn["replyTo"],
            "displayContract": turn["displayContract"],
            "publicUpdates": turn["publicUpdates"],
            "meta": { "workId": turn["meta"]["workId"] },
        }));
    }
    page
}

pub fn is_visible_bot_message(message: &Value) -> bool {
    if message.get("_compaction").is_some_and(Value::is_object)
        || message.get("compaction").is_some_and(Value::is_object)
    {
        return false;
    }
    let kind = message_kind(message);
    if kind == CONTEXT_BOUNDARY_KIND {
        return message["content"]
            .as_str()
            .is_some_and(|s| !s.trim().is_empty());
    }
    if kind == "agent_reply"
        && let Some(text) = message["content"]
            .as_str()
            .or_else(|| message["text"].as_str())
        && text.contains(crate::quiet_reply::QUIET_REPLY_MARKER)
        && crate::quiet_reply::parse_quiet_reply(text).is_pure_quiet
    {
        return false;
    }
    if kind == "agent_activity"
        && matches!(
            message["agentActivity"]["state"].as_str(),
            Some("verifying" | "verified")
        )
    {
        return false;
    }
    if kind == "system_card"
        && let Some(cards) = message["cards"].as_array()
        && !cards.is_empty()
        && cards.iter().all(|c| c["kind"] == "verdict")
    {
        return false;
    }
    if VISIBLE_KINDS.contains(&kind) {
        return true;
    }
    kind.is_empty() && matches!(message["role"].as_str(), Some("user" | "assistant"))
}

fn preview_timeout(value: &Value) -> Option<PreviewTimeout> {
    let method = value["method"].as_str()?;
    let phase = value["phase"].as_str()?;
    let budget_ms = value["budget_ms"].as_u64()?;
    let elapsed_ms = value["elapsed_ms"].as_u64()?;
    const MAX_SAFE: u64 = 9_007_199_254_740_991;
    if !matches!(
        method,
        "initialize"
            | "session/load"
            | "session/resume"
            | "session/new"
            | "session/set_model"
            | "session/set_config_option"
            | "session/close"
            | "session/prompt"
    ) || !matches!(phase, "write" | "response")
        || !(1..=MAX_SAFE).contains(&budget_ms)
        || elapsed_ms > MAX_SAFE
    {
        return None;
    }
    Some(PreviewTimeout {
        method: method.to_owned(),
        phase: phase.to_owned(),
        budget_ms,
        elapsed_ms,
    })
}

fn preview_card(message: &Value) -> Option<BotPreviewCard> {
    if message_kind(message) != "system_card" {
        return None;
    }
    let unavailable = message["cards"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|card| card["kind"] == "agent_unavailable");
    if message["card"] == "agent_unavailable" || unavailable.is_some() {
        let meta = message
            .get("meta")
            .or_else(|| unavailable?.get("meta"))
            .unwrap_or(&Value::Null);
        let error_code = meta["errorCode"]
            .as_str()
            .filter(|code| {
                (1..=64).contains(&code.len())
                    && code
                        .bytes()
                        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'_')
            })
            .unwrap_or("agent_unavailable");
        let diagnostic = &meta["diagnostic"];
        return Some(BotPreviewCard::AgentUnavailable {
            error_code: error_code.to_owned(),
            timeout: (error_code == "runtime_protocol_timeout")
                .then(|| preview_timeout(&diagnostic["timeout"]))
                .flatten(),
            restore_timeout: preview_timeout(&diagnostic["restoreTimeout"]),
        });
    }
    for card in message["cards"].as_array().into_iter().flatten() {
        match card["kind"].as_str() {
            Some("matter_run_failure") => {
                let Some(number) = card["number"]
                    .as_u64()
                    .filter(|number| *number > 0 && *number <= 9_007_199_254_740_991)
                else {
                    continue;
                };
                let Ok(transition) = serde_json::from_value(card["transition"].clone()) else {
                    continue;
                };
                let mut failure_stage = serde_json::from_value(card["failureStage"].clone()).ok();
                if failure_stage.is_none() && card["failureCode"] == "runtime_checkout_unverified" {
                    failure_stage = Some(MatterFailureStage::Preflight);
                }
                return Some(BotPreviewCard::MatterRunFailure {
                    number,
                    title: crate::runner::redact_continuity_text(
                        card["title"].as_str().unwrap_or(""),
                        PREVIEW_MAX,
                    ),
                    transition,
                    failure_stage,
                });
            }
            Some("matter_delivery")
                if card["matterId"].is_string() && card["activityId"].is_string() =>
            {
                return Some(BotPreviewCard::MatterDelivery);
            }
            _ => {}
        }
    }
    None
}

pub(crate) fn is_directory_summary(message: &Value) -> bool {
    is_visible_bot_message(message)
        && !matches!(
            message_kind(message),
            "agent_activity" | CONTEXT_BOUNDARY_KIND
        )
}

pub(crate) fn has_directory_preview(message: &Value) -> bool {
    !message_text(message).trim().is_empty() || preview_card(message).is_some()
}

pub fn project_bot_list_message(message: &Value) -> BotListMessage {
    let kind = message_kind(message);
    let role = if kind == "user_input" || message["role"] == "user" {
        "user"
    } else {
        "assistant"
    };
    let surfacing = if kind == "agent_activity" {
        Some("silent")
    } else {
        message["meta"]["surfacing"]
            .as_str()
            .or_else(|| message["surfacing"].as_str())
    };
    let count_unread =
        if surfacing == Some("silent") || message["meta"]["unread"].as_bool() == Some(false) {
            Some(false)
        } else {
            None
        };
    let mut text = clip(&message_text(message), PREVIEW_MAX);
    // Unavailable cards may contain legacy bilingual copy or raw runtime codes.
    let preview_card = preview_card(message)
        .filter(|card| text.is_empty() || matches!(card, BotPreviewCard::AgentUnavailable { .. }));
    if let Some(card) = &preview_card {
        text = match card {
            BotPreviewCard::AgentUnavailable { .. } => "Agent unavailable".to_owned(),
            BotPreviewCard::MatterRunFailure {
                number,
                title,
                transition,
                failure_stage,
            } => {
                use MatterFailureStage::{Launch, OutcomeUnknown, Preflight, Verification};
                let label = match (transition, failure_stage) {
                    (MatterFailureTransition::OutcomeUnknown, _) | (_, Some(OutcomeUnknown)) => {
                        "Execution outcome unknown"
                    }
                    (_, Some(Preflight | Launch)) => "Execution failed to start",
                    (_, Some(Verification)) => "Verification failed",
                    (MatterFailureTransition::Blocked, _) => "Execution blocked",
                    _ => "Execution failed",
                };
                clip(&format!("{label} · #{number} {title}"), PREVIEW_MAX)
            }
            BotPreviewCard::MatterDelivery => "Matter delivered".to_owned(),
        };
    }
    BotListMessage {
        role: role.to_owned(),
        text,
        preview_card,
        at: message_at(message).to_owned(),
        count_unread,
        activity_at: message["meta"]["collapsedDuplicates"]["firstAt"]
            .as_str()
            .map(str::to_owned),
    }
}

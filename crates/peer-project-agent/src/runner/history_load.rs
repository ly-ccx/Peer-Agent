use super::*;

pub(super) fn remember_turn_action(
    turn_state: &std::sync::Mutex<TurnExecutionState>,
    workspace: &Path,
    tool: &str,
    status: Option<&str>,
    output: &Value,
    args: &Value,
) {
    if let Ok(mut state) = turn_state.lock() {
        state
            .turn_action
            .observe(workspace, tool, status, output, args);
    }
}

pub(super) fn load_bot_history(
    data_home: &Path,
    workspace_id: &str,
    conversation_id: &str,
    history_messages: &[Value],
) -> LoadedBotHistory {
    let mut continuity_summary = None;
    let mut continuity_memory_free = false;
    let mut continuity_refs = Vec::new();
    let mut compaction_epoch = 0u64;
    let selected: Vec<&Value> = if let Some(boundary) = history_messages
        .iter()
        .rposition(|m| compaction_marker(m).is_some())
    {
        let marker = compaction_marker(&history_messages[boundary]).unwrap();
        let source = &history_messages[boundary]["meta"]["compactionSource"];
        continuity_memory_free = source["memoryFree"] == true;
        let admitted_refs = (|| {
            let epoch = source["memoryEpoch"].as_u64()?;
            let policy = crate::memory::policy::effective_memory_policy(data_home, workspace_id);
            if !policy.use_memory || policy.policy_epoch != epoch {
                return None;
            }
            let refs: Vec<peer_protocol::memory::MemoryRef> =
                serde_json::from_value(source["refs"].clone()).ok()?;
            let workspace = crate::ProjectRegistry::new(data_home)
                .get(workspace_id)
                .ok()??;
            if !crate::memory::proposal::refs_current(
                data_home,
                workspace_id,
                Path::new(&workspace.path),
                &refs,
            ) || crate::matter::MatterService::new(data_home)
                .admits_memory(&refs)
                .is_err()
            {
                return None;
            }
            Some(refs)
        })();
        if continuity_memory_free || admitted_refs.is_some() {
            continuity_refs = admitted_refs.unwrap_or_default();
            continuity_summary = [
                marker["summary"].as_str(),
                marker["handoffContent"].as_str(),
                history_messages[boundary]["content"].as_str(),
            ]
            .into_iter()
            .flatten()
            .map(str::trim)
            .find(|s| !s.is_empty())
            .map(str::to_owned);
        }
        compaction_epoch = marker["historySelection"]["compactionEpoch"]
            .as_u64()
            .unwrap_or(0);

        let mut out = Vec::new();
        if let Some(retained_ids) = marker["historySelection"]["retainedMessageIds"].as_array() {
            let wanted: HashSet<&str> = retained_ids.iter().filter_map(Value::as_str).collect();
            for msg in &history_messages[..boundary] {
                if let Some(id) = msg["id"].as_str()
                    && wanted.contains(id)
                {
                    out.push(msg);
                }
            }
        }
        out.extend(history_messages[boundary + 1..].iter());
        out
    } else {
        history_messages.iter().collect()
    };

    let own_global_conversation = BotProfileStore::new(data_home)
        .read(workspace_id)
        .is_some_and(|p| {
            p.is_global() && p.agent_conversation_id.as_deref() == Some(conversation_id)
        });
    let filtered: Vec<&Value> = selected
        .into_iter()
        .filter(|message| {
            history::model_row(message)
                && (message["meta"]["crossProjectObservation"] != true || own_global_conversation)
        })
        .rev()
        .take(MAX_BOT_HISTORY_MESSAGES)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();

    let mut live_messages = Vec::with_capacity(filtered.len());
    let mut committed_message_ids = Vec::with_capacity(filtered.len());
    for m in filtered {
        if m["role"].as_str() == Some("user") {
            if let Some(projected) = crate::attachments::project_user_message_for_model_in_workspace(
                data_home,
                workspace_id,
                m,
            ) {
                live_messages.push(projected);
                committed_message_ids.push(m["id"].as_str().map(str::to_owned));
            }
        } else {
            let raw = m["content"].as_str().unwrap_or("");
            let cleaned = neutralize_tool_call_syntax(&strip_literal_tool_call_blocks(raw));
            if cleaned.trim().is_empty() {
                continue;
            }
            let content = crate::turn_action::inject_host_fact(&cleaned, &m["meta"]);
            let mut projected = json!({"role": m["role"], "content": content});
            if history::public_observation_reply(m) {
                projected["meta"] = m["meta"].clone();
                projected["kind"] = m["kind"].clone();
                projected["memorySourceAdmission"] = json!("blocked");
            }
            live_messages.push(projected);
            committed_message_ids.push(m["id"].as_str().map(str::to_owned));
        }
    }

    LoadedBotHistory {
        continuity_summary,
        continuity_memory_free,
        continuity_refs,
        compaction_epoch,
        live_messages,
        committed_message_ids,
    }
}

/// A queued input or an explicit retry may have been committed before newer
/// conversation facts. End the model request with the input this turn owns.
pub(super) fn reposition_committed_user_input_if_present(
    live_messages: &mut Vec<Value>,
    committed_message_ids: &mut Vec<Option<String>>,
    anchor_id: &str,
) -> bool {
    let Some(pos) = committed_message_ids
        .iter()
        .position(|id| id.as_deref() == Some(anchor_id))
    else {
        return false;
    };
    if pos + 1 < live_messages.len() {
        let msg = live_messages.remove(pos);
        let id = committed_message_ids.remove(pos);
        live_messages.push(msg);
        committed_message_ids.push(id);
    }
    true
}

pub(super) fn prepare_summary_messages(messages: &[Value]) -> Vec<Value> {
    let mut expanded = Vec::new();
    let mut tool_calls_by_id = HashSet::new();
    for msg in messages {
        match msg["role"].as_str() {
            Some("user") => {
                if let Some(parts) = msg["content"].as_array() {
                    let mut text_parts = Vec::new();
                    let mut img_count = 0usize;
                    for p in parts {
                        if let Some(t) = p["text"].as_str() {
                            text_parts.push(t.to_owned());
                        } else if p["type"] == "image_url" {
                            img_count += 1;
                        }
                    }
                    if img_count > 0 {
                        text_parts.push(format!("[{img_count} image attachment(s)]"));
                    }
                    expanded.push(json!({ "role": "user", "content": text_parts.join("\n") }));
                } else {
                    expanded.push(msg.clone());
                }
            }
            Some("assistant") => {
                if let Some(calls) = msg["toolCalls"].as_array().filter(|a| !a.is_empty()) {
                    if let Some(txt) = msg["content"].as_str().filter(|s| !s.trim().is_empty()) {
                        expanded.push(json!({ "role": "assistant", "content": txt }));
                    }
                    // Group::project requires each tool message to pair cleanly 1:1 with a
                    // single-call assistant record; record all calls before matching later tool rows.
                    for call in calls {
                        if let Some(id) = call["id"].as_str() {
                            tool_calls_by_id.insert(id.to_owned());
                        }
                        expanded.push(json!({
                            "role": "assistant",
                            "content": Value::Null,
                            "toolCalls": [call.clone()],
                        }));
                    }
                } else {
                    expanded.push(msg.clone());
                }
            }
            Some("tool") => {
                let id = msg["toolCallId"].as_str().unwrap_or("");
                if !id.is_empty() && tool_calls_by_id.contains(id) {
                    // Reorder any interleaved tool responses directly behind their single call.
                    if let Some(pos) = expanded.iter().rposition(|entry| {
                        entry["role"] == "assistant"
                            && entry["toolCalls"][0]["id"].as_str() == Some(id)
                    }) {
                        expanded.insert(pos + 1, msg.clone());
                    }
                }
            }
            _ => {}
        }
    }
    // Strip any assistant tool call without a paired tool response so Group::project stays valid.
    let present_tools: HashSet<String> = expanded
        .iter()
        .filter(|m| m["role"] == "tool")
        .filter_map(|m| m["toolCallId"].as_str().map(str::to_owned))
        .collect();
    expanded
        .into_iter()
        .filter(|m| {
            !(m["role"] == "assistant"
                && m["toolCalls"]
                    .as_array()
                    .and_then(|a| a.first())
                    .and_then(|c| c["id"].as_str())
                    .is_some_and(|id| !present_tools.contains(id)))
        })
        .collect()
}

//! Compatibility projection for consumers using the message-id cursor.
use super::{db, projection::Main};
use crate::ReadConversationOptions;
use peer_store::QuietWindow;
use serde_json::{Value, json};

pub(crate) enum Decoded {
    Message(Value),
    /// Known internal kernel/outbox record that stays audited in SQLite but
    /// does not project to a visible chat bubble.
    Skip,
    /// Unknown or future entity/purpose pair requiring a client upgrade.
    Unsupported,
}

pub(crate) fn decode(workspace: &str, row: Value) -> Decoded {
    let p = &row["payload"];
    let Some(entity) = row["entityKind"].as_str() else {
        return Decoded::Unsupported;
    };
    let Some(purpose) = row["purpose"].as_str() else {
        return Decoded::Unsupported;
    };
    let mut out = match (entity, purpose) {
        ("legacy", "history")
        | ("digest", "summary")
        | ("lifecycle", "welcome" | "readme" | "resume" | "routine") => p["message"].clone(),
        ("input", "input")
            if matches!(
                p["surface"].as_str(),
                Some("decision_gate" | "autonomous_wake")
            ) =>
        {
            return Decoded::Skip;
        }
        ("input", "input") if p["message"].is_object() => p["message"].clone(),
        ("input", "input") => {
            json!({"kind":"user_input","role":"user","inputId":p["input"],"content":p["text"],"matterId":p["matterId"]})
        }
        ("attempt", "answer" | "stopped") if p["message"].is_object() => p["message"].clone(),
        ("attempt", "answer") => {
            json!({"kind":"agent_reply","role":"assistant","attemptId":p["attemptId"],"replyTo":p["replyTo"],"content":p["text"]})
        }
        ("attempt", "configuration_hold") => {
            json!({"kind":"system_card","role":"assistant","card":"agent_unavailable","createdAt":p["createdAt"],"replyTo":p["replyTo"],"meta":{"attemptId":row["entityId"],"errorCode":"config_lock_busy","inputAdmissionHeld":true},"content":"本机模型配置暂被占用，消息已保存。"})
        }
        ("attempt", "failure") => {
            let Some(anchor) = row["inputAnchor"].as_str() else {
                return Decoded::Unsupported;
            };
            let meta = json!({
                "attemptId": row["entityId"],
                "errorCode": p["causeCode"],
                "diagnostic": p,
                "identityCheck":row["identityCheck"],
            });
            let content = p["userSafeMessage"].clone();
            let turn_id = row["turnId"].as_str().unwrap_or("");
            let card_id = if turn_id.is_empty() {
                format!(
                    "card:agent_unavailable:{}",
                    row["id"].as_str().unwrap_or("")
                )
            } else {
                format!("card:agent_unavailable:{turn_id}")
            };
            let actions = if turn_id.is_empty() || p["retryable"] != true {
                json!([])
            } else {
                json!([{
                    "id": "retry",
                    "channel": "project-agent:retry",
                    "payload": {
                        "workspaceId": workspace,
                        "turnId": turn_id,
                    }
                }])
            };
            json!({
                "kind": "system_card",
                "role": "assistant",
                "card": "agent_unavailable",
                "turnId": row["turnId"],
                "createdAt": row["failedAt"],
                "replyTo": [anchor],
                "meta": meta,
                "content": content,
                "cards": [{
                    "cardId": card_id,
                    "kind": "agent_unavailable",
                    "content": content,
                    "actions": actions,
                }],
            })
        }
        ("boundary", "admission" | "reset" | "handoff") => {
            json!({"kind":peer_protocol::CONTEXT_BOUNDARY_KIND,"role":"assistant","boundaryReason":purpose,"content":if purpose == "reset" {"新对话"} else {p["summary"].as_str().filter(|_| purpose=="handoff").unwrap_or_default()},"nativeSessionGeneration":p["generation"]})
        }
        ("result", name) if name == "reply" || name.starts_with("amendment/v") => {
            let mut reply = json!({"kind":"agent_reply","role":"assistant","content":p["summary"],"resultId":row["entityId"]});
            if let Some(anchor) = p["anchor"].as_str() {
                reply["replyTo"] = json!([anchor])
            }
            reply
        }
        ("decision_gate", "card")
        | ("gate", "escalation" | "question")
        | ("legacy_receipt", "emit_decision_gate") => {
            let gate = if entity == "decision_gate" {
                p["card"]["gateId"].as_str()
            } else {
                p["gate"].as_str().or_else(|| p["gateId"].as_str())
            };
            let (Some(matter_id), Some(gate_id)) = (
                p["matterId"].as_str().filter(|s| !s.is_empty()),
                gate.filter(|s| !s.is_empty()),
            ) else {
                return Decoded::Skip;
            };
            let reference = json!({"workspaceId":workspace,"matterId":matter_id,"gateId":gate_id});
            json!({"kind":"system_card","role":"assistant","card":"decision_gate","content":"",
 "cards":[{"cardId":row["id"],"kind":"decision_gate","actions":[{"id":"open_matter","payload":reference}]}]})
        }
        ("delivery", "card") => {
            let mut card = p["card"].clone();
            if !card.is_object() {
                return Decoded::Skip;
            }
            if card["cardId"].as_str().is_none_or(|s| s.trim().is_empty()) {
                card["cardId"] = row["id"].clone();
            }
            card["kind"] = json!("matter_delivery");
            card["matterId"] = p["matterId"].clone();
            card["activityId"] = p["activityId"].clone();
            json!({"kind":"system_card","role":"assistant","cards":[card],"content":""})
        }
        ("legacy_receipt", "emit_delivery_light_card") => {
            let (Some(matter_id), Some(activity_id)) = (
                p["matterId"].as_str().filter(|s| !s.is_empty()),
                p["activityId"].as_str().filter(|s| !s.is_empty()),
            ) else {
                return Decoded::Skip;
            };
            json!({"kind":"system_card","role":"assistant","cards":[{"cardId":row["id"],"kind":"matter_delivery","matterId":matter_id,"activityId":activity_id}],"content":""})
        }
        ("gate", name) if name.starts_with("answered/v") => return Decoded::Skip,
        ("gate", name) if name.starts_with("reply/v") => {
            json!({"kind":"agent_reply","role":"assistant","content":p["text"],"gateId":p["gateId"],"matterId":p["matterId"]})
        }
        ("activity" | "reservation" | "wait" | "execution_unknown", "notice")
        | ("preparation", "cancelled") => return Decoded::Skip,
        _ => return Decoded::Unsupported,
    };
    if !out.is_object() {
        return Decoded::Unsupported;
    }
    if entity == "legacy"
        && let Some(old) = out["id"].as_str()
    {
        let Some(row_id) = row["id"].as_str() else {
            return Decoded::Unsupported;
        };
        let old_card = format!("card:question:reply:{old}");
        if let Some(cards) = out["cards"].as_array_mut() {
            for card in cards {
                if card["cardId"] == old_card {
                    card["cardId"] = json!(format!("card:question:reply:{row_id}"));
                }
            }
        }
    }
    if let Some(quote) = row.get("retryQuote")
        && out["kind"] == "agent_reply"
        && out["replyTo"]
            .as_array()
            .is_some_and(|refs| refs.contains(&quote[0]))
    {
        out["quoteRefs"] = quote.clone();
    }
    out["id"] = row["id"].clone();
    out["conversationId"] = row["conversation"].clone();
    if out["createdAt"].is_null() {
        out["createdAt"] = p["createdAt"].clone()
    }
    Decoded::Message(out)
}

pub(crate) fn message(workspace: &str, row: Value) -> Option<Value> {
    match decode(workspace, row) {
        Decoded::Message(out) => Some(out),
        Decoded::Skip | Decoded::Unsupported => None,
    }
}

fn collect_reply_to_refs(messages: &[Value]) -> Vec<String> {
    let mut refs = std::collections::BTreeSet::new();
    for m in messages {
        for arr in [
            m.get("replyTo").and_then(Value::as_array),
            m.get("meta")
                .and_then(|meta| meta.get("replyTo"))
                .and_then(Value::as_array),
        ]
        .into_iter()
        .flatten()
        {
            for item in arr {
                if let Some(s) = item.as_str().filter(|s| !s.is_empty()) {
                    refs.insert(s.to_owned());
                }
            }
        }
    }
    refs.into_iter().collect()
}

fn strip_reply_to_field(
    obj: &mut serde_json::Map<String, Value>,
    hidden: &std::collections::HashSet<String>,
) {
    let Some(arr) = obj.get("replyTo").and_then(Value::as_array) else {
        return;
    };
    if !arr
        .iter()
        .any(|v| v.as_str().is_some_and(|s| hidden.contains(s)))
    {
        return;
    }
    let filtered: Vec<Value> = arr
        .iter()
        .filter(|v| !v.as_str().is_some_and(|s| hidden.contains(s)))
        .cloned()
        .collect();
    if filtered.is_empty() {
        obj.remove("replyTo");
    } else {
        obj.insert("replyTo".into(), Value::Array(filtered));
    }
}

fn strip_hidden_reply_to(messages: &mut [Value], hidden: &std::collections::HashSet<String>) {
    if hidden.is_empty() {
        return;
    }
    for m in messages {
        let Some(obj) = m.as_object_mut() else {
            continue;
        };
        strip_reply_to_field(obj, hidden);
        if let Some(meta) = obj.get_mut("meta").and_then(Value::as_object_mut) {
            strip_reply_to_field(meta, hidden);
        }
    }
}

pub fn window(
    k: &db::MatterKernelV10,
    main: Main<'_>,
    opts: &ReadConversationOptions,
    quiet: &mut QuietWindow,
) -> Value {
    let rounds =
        |id: &str| k.settled_foreground_process(main.workspace, main.bot, main.logical, id);
    if let Some(id) = opts.process_for.as_deref() {
        let Ok(Some(process)) = rounds(id) else {
            if let Ok(snap) = k.interaction_snapshot(main.workspace, main.bot, main.logical, None)
                && let Ok(row) = snap.message(id)
                && row["entityKind"] == "legacy"
                && let Ok(Some(link)) = snap.linked_turn(&row)
                && let (Some(mut reply), Some(turn)) =
                    (message(main.workspace, row), message(main.workspace, link))
            {
                reply["turnId"] = turn["id"].clone();
                return json!({"ok":true,"conversationId":main.logical,"processMessageId":id,"messages":[turn,reply]});
            }
            return json!({"ok":false,"code":"NOT_FOUND"});
        };
        let safe: Vec<_> = process
            .rounds
            .iter()
            .map(|r| {
                let calls: Vec<_> = r["toolCalls"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(|c| {
                        let mut call = serde_json::Map::new();
                        for key in [
                            "toolCallId",
                            "name",
                            "input",
                            "result",
                            "evidenceRef",
                            "status",
                            "startedAtMs",
                            "endedAtMs",
                            "durationMs",
                            "trace",
                            "capabilityId",
                            "effectStatus",
                            "dispatchOutcome",
                        ] {
                            if let Some(value) = c.get(key)
                                && !value.is_null()
                            {
                                call.insert(key.to_owned(), value.clone());
                            }
                        }
                        Value::Object(call)
                    })
                    .collect();
                json!({ "toolCalls": calls })
            })
            .collect();
        let mut meta = serde_json::Map::new();
        meta.insert("traceSummary".to_owned(), json!(process.summary));
        if let Some(started_at) = process.started_at {
            meta.insert(
                "diagnosticTiming".to_owned(),
                json!({ "startedAt": started_at }),
            );
        }
        let turn = json!({
            "kind": "agent_turn",
            "id": process.turn,
            "turnId": process.turn,
            "rounds": safe,
            "traceModelSpans": process.spans,
            "meta": Value::Object(meta),
        });
        let mut messages = vec![turn];
        if let Ok(snap) = k.interaction_snapshot(main.workspace, main.bot, main.logical, None)
            && let Ok(row) = snap.message(id)
            && let Some(mut reply) = message(main.workspace, row)
        {
            reply["turnId"] = json!(process.turn);
            messages.push(reply);
        }
        return json!({
            "ok": true,
            "conversationId": main.logical,
            "processMessageId": id,
            "messages": messages,
        });
    }
    let before = opts.before.as_deref().filter(|id| !id.is_empty());
    let limit = opts.limit.unwrap_or(50).clamp(1, 100);
    // Explicit kind queries may inspect the internal boundary itself. Default
    // chat windows count real rows even after a long series of runtime changes.
    let window = if opts.kinds.is_some() && !opts.presentation_only {
        k.read_conversation_window(main.workspace, main.bot, main.logical, before, limit)
    } else {
        k.read_filtered_conversation_window(
            main.workspace,
            main.bot,
            main.logical,
            before,
            limit,
            |row| {
                if row["entityKind"] != "boundary" {
                    return true;
                }
                match decode(main.workspace, row.clone()) {
                    Decoded::Message(m) => crate::is_visible_bot_message(&m),
                    Decoded::Skip => false,
                    Decoded::Unsupported => true,
                }
            },
        )
    };
    let page = match window {
        Ok(p) => p,
        Err(db::Error::Fenced | db::Error::Sql(rusqlite::Error::QueryReturnedNoRows)) => {
            return json!({"ok":false,"code":"NOT_FOUND"});
        }
        Err(_) => return json!({"ok":false,"code":"HistoricalSourceUnavailable"}),
    };
    match k.quiet_background_turns(main.workspace, main.bot, main.logical) {
        Ok(rows) => quiet.turns.extend(rows),
        Err(_) => quiet.degraded = true,
    }
    let mut messages = Vec::new();
    let mut cursor = None;
    for row in page.messages {
        if page.has_more && cursor.is_none() {
            cursor = row["id"].as_str().map(str::to_owned);
        }
        let mut m = match decode(main.workspace, row) {
            Decoded::Message(m) => m,
            Decoded::Skip => continue,
            Decoded::Unsupported => return json!({"ok":false,"code":"UPGRADE_REQUIRED"}),
        };
        if m["kind"] == "agent_turn" {
            quiet.turns.push(m.clone())
        }
        if (opts.presentation_only || opts.view.as_deref() == Some("interactions"))
            && !crate::is_visible_bot_message(&m)
        {
            continue;
        }
        if opts
            .kinds
            .as_ref()
            .is_some_and(|kinds| !kinds.iter().any(|v| m["kind"] == *v))
        {
            continue;
        }
        if m["kind"] == "agent_reply"
            && let Some(id) = m["id"].as_str()
            && let Ok(Some(process)) = rounds(id)
        {
            let steps = crate::direct_steps::project(&process.rounds);
            if !steps.is_empty() {
                m["directSteps"] = json!(steps);
            }
        }
        messages.push(m)
    }
    let reply_refs = collect_reply_to_refs(&messages);
    if !reply_refs.is_empty() {
        match k.hidden_internal_input_refs(main.logical, &reply_refs) {
            Ok(hidden) => strip_hidden_reply_to(&mut messages, &hidden),
            Err(_) => return json!({"ok":false,"code":"HistoricalSourceUnavailable"}),
        }
    }
    quiet.first = messages
        .first()
        .and_then(|m| m["createdAt"].as_str())
        .map(str::to_owned);
    quiet.has_more = page.has_more;
    let version = crate::sha256_json(&json!([main.logical, before, messages, cursor]));
    if opts.source_version.as_deref() == Some(&version) {
        return json!({"ok":true,"status":"unchanged","conversationId":main.logical,"logicalConversationId":main.logical,"sourceVersion":version});
    }
    json!({"ok":true,"conversationId":main.logical,"logicalConversationId":main.logical,
        "messages":messages,"cards":messages.iter().filter_map(|m|m["cards"].as_array()).flatten().collect::<Vec<_>>(),"nextCursor":cursor,"hasMore":page.has_more,"sourceVersion":version})
}

pub(crate) fn interactions(
    home: &std::path::Path,
    k: &db::MatterKernelV10,
    main: Main<'_>,
    opts: &ReadConversationOptions,
    quiet: &mut QuietWindow,
) -> Value {
    let mut read = || -> db::Result<Value> {
        let limit = opts.limit.unwrap_or(50).clamp(1, 100);
        let before = opts.before.as_deref().filter(|v| !v.is_empty());
        let mut snapshot =
            k.interaction_snapshot(main.workspace, main.bot, main.logical, before)?;
        if let Some(id) = before {
            let row = snapshot.message(id)?;
            quiet.before = match decode(main.workspace, row.clone()) {
                Decoded::Message(boundary) => boundary["createdAt"].as_str().map(str::to_owned),
                Decoded::Skip => row["payload"]["createdAt"].as_str().map(str::to_owned),
                Decoded::Unsupported => return Err(db::Error::Corrupt),
            };
        }
        let mut selected = Vec::new();
        let mut turns = std::collections::HashMap::new();
        let mut more = false;
        while let Some(row) = snapshot.previous()? {
            let mut m = match decode(main.workspace, row.clone()) {
                Decoded::Message(m) => m,
                Decoded::Skip => continue,
                Decoded::Unsupported => return Err(db::Error::Invalid),
            };
            if !crate::is_visible_bot_message(&m) {
                continue;
            }
            if selected.len() == limit {
                more = true;
                break;
            }
            if let Some(turn) = snapshot.linked_turn(&row)? {
                let turn = message(main.workspace, turn).ok_or(db::Error::Invalid)?;
                let id = turn["id"].as_str().ok_or(db::Error::Invalid)?.to_string();
                if let Some(mut public) =
                    crate::bot_interactions::project(home, main.workspace, turn).turn
                {
                    public["turnId"] = json!(id);
                    m["turnId"] = json!(id);
                    turns.insert(id, public);
                }
            }
            if let Some(group) = row.get("collapsedDuplicates") {
                m["meta"]["collapsedDuplicates"] = group.clone();
            }
            if opts.accept_fragments {
                m = crate::bot_interactions::project(home, main.workspace, m)
                    .visible
                    .ok_or(db::Error::Invalid)?;
            } else if let Some(fields) = m.as_object_mut() {
                fields.remove("rounds");
            }
            if m["kind"] == "agent_reply"
                && let Some(id) = m["id"].as_str()
                && let Some(process) =
                    k.settled_foreground_process(main.workspace, main.bot, main.logical, id)?
            {
                if let Some(details) = process.reply_details.as_object()
                    && (m["meta"].is_null() || m["meta"].is_object())
                {
                    for (key, value) in details {
                        m["meta"][key] = value.clone();
                    }
                }
                let steps = crate::direct_steps::project(&process.rounds);
                if !steps.is_empty() {
                    m["directSteps"] = json!(steps);
                }
            }
            selected.push(m);
        }
        selected.reverse();
        // The terminal attempt still owns delivery and retry. Only annotate a
        // matching original input, never a quote, queued stub or assistant row.
        let inputs: Vec<_> = selected
            .iter()
            .filter(|m| m["kind"] == "user_input" && m["role"] == "user")
            .filter_map(|m| Some((m["inputId"].as_str()?, m["id"].as_str()?)))
            .collect();
        let stops = snapshot.protected_command_stops(&inputs)?;
        let issues = snapshot.handoff_issues(&inputs)?;
        for m in &mut selected {
            if let Some(stop) = m["id"].as_str().and_then(|id| stops.get(id)) {
                m["failure"] = json!({
                    "failureStage":"acp_turn", "causeCode":"protected_command_denied",
                    "diagnosticId":stop.diagnostic_id, "retryable":false
                });
                if let Some(block) = stop.command_block {
                    m["failure"]["commandBlock"] = json!(block);
                }
                if let Some(steps) = stop.tool_steps {
                    m["failure"]["toolSteps"] = json!(steps);
                }
            } else if let Some((id, issue)) = m["id"].as_str().and_then(|id| issues.get(id)) {
                m["failure"] = json!({
                    "failureStage":"model_handoff","causeCode":"model_handoff_interrupted",
                    "diagnosticId":id,"handoffIssue":issue
                });
            }
        }
        let reply_refs = collect_reply_to_refs(&selected);
        if !reply_refs.is_empty() {
            let hidden = snapshot.hidden_internal_input_refs(&reply_refs)?;
            strip_hidden_reply_to(&mut selected, &hidden);
        }
        let cursor = selected
            .first()
            .filter(|_| more)
            .and_then(|m| m["id"].as_str());
        quiet.first = selected
            .first()
            .and_then(|m| m["createdAt"].as_str())
            .map(str::to_owned);
        quiet.has_more = more;
        match k.quiet_background_turns(main.workspace, main.bot, main.logical) {
            Ok(rows) => quiet.turns.extend(rows),
            Err(_) => quiet.degraded = true,
        }
        let messages = crate::directory::present_interactions(&selected, &turns);
        let revision = snapshot.source_revision()?;
        let mut page = json!({"ok":true,"conversationId":main.logical,"logicalConversationId":main.logical,"messages":messages,"nextCursor":cursor,"hasMore":more,"sourceRevision":revision});
        if before.is_none() {
            let (rows, total, blocked) = snapshot.pending_inputs()?;
            page["pendingInputsTruncated"] = json!(total > rows.len());
            page["pendingInputsTotal"] = json!(total);
            page["pendingInputs"]=Value::Array(rows.into_iter().map(|m|{
                let mut chars=m["content"].as_str().unwrap_or_default().chars();
                let mut text:String=chars.by_ref().take(4096).collect();
                if chars.next().is_some(){text.push('…')}
                json!({"inputId":m["inputId"],"createdAt":m["createdAt"],"text":text,"surface":m["surface"],"threadTarget":crate::matter::ConversationThreadTarget::default()})
            }).collect());
            if blocked > 0 {
                page["deliveryBlocker"] = json!(crate::input_delivery::InputDeliveryBlocker::new(
                    crate::input_delivery::InputDeliveryStage::Model,
                    "MODEL_UNAVAILABLE",
                    Some(blocked)
                ));
            }
        }
        let version = crate::sha256_json(&json!([
            main.logical,
            before,
            messages,
            cursor,
            page["pendingInputs"],
            page["pendingInputsTotal"],
            page["deliveryBlocker"]["pendingCount"]
        ]));
        if opts.source_version.as_deref() == Some(&version) {
            return Ok(
                json!({"ok":true,"status":"unchanged","conversationId":main.logical,"logicalConversationId":main.logical,"sourceVersion":version,"sourceRevision":revision,"deliveryBlocker":page["deliveryBlocker"]}),
            );
        }
        page["sourceVersion"] = json!(version);
        Ok(page)
    };
    match read() {
        Ok(page) => page,
        Err(db::Error::Fenced) => json!({"ok":false,"code":"NOT_FOUND"}),
        Err(_) => json!({"ok":false,"code":"HistoricalSourceUnavailable"}),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use db::{Fence, InputAdmission, MatterKernelV10, Operation, Transition};
    use peer_protocol::runtime_harness::{LockedConversationRuntime, RuntimeBinding, RuntimeKind};

    #[test]
    fn public_projections_strip_hidden_internal_wake_reply_to_while_preserving_real_user_refs() {
        let dir = tempfile::tempdir().unwrap();
        let mut k = MatterKernelV10::open_isolated(dir.path()).unwrap();
        let fence = Fence {
            workspace: "w",
            owner: "host-1",
            generation: 1,
            now: 100,
        };
        let logical = k.initialize_workspace(fence, 60_000, "bot").unwrap();
        let admission = InputAdmission {
            memory_epoch: None,
            memory_admission: Value::Null,
            bot: "bot".into(),
            generation: 0,
            policy_revision: 1,
            provider_digest: "0".repeat(64),
            locked: LockedConversationRuntime {
                kind: RuntimeKind::Peer,
                instance_id: "peer".into(),
                manifest_id: "peer".into(),
                account_scope_fingerprint: "peer-local".into(),
                locked_at: "2026-12-18T00:00:00Z".into(),
                handoff_origin: None,
            },
            binding: RuntimeBinding {
                kind: RuntimeKind::Peer,
                ..Default::default()
            },
        };

        // 1. Real visible user input + assistant reply -> replyTo MUST be preserved.
        let user_attempt = k
            .enqueue_admitted_input(
                Operation {
                    key: "in-real",
                    fence,
                },
                &logical,
                "user-1",
                "真实用户提问",
                None,
                Some(&admission),
            )
            .unwrap();
        let mut claimed_user = k
            .claim_next_due_input(
                Operation {
                    key: "claim-real",
                    fence: Fence { now: 101, ..fence },
                },
                &logical,
                60_000,
            )
            .unwrap()
            .unwrap();
        assert_eq!(claimed_user.attempt_id, user_attempt);
        k.transition_attempt(
            Operation {
                key: "run-real",
                fence: Fence { now: 102, ..fence },
            },
            &claimed_user.attempt_id,
            claimed_user.version,
            Transition::Running("turn-user-1"),
        )
        .unwrap();
        claimed_user.version += 1;
        let user_reply_id = k
            .commit_turn_answer(
                Operation {
                    key: "ans-real",
                    fence: Fence { now: 103, ..fence },
                },
                "bot",
                &logical,
                &claimed_user,
                "收到你的真实问题。",
            )
            .unwrap();

        // 2. Hidden internal `decision_gate` wake input + visible reply -> replyTo MUST be stripped.
        k.initialize_run(
            Operation {
                key: "init-m1",
                fence: Fence { now: 105, ..fence },
            },
            &logical,
            db::Run {
                matter: "m-1",
                run: "r-1",
                epoch: 0,
                version: 1,
            },
            "sess-1",
            &json!({
                "deliveryContract": "research_report",
                "executionMode": "read_only",
                "isolation": "none",
            }),
            60_000,
        )
        .unwrap();
        let gate_attempt = k
            .enqueue_autonomous_gate_resume(
                Operation {
                    key: "in-gate-wake",
                    fence: Fence { now: 110, ..fence },
                },
                "bot",
                &logical,
                "m-1",
                "gate-resume:g1:v2",
                "[Decision Gate Answered] continue",
                &admission,
            )
            .unwrap();
        let mut claimed_gate = k
            .claim_next_due_input(
                Operation {
                    key: "claim-gate",
                    fence: Fence { now: 111, ..fence },
                },
                &logical,
                60_000,
            )
            .unwrap()
            .unwrap();
        assert_eq!(claimed_gate.attempt_id, gate_attempt);
        k.transition_attempt(
            Operation {
                key: "run-gate",
                fence: Fence { now: 112, ..fence },
            },
            &claimed_gate.attempt_id,
            claimed_gate.version,
            Transition::Running("turn-gate-1"),
        )
        .unwrap();
        claimed_gate.version += 1;
        let gate_reply_id = k
            .commit_turn_answer(
                Operation {
                    key: "ans-gate",
                    fence: Fence { now: 113, ..fence },
                },
                "bot",
                &logical,
                &claimed_gate,
                "拍板后已恢复并完成汇报。",
            )
            .unwrap();

        // 3. Hidden internal `autonomous_wake` input + visible final reply -> replyTo MUST be stripped.
        let (auto_wake_input_ref, auto_reply_id) = {
            use rusqlite::params;
            use sha2::{Digest, Sha256};

            let conn = rusqlite::Connection::open(dir.path().join("candidate.sqlite")).unwrap();
            let next_seq: i64 = conn
                .query_row(
                    "SELECT next_seq FROM logical_conversations WHERE logical_conversation_id=?",
                    [&logical],
                    |r| r.get(0),
                )
                .unwrap();
            let wake_in_id = "msg-auto-wake-input-1".to_owned();
            let wake_in_body = json!({
                "input": "auto-wake:res-1",
                "text": "[Autonomous Progression Wake] step 2 settled",
                "createdAt": "2026-12-18T00:00:01Z",
                "surface": "autonomous_wake",
            })
            .to_string();
            let wake_in_digest = format!("{:x}", Sha256::digest(wake_in_body.as_bytes()));
            conn.execute(
                "INSERT INTO timeline_outbox(deterministic_message_id,entity_kind,entity_id,purpose,target_logical_conversation_id,seq,payload_json,payload_digest,state,next_due_at)
                 VALUES(?1,'input','ent-auto-1','input',?2,?3,?4,?5,'pending',0)",
                params![wake_in_id, logical, next_seq, wake_in_body, wake_in_digest],
            )
            .unwrap();
            let wake_ans_id = "msg-auto-wake-answer-1".to_owned();
            let wake_ans_body = json!({
                "text": "两步已全部完成并核实。",
                "replyTo": [wake_in_id],
                "attemptId": "att-auto-1",
                "createdAt": "2026-12-18T00:00:02Z",
                "message": {
                    "id": wake_ans_id,
                    "role": "assistant",
                    "kind": "agent_reply",
                    "content": "两步已全部完成并核实。",
                    "replyTo": [wake_in_id],
                    "meta": {
                        "replyTo": [wake_in_id],
                        "surfacing": "message"
                    },
                    "createdAt": "2026-12-18T00:00:02Z"
                }
            })
            .to_string();
            let wake_ans_digest = format!("{:x}", Sha256::digest(wake_ans_body.as_bytes()));
            conn.execute(
                "INSERT INTO timeline_outbox(deterministic_message_id,entity_kind,entity_id,purpose,target_logical_conversation_id,seq,payload_json,payload_digest,state,next_due_at)
                 VALUES(?1,'attempt','att-auto-1','answer',?2,?3,?4,?5,'pending',0)",
                params![wake_ans_id, logical, next_seq + 1, wake_ans_body, wake_ans_digest],
            )
            .unwrap();
            conn.execute(
                "UPDATE logical_conversations SET next_seq=?1 WHERE logical_conversation_id=?2",
                params![next_seq + 2, logical],
            )
            .unwrap();
            (wake_in_id, wake_ans_id)
        };

        // Flush all timeline outbox rows to acked so both window() and interactions() read them.
        let main = Main {
            workspace: "w",
            bot: "bot",
            logical: &logical,
        };
        while k
            .commit_next_timeline_item(Fence { now: 120, ..fence }, &logical)
            .unwrap()
            .is_some()
        {}

        // Verify SQLite audit lineage in turn_attempts.input_ref is untouched.
        let snap = k
            .read_bot_projection_snapshot("w", "bot", &logical, None, 32)
            .unwrap();
        let stored_gate_attempt = snap
            .attempts
            .iter()
            .find(|a| a.attempt_id == gate_attempt)
            .unwrap();
        assert_eq!(stored_gate_attempt.input_ref, claimed_gate.input_ref);
        assert!(
            k.hidden_internal_input_refs(
                &logical,
                &[
                    claimed_user.input_ref.clone(),
                    claimed_gate.input_ref.clone(),
                    auto_wake_input_ref.clone(),
                ],
            )
            .unwrap()
            .len()
                == 2
        );

        let opts = ReadConversationOptions::default();
        let win = window(&k, main, &opts, &mut QuietWindow::default());
        let inter = interactions(dir.path(), &k, main, &opts, &mut QuietWindow::default());

        for (label, page) in [("window", &win), ("interactions", &inter)] {
            let msgs = page["messages"].as_array().unwrap();
            let real_reply = msgs
                .iter()
                .find(|m| m["id"].as_str() == Some(user_reply_id.as_str()))
                .expect("real user reply");
            assert_eq!(
                real_reply["replyTo"],
                json!([claimed_user.input_ref]),
                "{label}: real user replyTo must remain intact"
            );

            for (kind, reply_id) in [
                ("decision_gate", gate_reply_id.as_str()),
                ("autonomous_wake", auto_reply_id.as_str()),
            ] {
                let reply = msgs
                    .iter()
                    .find(|m| m["id"].as_str() == Some(reply_id))
                    .unwrap_or_else(|| panic!("{label}: missing {kind} reply {reply_id}"));
                assert!(
                    reply.get("replyTo").is_none(),
                    "{label}: hidden {kind} input_ref must be stripped from public replyTo: {reply}"
                );
                assert!(
                    reply
                        .get("meta")
                        .and_then(|meta| meta.get("replyTo"))
                        .is_none(),
                    "{label}: hidden {kind} input_ref must also be stripped from meta.replyTo: {reply}"
                );
            }
        }
    }
}

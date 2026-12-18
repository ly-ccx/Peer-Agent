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
            json!({"kind":"system_card","role":"assistant","card":"agent_unavailable",
            "turnId":row["turnId"],"createdAt":row["failedAt"],"replyTo":[anchor],"meta":{"attemptId":row["entityId"],"errorCode":p["causeCode"],"diagnostic":p},"content":p["userSafeMessage"]})
        }
        ("boundary", "admission" | "reset" | "handoff") => {
            json!({"kind":peer_protocol::CONTEXT_BOUNDARY_KIND,"role":"assistant","content":"","nativeSessionGeneration":p["generation"]})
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
        let safe:Vec<_>=process.rounds.iter().map(|r|{
            let calls:Vec<_>=r["toolCalls"].as_array().into_iter().flatten().map(|c|json!({"toolCallId":c["toolCallId"],"name":c["name"],"evidenceRef":c["evidenceRef"],"status":c["status"]})).collect();
            json!({"toolCalls":calls})
        }).collect();
        return json!({"ok":true,"conversationId":main.logical,"messages":[{"kind":"agent_turn","id":process.turn,"turnId":process.turn,"rounds":safe,"traceModelSpans":process.spans,"meta":{"traceSummary":process.summary}}]});
    }
    let before = opts.before.as_deref().filter(|id| !id.is_empty());
    let limit = opts.limit.unwrap_or(50).clamp(1, 100);
    let page =
        match k.read_conversation_window(main.workspace, main.bot, main.logical, before, limit) {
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
                let steps = crate::direct_steps::project(&process.rounds);
                if !steps.is_empty() {
                    m["directSteps"] = json!(steps);
                }
            }
            selected.push(m);
        }
        selected.reverse();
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

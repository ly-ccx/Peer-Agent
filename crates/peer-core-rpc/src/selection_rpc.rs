//! Selection Side-Chat & Drafts RPC domain handlers:
//! - `selection.quote`
//! - `selection.create_child`
//! - `selection.list_children`
//! - `selection.read_child`
//! - `selection.save_draft`
//!
//! Operates directly over `peer_store::ConversationStore` and active stream state
//! in `ClassicStreamRegistry`, retiring Electron's `@peer-agent/conversation-store`
//! dependency for side-chat references, child creation, and draft persistence.

use crate::{
    classic_conversations::emit_conversation_changed, protocol::RpcError, server::ServerContext,
    settings_rpc::atomic_write_private,
};
use chrono::Utc;
use peer_store::ConversationStore;
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{fs, path::Path};

const MAX_SELECTION_CHARACTERS: usize = 8000;
const MAX_REQUEST_ID_LEN: usize = 200;
const MAX_DRAFT_REFERENCES: usize = 5;
const MAX_HISTORY_BYTES: usize = 8 * 1024 * 1024;

fn code_err(code: &str) -> RpcError {
    RpcError {
        code: -32602,
        message: code.to_owned(),
        data: Some(json!({ "code": code })),
    }
}

fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    format!("{:x}", hasher.finalize())
}

#[derive(Debug, Clone)]
struct RuntimeState {
    conversation_id: String,
    content_revision: u64,
    status: &'static str,
    active_message_id: Option<String>,
}

fn resolve_runtime_state(
    ctx: &ServerContext,
    conversation_id: &str,
) -> Result<RuntimeState, &'static str> {
    let store = ConversationStore::new(&ctx.config.data_home);
    let meta = store
        .read_metadata(conversation_id)
        .ok()
        .and_then(|m| m.metadata)
        .ok_or("SOURCE_MISSING")?;
    let content_revision = meta["contentRevision"].as_u64().unwrap_or(0);
    if let Some((_stream_id, active_message_id)) =
        ctx.streams.active_for_conversation(conversation_id)
    {
        Ok(RuntimeState {
            conversation_id: conversation_id.to_owned(),
            content_revision,
            status: "running",
            active_message_id: Some(active_message_id),
        })
    } else {
        Ok(RuntimeState {
            conversation_id: conversation_id.to_owned(),
            content_revision,
            status: "idle",
            active_message_id: None,
        })
    }
}

fn splits_surrogate(utf16: &[u16], offset: usize) -> bool {
    if offset == 0 || offset >= utf16.len() {
        return false;
    }
    let before = utf16[offset - 1];
    let after = utf16[offset];
    (0xd800..=0xdbff).contains(&before) && (0xdc00..=0xdfff).contains(&after)
}

fn validate_selection_reference(
    selection: &Value,
    conversation_id: &str,
    message_id: &str,
    role: &str,
    revision: u64,
    text: &str,
) -> Result<Value, &'static str> {
    if !selection.is_object() {
        return Err("INVALID_SELECTION");
    }
    if !matches!(role, "user" | "assistant") {
        return Err("SOURCE_NOT_SELECTABLE");
    }
    if selection["conversationId"].as_str() != Some(conversation_id)
        || selection["messageId"].as_str() != Some(message_id)
        || selection["blockId"].as_str() != Some("content")
    {
        return Err("SOURCE_MISMATCH");
    }
    if selection["revision"].as_u64() != Some(revision) {
        return Err("SOURCE_VERSION_CHANGED");
    }
    let Some(start) = selection["start"]
        .as_u64()
        .and_then(|v| usize::try_from(v).ok())
    else {
        return Err("INVALID_SELECTION_RANGE");
    };
    let Some(end) = selection["end"]
        .as_u64()
        .and_then(|v| usize::try_from(v).ok())
    else {
        return Err("INVALID_SELECTION_RANGE");
    };
    let utf16: Vec<u16> = text.encode_utf16().collect();
    if end <= start
        || end > utf16.len()
        || splits_surrogate(&utf16, start)
        || splits_surrogate(&utf16, end)
    {
        return Err("INVALID_SELECTION_RANGE");
    }
    let exact_text =
        String::from_utf16(&utf16[start..end]).map_err(|_| "INVALID_SELECTION_RANGE")?;
    if exact_text.trim().is_empty() {
        return Err("EMPTY_SELECTION");
    }
    if exact_text.chars().count() > MAX_SELECTION_CHARACTERS {
        return Err("SELECTION_TOO_LARGE");
    }
    let source_text_hash = sha256_hex(text.as_bytes());
    if selection["exactText"].as_str() != Some(exact_text.as_str())
        || selection["sourceTextHash"].as_str() != Some(source_text_hash.as_str())
    {
        return Err("SOURCE_TEXT_CHANGED");
    }
    let text_hash = sha256_hex(exact_text.as_bytes());
    let id_seed = serde_json::to_string(&json!([
        conversation_id,
        message_id,
        "content",
        revision,
        start,
        end,
        text_hash
    ]))
    .map_err(|_| "INVALID_SELECTION")?;
    let id = sha256_hex(id_seed.as_bytes());
    Ok(json!({
        "schemaVersion": 1,
        "id": id,
        "sourceConversationId": conversation_id,
        "sourceMessageId": message_id,
        "blockId": "content",
        "sourceRevision": revision,
        "sourceRole": role,
        "start": start,
        "end": end,
        "exactText": exact_text,
        "textHash": text_hash,
        "sourceTextHash": source_text_hash,
    }))
}

fn sidecar_message_id(data_home: &Path, conversation_id: &str) -> Option<String> {
    let path = data_home
        .join("conversations")
        .join(format!("{conversation_id}.stream.json"));
    let raw = fs::read_to_string(path).ok()?;
    let val: Value = serde_json::from_str(&raw).ok()?;
    if val["version"].as_u64() == Some(1) {
        val["messageId"].as_str().map(str::to_owned)
    } else {
        None
    }
}

fn resolve_selection_in_history(
    data_home: &Path,
    conversation_id: &str,
    selection: &Value,
    runtime: &RuntimeState,
    messages: &[Value],
    content_revision: u64,
) -> Result<Value, &'static str> {
    if runtime.conversation_id != conversation_id
        || runtime.content_revision != content_revision
        || !matches!(runtime.status, "idle" | "running")
    {
        return Err("SOURCE_RUNTIME_UNKNOWN");
    }
    let target_msg_id = selection["messageId"]
        .as_str()
        .filter(|s| !s.is_empty())
        .ok_or("SOURCE_NOT_SELECTABLE")?;
    if sidecar_message_id(data_home, conversation_id).as_deref() == Some(target_msg_id) {
        return Err("SOURCE_NOT_COMMITTED");
    }
    if runtime.status == "running" && runtime.active_message_id.as_deref() == Some(target_msg_id) {
        return Err("SOURCE_NOT_COMMITTED");
    }
    let message = messages
        .iter()
        .find(|row| row["id"].as_str() == Some(target_msg_id))
        .ok_or("SOURCE_NOT_SELECTABLE")?;
    if selection["blockId"].as_str() != Some("content") {
        return Err("SOURCE_NOT_SELECTABLE");
    }
    let Some(content) = message["content"].as_str() else {
        return Err("SOURCE_NOT_SELECTABLE");
    };
    let role = message["role"].as_str().unwrap_or("");
    validate_selection_reference(
        selection,
        conversation_id,
        target_msg_id,
        role,
        content_revision,
        content,
    )
}

fn persist_selection_background_snapshot(
    data_home: &Path,
    conversation_id: &str,
    content_revision: u64,
    messages: &[Value],
    captured_at: &str,
    confirm_missing: bool,
) -> Result<String, &'static str> {
    let mut requires_missing_confirmation = false;
    let mut entries = Vec::new();
    for msg in messages {
        let role = msg["role"].as_str().unwrap_or("");
        if !matches!(role, "user" | "assistant") {
            continue;
        }
        let id = msg["id"].as_str().unwrap_or("");
        let content = msg["content"].as_str().unwrap_or("");
        if msg
            .get("attachments")
            .and_then(Value::as_array)
            .is_some_and(|a| !a.is_empty())
        {
            requires_missing_confirmation = true;
        }
        entries.push(json!({
            "id": id,
            "role": role,
            "content": content,
        }));
    }
    if requires_missing_confirmation && !confirm_missing {
        return Err("BACKGROUND_CONFIRMATION_REQUIRED");
    }
    let snapshot = json!({
        "schemaVersion": 1,
        "sourceConversationId": conversation_id,
        "sourceRevision": content_revision,
        "capturedAt": captured_at,
        "requiresMissingConfirmation": requires_missing_confirmation,
        "messages": entries,
    });
    let bytes = serde_json::to_vec(&snapshot).map_err(|_| "BACKGROUND_WRITE_FAILED")?;
    let snapshot_id = sha256_hex(&bytes);
    let target = data_home
        .join("conversations")
        .join("inherited-backgrounds")
        .join(format!("{snapshot_id}.json"));
    if !target.exists() {
        atomic_write_private(&target, &bytes).map_err(|_| "BACKGROUND_WRITE_FAILED")?;
    }
    Ok(snapshot_id)
}

fn conversation_exists(store: &ConversationStore, id: &str) -> bool {
    store
        .read_metadata(id)
        .ok()
        .and_then(|m| m.metadata)
        .is_some()
}

fn require_conversation_id(raw: Option<&str>) -> Result<&str, RpcError> {
    raw.map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| code_err("SESSION_TARGET_REQUIRED"))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct QuoteParams {
    conversation_id: Option<String>,
    selection: Option<Value>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CreateChildParams {
    conversation_id: Option<String>,
    request_id: Option<String>,
    selection: Option<Value>,
    #[serde(default)]
    confirm_missing: bool,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ListChildrenParams {
    conversation_id: Option<String>,
    #[serde(default)]
    offset: Option<i64>,
    #[serde(default)]
    limit: Option<i64>,
    #[serde(default)]
    include_archived: bool,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ReadChildParams {
    conversation_id: Option<String>,
    child_id: Option<String>,
    #[serde(default)]
    limit: Option<i64>,
    #[serde(default)]
    max_characters: Option<i64>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SaveDraftParams {
    conversation_id: Option<String>,
    #[serde(default)]
    child_id: Option<String>,
    text: Option<Value>,
    reference_ids: Option<Value>,
}

pub fn handle_quote(ctx: &ServerContext, params_val: Value) -> Result<Value, RpcError> {
    let params: QuoteParams =
        serde_json::from_value(params_val).map_err(|_| code_err("INVALID_SELECTION"))?;
    let conv_id = require_conversation_id(params.conversation_id.as_deref())?;
    let selection = params
        .selection
        .as_ref()
        .ok_or_else(|| code_err("INVALID_SELECTION"))?;

    let store = ConversationStore::new(&ctx.config.data_home);
    if !conversation_exists(&store, conv_id) {
        return Err(code_err("SESSION_ACCESS_DENIED"));
    }
    let runtime = resolve_runtime_state(ctx, conv_id).map_err(code_err)?;
    let committed = store
        .read_committed(conv_id, None, MAX_HISTORY_BYTES)
        .map_err(|_| code_err("SOURCE_MISSING"))?;
    let meta = store
        .read_metadata(conv_id)
        .ok()
        .and_then(|m| m.metadata)
        .ok_or_else(|| code_err("SOURCE_MISSING"))?;
    let content_revision = meta["contentRevision"].as_u64().unwrap_or(0);
    resolve_selection_in_history(
        &ctx.config.data_home,
        conv_id,
        selection,
        &runtime,
        &committed.history.messages,
        content_revision,
    )
    .map_err(code_err)
}

pub async fn handle_create_child(
    ctx: &ServerContext,
    params_val: Value,
) -> Result<Value, RpcError> {
    let params: CreateChildParams =
        serde_json::from_value(params_val).map_err(|_| code_err("INVALID_SELECTION"))?;
    let parent_id = require_conversation_id(params.conversation_id.as_deref())?;
    let request_id = params
        .request_id
        .as_deref()
        .filter(|s| !s.trim().is_empty() && s.len() <= MAX_REQUEST_ID_LEN)
        .ok_or_else(|| code_err("CHILD_REQUEST_INVALID"))?;
    let selection = params
        .selection
        .as_ref()
        .filter(|v| v.is_object())
        .ok_or_else(|| code_err("INVALID_SELECTION"))?;

    let store = ConversationStore::new(&ctx.config.data_home);
    if !conversation_exists(&store, parent_id) {
        return Err(code_err("SESSION_ACCESS_DENIED"));
    }
    let runtime = resolve_runtime_state(ctx, parent_id).map_err(code_err)?;
    let request_selection = json!({
        "conversationId": selection.get("conversationId").cloned().unwrap_or(Value::Null),
        "messageId": selection.get("messageId").cloned().unwrap_or(Value::Null),
        "blockId": selection.get("blockId").cloned().unwrap_or(Value::Null),
        "revision": selection.get("revision").cloned().unwrap_or(Value::Null),
        "start": selection.get("start").cloned().unwrap_or(Value::Null),
        "end": selection.get("end").cloned().unwrap_or(Value::Null),
        "exactText": selection.get("exactText").cloned().unwrap_or(Value::Null),
        "sourceTextHash": selection.get("sourceTextHash").cloned().unwrap_or(Value::Null),
    });

    let data_home = ctx.config.data_home.clone();
    let confirm_missing = params.confirm_missing;
    let now = Utc::now().to_rfc3339();
    let req_sel_clone = request_selection.clone();
    let selection_clone = selection.clone();

    let result = store
        .upsert_selection_child_record(parent_id, request_id, &request_selection, |parent| {
            let committed = store
                .read_committed(parent_id, None, MAX_HISTORY_BYTES)
                .map_err(|_| "SOURCE_MISSING".to_owned())?;
            let content_revision = parent["contentRevision"].as_u64().unwrap_or(0);
            let reference = resolve_selection_in_history(
                &data_home,
                parent_id,
                &selection_clone,
                &runtime,
                &committed.history.messages,
                content_revision,
            )
            .map_err(str::to_owned)?;
            let snapshot_id = persist_selection_background_snapshot(
                &data_home,
                parent_id,
                content_revision,
                &committed.history.messages,
                &now,
                confirm_missing,
            )
            .map_err(str::to_owned)?;
            let title: String = reference["exactText"]
                .as_str()
                .unwrap_or("")
                .chars()
                .take(60)
                .collect();
            Ok(json!({
                "id": uuid::Uuid::new_v4().to_string(),
                "title": title,
                "workspacePath": parent.get("workspacePath").cloned().unwrap_or(Value::Null),
                "mode": "chat",
                "fastMode": false,
                "modelProviderId": parent.get("modelProviderId").cloned().unwrap_or(Value::Null),
                "model": parent.get("model").cloned().unwrap_or(Value::Null),
                "effort": parent.get("effort").cloned().unwrap_or(json!("default")),
                "status": "active",
                "messageCount": 0,
                "contentRevision": 0,
                "createdAt": now,
                "updatedAt": now,
                "parentConversationId": parent_id,
                "selectionOrigin": {
                    "schemaVersion": 1,
                    "parentConversationId": parent_id,
                    "requestId": request_id,
                    "requestSelection": req_sel_clone,
                    "reference": reference,
                    "snapshotId": snapshot_id,
                    "createdAt": now,
                },
                "selectionDraft": {
                    "text": "",
                    "references": [reference],
                },
            }))
        })
        .map_err(|err| RpcError::internal_error(err.code()))?;

    let child = result.map_err(|code| code_err(&code))?;
    if let Some(child_id) = child["id"].as_str() {
        emit_conversation_changed(
            ctx,
            child_id,
            child["workspacePath"].as_str().filter(|s| !s.is_empty()),
            "created",
        )
        .await;
    }
    Ok(child)
}

pub fn handle_list_children(ctx: &ServerContext, params_val: Value) -> Result<Value, RpcError> {
    let params: ListChildrenParams = if params_val.is_null() {
        ListChildrenParams::default()
    } else {
        serde_json::from_value(params_val).map_err(|_| code_err("SESSION_PAGE_INVALID"))?
    };
    let parent_id = require_conversation_id(params.conversation_id.as_deref())?;
    let offset = params.offset.unwrap_or(0);
    let limit = params.limit.unwrap_or(20);
    if offset < 0 || !(1..=100).contains(&limit) {
        return Err(code_err("SESSION_PAGE_INVALID"));
    }
    let store = ConversationStore::new(&ctx.config.data_home);
    if !conversation_exists(&store, parent_id) {
        return Err(code_err("SESSION_ACCESS_DENIED"));
    }

    let rows = store
        .list_selection_children(parent_id)
        .map_err(|err| RpcError::internal_error(err.code()))?;
    let mut visible = Vec::new();
    for row in rows {
        let status = row["status"].as_str().unwrap_or("active");
        if !params.include_archived && status == "archived" {
            continue;
        }
        let Some(child_id) = row["id"].as_str() else {
            continue;
        };
        let rev = row["contentRevision"].as_u64().unwrap_or(0);
        let run_state = match resolve_runtime_state(ctx, child_id) {
            Ok(rt) if rt.conversation_id == child_id && rt.content_revision == rev => rt.status,
            _ => "unknown",
        };
        let msg_count = row["messageCount"].as_u64().unwrap_or(0);
        let lifecycle = if status == "archived" {
            "archived"
        } else if msg_count == 0 {
            "draft"
        } else {
            "active"
        };
        visible.push(json!({
            "id": child_id,
            "title": row["title"],
            "status": status,
            "sourceReference": row["sourceReference"],
            "contentRevision": rev,
            "lifecycle": lifecycle,
            "runState": run_state,
            "createdAt": row["createdAt"],
            "updatedAt": row["updatedAt"],
            "hasDraft": row["hasDraft"],
        }));
    }

    let total = visible.len();
    let offset_u = offset as usize;
    let limit_u = limit as usize;
    let items: Vec<Value> = visible.into_iter().skip(offset_u).take(limit_u).collect();
    let next_offset = if offset_u + limit_u < total {
        json!(offset_u + limit_u)
    } else {
        Value::Null
    };
    Ok(json!({
        "items": items,
        "total": total,
        "nextOffset": next_offset,
    }))
}

pub fn handle_read_child(ctx: &ServerContext, params_val: Value) -> Result<Value, RpcError> {
    let params: ReadChildParams =
        serde_json::from_value(params_val).map_err(|_| code_err("SESSION_PAGE_INVALID"))?;
    let parent_id = require_conversation_id(params.conversation_id.as_deref())?;
    let child_id = params
        .child_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| code_err("SESSION_CHILD_MISSING"))?;
    let limit = params.limit.unwrap_or(20);
    let max_chars = params.max_characters.unwrap_or(16_000);
    if !(1..=100).contains(&limit) {
        return Err(code_err("SESSION_PAGE_INVALID"));
    }
    if !(1..=64_000).contains(&max_chars) {
        return Err(code_err("SESSION_BUDGET_INVALID"));
    }

    let store = ConversationStore::new(&ctx.config.data_home);
    if !conversation_exists(&store, parent_id) {
        return Err(code_err("SESSION_ACCESS_DENIED"));
    }
    let child_meta = store
        .read_metadata(child_id)
        .ok()
        .and_then(|m| m.metadata)
        .ok_or_else(|| code_err("SESSION_CHILD_MISSING"))?;
    if child_meta["selectionOrigin"]["parentConversationId"].as_str() != Some(parent_id) {
        return Err(code_err("SESSION_NOT_DIRECT_CHILD"));
    }
    let runtime = resolve_runtime_state(ctx, child_id)
        .map_err(|_| code_err("SESSION_RUNTIME_UNCONFIRMED"))?;
    let content_revision = child_meta["contentRevision"].as_u64().unwrap_or(0);
    if runtime.conversation_id != child_id
        || runtime.content_revision != content_revision
        || !matches!(runtime.status, "idle" | "running")
    {
        return Err(code_err("SESSION_RUNTIME_UNCONFIRMED"));
    }

    let committed = store
        .read_committed(child_id, None, MAX_HISTORY_BYTES)
        .map_err(|_| code_err("SESSION_CHILD_MISSING"))?;
    let mut rows = committed.history.messages;
    if runtime.status == "running" {
        let Some(active_id) = runtime.active_message_id.as_deref() else {
            return Err(code_err("SESSION_RUNTIME_UNCONFIRMED"));
        };
        if let Some(pos) = rows
            .iter()
            .position(|r| r["id"].as_str() == Some(active_id))
        {
            rows.truncate(pos);
        }
    }

    let eligible: Vec<&Value> = rows
        .iter()
        .filter(|row| {
            matches!(row["role"].as_str(), Some("user" | "assistant")) && row["content"].is_string()
        })
        .collect();

    let limit_u = limit as usize;
    let max_chars_u = max_chars as usize;
    let start_idx = eligible.len().saturating_sub(limit_u);
    let mut remaining = max_chars_u;
    let mut budget_truncated = false;
    let mut selected = Vec::new();

    for row in eligible[start_idx..].iter().rev() {
        if remaining == 0 {
            budget_truncated = true;
            break;
        }
        let raw_content = row["content"].as_str().unwrap_or("");
        let char_count = raw_content.chars().count();
        let content_truncated = char_count > remaining;
        let content: String = raw_content.chars().take(remaining).collect();
        remaining = remaining.saturating_sub(char_count.min(remaining));
        let mut item = json!({
            "id": row["id"],
            "role": row["role"],
            "content": content,
        });
        if content_truncated {
            item["contentTruncated"] = json!(true);
        }
        selected.push(item);
        budget_truncated |= content_truncated;
    }
    selected.reverse();

    Ok(json!({
        "childId": child_id,
        "contentRevision": content_revision,
        "runState": runtime.status,
        "messages": selected,
        "characterCount": max_chars_u - remaining,
        "truncated": eligible.len() > limit_u || budget_truncated,
        "readAt": Utc::now().to_rfc3339(),
    }))
}

pub fn handle_save_draft(ctx: &ServerContext, params_val: Value) -> Result<Value, RpcError> {
    let params: SaveDraftParams =
        serde_json::from_value(params_val).map_err(|_| code_err("CHILD_DRAFT_INVALID"))?;
    let session_id = require_conversation_id(params.conversation_id.as_deref())?;
    if let Some(child_id) = params.child_id.as_deref()
        && child_id != session_id
    {
        return Err(code_err("SESSION_DRAFT_NOT_OWNED"));
    }
    let text = params
        .text
        .as_ref()
        .and_then(Value::as_str)
        .ok_or_else(|| code_err("CHILD_DRAFT_INVALID"))?;
    let raw_ids = params
        .reference_ids
        .as_ref()
        .and_then(Value::as_array)
        .ok_or_else(|| code_err("CHILD_DRAFT_INVALID"))?;
    if raw_ids.len() > MAX_DRAFT_REFERENCES {
        return Err(code_err("CHILD_DRAFT_INVALID"));
    }
    let mut reference_ids = Vec::with_capacity(raw_ids.len());
    for item in raw_ids {
        let Some(s) = item.as_str() else {
            return Err(code_err("CHILD_DRAFT_INVALID"));
        };
        reference_ids.push(s.to_owned());
    }

    let store = ConversationStore::new(&ctx.config.data_home);
    if !conversation_exists(&store, session_id) {
        return Err(code_err("SESSION_ACCESS_DENIED"));
    }
    let result = store
        .update_selection_child_draft(session_id, text, &reference_ids)
        .map_err(|err| RpcError::internal_error(err.code()))?;
    result.map_err(|code| code_err(&code))
}

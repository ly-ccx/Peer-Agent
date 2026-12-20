//! Prompt Snapshots & Context Epochs diagnostics RPC handlers:
//! - `diagnostics.prompt_snapshots.list`
//! - `diagnostics.prompt_snapshots.get`
//! - `diagnostics.prompt_context_epochs.list`
//! - `diagnostics.prompt_context_epochs.events`
//! - `diagnostics.prompt_context_epochs.chain`
//!
//! Stores records in `<data_home>/prompt-snapshots/` using the exact JSONL / JSON
//! file layout compatible with existing diagnostics UI while enforcing strict
//! snapshot ID validation against path traversal.

use crate::{protocol::RpcError, server::ServerContext, settings_rpc::atomic_write_private};
use chrono::Utc;
use serde::Deserialize;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::{HashMap, HashSet},
    fs::{self, OpenOptions},
    io::Write,
    path::{Path, PathBuf},
};

const MAX_SNAPSHOT_ENTRIES: usize = 200;
const DEFAULT_LIMIT: usize = 50;
const DEFAULT_EVENTS_LIMIT: usize = 100;
const MAX_LIMIT: usize = 500;

fn snapshots_dir(data_home: &Path) -> PathBuf {
    data_home.join("prompt-snapshots")
}

fn validate_snapshot_id(raw: &str) -> Result<&str, RpcError> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.len() > 200
        || trimmed.starts_with('.')
        || trimmed.contains("..")
        || trimmed.contains('/')
        || trimmed.contains('\\')
        || trimmed.contains('\0')
        || !trimmed
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
    {
        return Err(RpcError::invalid_params("INVALID_SNAPSHOT_ID"));
    }
    Ok(trimmed)
}

fn read_jsonl(path: &Path) -> Vec<Value> {
    let Ok(raw) = fs::read_to_string(path) else {
        return Vec::new();
    };
    raw.lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .collect()
}

fn append_jsonl(path: &Path, entry: &Value) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let mut line = serde_json::to_string(entry).map_err(std::io::Error::other)?;
    line.push('\n');
    let mut opts = OpenOptions::new();
    opts.create(true).append(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut file = opts.open(path)?;
    file.write_all(line.as_bytes())?;
    file.sync_data()
}

fn read_json_object(path: &Path) -> Map<String, Value> {
    let Ok(raw) = fs::read_to_string(path) else {
        return Map::new();
    };
    match serde_json::from_str::<Value>(&raw) {
        Ok(Value::Object(map)) => map,
        _ => Map::new(),
    }
}

fn prune_index(store_dir: &Path, max_entries: usize) {
    if max_entries == 0 {
        return;
    }
    let index_file = store_dir.join("index.jsonl");
    let items = read_jsonl(&index_file);
    if items.len() <= max_entries {
        return;
    }
    let kept = &items[items.len() - max_entries..];
    let mut body = String::new();
    for item in kept {
        if let Ok(line) = serde_json::to_string(item) {
            body.push_str(&line);
            body.push('\n');
        }
    }
    let _ = atomic_write_private(&index_file, body.as_bytes());
}

fn sha256_hex(input: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(input.as_bytes());
    format!("{:x}", hasher.finalize())
}

#[derive(Debug, Default, Clone)]
pub(crate) struct PromptRecordInput {
    pub conversation_id: Option<String>,
    pub stream_id: Option<String>,
    pub workspace_path: Option<String>,
    pub provider: Option<String>,
    pub provider_id: Option<String>,
    pub model: Option<String>,
    pub mode: Option<String>,
    pub effort: Option<String>,
    pub baseline_reason: Option<String>,
    pub context_epoch_id: Option<String>,
    pub rendered_text: Option<String>,
    pub section_refs: Vec<String>,
    pub context_payload: Option<Value>,
}

pub(crate) fn get_latest_context_epoch(
    data_home: &Path,
    conversation_id: Option<&str>,
) -> Option<Value> {
    let key = conversation_id
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("global");
    let latest = read_json_object(&snapshots_dir(data_home).join("latest-context-epochs.json"));
    latest.get(key).cloned()
}

pub(crate) fn record_prompt_snapshot(data_home: &Path, input: PromptRecordInput) -> Option<Value> {
    let store_dir = snapshots_dir(data_home);
    if fs::create_dir_all(&store_dir).is_err() {
        return None;
    }

    let created_at = Utc::now().to_rfc3339();
    let id = format!("prompt-record-{}", uuid::Uuid::new_v4());
    let context_snapshot_id = format!("ctx-snap-{}", uuid::Uuid::new_v4());
    let rendered_seed = input.rendered_text.as_deref().unwrap_or("");
    let rendered_hash = sha256_hex(&format!(
        "{}:{}:{}:{}:{}",
        input.provider.as_deref().unwrap_or(""),
        input.model.as_deref().unwrap_or(""),
        input.mode.as_deref().unwrap_or("chat"),
        input.baseline_reason.as_deref().unwrap_or(""),
        rendered_seed
    ));

    let mut entry = json!({
        "id": id,
        "contextSnapshotId": context_snapshot_id,
        "createdAt": created_at,
        "streamId": input.stream_id,
        "conversationId": input.conversation_id,
        "workspacePath": input.workspace_path,
        "provider": input.provider,
        "providerId": input.provider_id,
        "model": input.model,
        "mode": input.mode.unwrap_or_else(|| "chat".to_owned()),
        "effort": input.effort,
        "renderedHash": rendered_hash,
        "sectionRefs": input.section_refs,
    });

    let baseline_id = input
        .baseline_reason
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .map(|reason| {
            let b_id = format!("prompt-baseline-{}", uuid::Uuid::new_v4());
            let epoch_id = input
                .context_epoch_id
                .clone()
                .unwrap_or_else(|| format!("context-epoch-{}", uuid::Uuid::new_v4()));
            entry["baselineId"] = json!(b_id);
            entry["baselineReason"] = json!(reason);
            entry["contextEpochId"] = json!(epoch_id);
            (b_id, reason.to_owned(), epoch_id)
        });

    if baseline_id.is_none()
        && let Some(epoch_id) = input.context_epoch_id.as_deref().filter(|s| !s.is_empty())
    {
        entry["contextEpochId"] = json!(epoch_id);
    }

    let context_value = input.context_payload.unwrap_or_else(|| {
        json!({
            "snapshot": {
                "id": entry["contextSnapshotId"],
                "conversationId": entry["conversationId"],
                "workspacePath": entry["workspacePath"],
                "provider": entry["provider"],
                "model": entry["model"],
                "mode": entry["mode"],
                "renderedHash": entry["renderedHash"],
                "sectionRefs": entry["sectionRefs"],
            },
            "rendered": rendered_seed,
        })
    });

    let mut detail = entry.as_object().cloned().unwrap_or_default();
    detail.insert("context".into(), context_value);
    if let Ok(bytes) = serde_json::to_vec_pretty(&Value::Object(detail)) {
        let _ = atomic_write_private(&store_dir.join(format!("{id}.json")), &bytes);
    }
    let _ = append_jsonl(&store_dir.join("index.jsonl"), &entry);

    if let Some((b_id, reason, epoch_id)) = baseline_id {
        let conv_id = entry["conversationId"].as_str();
        let prev_epoch = get_latest_context_epoch(data_home, conv_id);
        let prev_epoch_id = prev_epoch
            .as_ref()
            .and_then(|e| e["contextEpochId"].as_str())
            .map(str::to_owned);
        let baseline = json!({
            "baselineId": b_id,
            "contextEpochId": epoch_id,
            "reason": reason,
            "promptRecordId": entry["id"],
            "contextSnapshotId": entry["contextSnapshotId"],
            "createdAt": entry["createdAt"],
            "conversationId": entry["conversationId"],
            "workspacePath": entry["workspacePath"],
            "provider": entry["provider"],
            "providerId": entry["providerId"],
            "model": entry["model"],
            "mode": entry["mode"],
            "effort": entry["effort"],
            "renderedHash": entry["renderedHash"],
            "sectionRefs": entry["sectionRefs"],
        });
        let context_epoch = json!({
            "contextEpochId": epoch_id,
            "reason": reason,
            "baselineId": b_id,
            "promptRecordId": entry["id"],
            "contextSnapshotId": entry["contextSnapshotId"],
            "createdAt": entry["createdAt"],
            "replacesContextEpochId": prev_epoch_id,
            "conversationId": entry["conversationId"],
            "workspacePath": entry["workspacePath"],
            "provider": entry["provider"],
            "providerId": entry["providerId"],
            "model": entry["model"],
            "mode": entry["mode"],
            "effort": entry["effort"],
            "renderedHash": entry["renderedHash"],
            "sectionRefs": entry["sectionRefs"],
        });
        let _ = append_jsonl(&store_dir.join("baselines.jsonl"), &baseline);
        let _ = append_jsonl(&store_dir.join("context-epochs.jsonl"), &context_epoch);

        let key = conv_id.filter(|s| !s.is_empty()).unwrap_or("global");
        let latest_baselines_path = store_dir.join("latest-baselines.json");
        let mut latest_baselines = read_json_object(&latest_baselines_path);
        latest_baselines.insert(key.to_owned(), baseline);
        if let Ok(bytes) = serde_json::to_vec_pretty(&Value::Object(latest_baselines)) {
            let _ = atomic_write_private(&latest_baselines_path, &bytes);
        }

        let latest_epochs_path = store_dir.join("latest-context-epochs.json");
        let mut latest_epochs = read_json_object(&latest_epochs_path);
        latest_epochs.insert(key.to_owned(), context_epoch);
        if let Ok(bytes) = serde_json::to_vec_pretty(&Value::Object(latest_epochs)) {
            let _ = atomic_write_private(&latest_epochs_path, &bytes);
        }

        let event = json!({
            "eventId": format!("context-epoch-event-{}", uuid::Uuid::new_v4()),
            "eventType": if prev_epoch_id.is_some() { "epoch_replaced" } else { "epoch_created" },
            "occurredAt": entry["createdAt"],
            "contextEpochId": epoch_id,
            "previousContextEpochId": prev_epoch_id,
            "reason": reason,
            "baselineId": b_id,
            "promptRecordId": entry["id"],
            "contextSnapshotId": entry["contextSnapshotId"],
            "conversationId": entry["conversationId"],
            "workspacePath": entry["workspacePath"],
            "provider": entry["provider"],
            "providerId": entry["providerId"],
            "model": entry["model"],
            "mode": entry["mode"],
            "effort": entry["effort"],
            "renderedHash": entry["renderedHash"],
        });
        let _ = append_jsonl(&store_dir.join("context-epoch-events.jsonl"), &event);
    } else if let Some(epoch_id) = entry["contextEpochId"].as_str() {
        let event = json!({
            "eventId": format!("context-epoch-event-{}", uuid::Uuid::new_v4()),
            "eventType": "snapshot_anchored",
            "occurredAt": entry["createdAt"],
            "contextEpochId": epoch_id,
            "previousContextEpochId": Value::Null,
            "reason": Value::Null,
            "baselineId": Value::Null,
            "promptRecordId": entry["id"],
            "contextSnapshotId": entry["contextSnapshotId"],
            "conversationId": entry["conversationId"],
            "workspacePath": entry["workspacePath"],
            "provider": entry["provider"],
            "providerId": entry["providerId"],
            "model": entry["model"],
            "mode": entry["mode"],
            "effort": entry["effort"],
            "renderedHash": entry["renderedHash"],
        });
        let _ = append_jsonl(&store_dir.join("context-epoch-events.jsonl"), &event);
    }

    prune_index(&store_dir, MAX_SNAPSHOT_ENTRIES);
    Some(entry)
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct LimitParams {
    #[serde(default)]
    limit: Option<usize>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SnapshotGetParams {
    id: String,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct EpochEventsParams {
    #[serde(default)]
    limit: Option<usize>,
    #[serde(default)]
    conversation_id: Option<Value>,
    #[serde(default)]
    context_epoch_id: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct EpochChainParams {
    #[serde(default)]
    conversation_id: Option<String>,
    #[serde(default)]
    context_epoch_id: Option<String>,
    #[serde(default)]
    limit: Option<usize>,
}

pub fn handle_snapshots_list(ctx: &ServerContext, params_val: Value) -> Result<Value, RpcError> {
    let params: LimitParams = if params_val.is_null() {
        LimitParams::default()
    } else {
        serde_json::from_value(params_val).map_err(|err| {
            RpcError::invalid_params(format!("Invalid prompt_snapshots.list params: {err}"))
        })?
    };
    let limit = params.limit.unwrap_or(DEFAULT_LIMIT).clamp(1, MAX_LIMIT);
    let mut items = read_jsonl(&snapshots_dir(&ctx.config.data_home).join("index.jsonl"));
    let start = items.len().saturating_sub(limit);
    let mut tail = items.split_off(start);
    tail.reverse();
    Ok(Value::Array(tail))
}

pub fn handle_snapshots_get(ctx: &ServerContext, params_val: Value) -> Result<Value, RpcError> {
    let params: SnapshotGetParams = serde_json::from_value(params_val).map_err(|err| {
        RpcError::invalid_params(format!("Invalid prompt_snapshots.get params: {err}"))
    })?;
    let id = validate_snapshot_id(&params.id)?;
    let dir = snapshots_dir(&ctx.config.data_home);
    let file = dir.join(format!("{id}.json"));
    if !file.is_file() {
        return Ok(Value::Null);
    }
    let Ok(canonical_dir) = fs::canonicalize(&dir) else {
        return Ok(Value::Null);
    };
    let Ok(canonical_file) = fs::canonicalize(&file) else {
        return Ok(Value::Null);
    };
    if !canonical_file.starts_with(&canonical_dir) {
        return Err(RpcError::invalid_params("INVALID_SNAPSHOT_ID"));
    }
    match fs::read_to_string(&canonical_file)
        .ok()
        .and_then(|raw| serde_json::from_str::<Value>(&raw).ok())
    {
        Some(value) => Ok(value),
        None => Ok(Value::Null),
    }
}

pub fn handle_context_epochs_list(
    ctx: &ServerContext,
    params_val: Value,
) -> Result<Value, RpcError> {
    let params: LimitParams = if params_val.is_null() {
        LimitParams::default()
    } else {
        serde_json::from_value(params_val).map_err(|err| {
            RpcError::invalid_params(format!("Invalid prompt_context_epochs.list params: {err}"))
        })?
    };
    let limit = params.limit.unwrap_or(DEFAULT_LIMIT).clamp(1, MAX_LIMIT);
    let mut items = read_jsonl(&snapshots_dir(&ctx.config.data_home).join("context-epochs.jsonl"));
    let start = items.len().saturating_sub(limit);
    let mut tail = items.split_off(start);
    tail.reverse();
    Ok(Value::Array(tail))
}

pub fn handle_context_epochs_events(
    ctx: &ServerContext,
    params_val: Value,
) -> Result<Value, RpcError> {
    let params: EpochEventsParams = if params_val.is_null() {
        EpochEventsParams::default()
    } else {
        serde_json::from_value(params_val).map_err(|err| {
            RpcError::invalid_params(format!(
                "Invalid prompt_context_epochs.events params: {err}"
            ))
        })?
    };
    let limit = params
        .limit
        .unwrap_or(DEFAULT_EVENTS_LIMIT)
        .clamp(1, MAX_LIMIT);
    let items =
        read_jsonl(&snapshots_dir(&ctx.config.data_home).join("context-epoch-events.jsonl"));
    let mut filtered: Vec<Value> = items
        .into_iter()
        .filter(|item| match params.conversation_id.as_ref() {
            None => true,
            Some(expected) => item.get("conversationId").unwrap_or(&Value::Null) == expected,
        })
        .filter(|item| match params.context_epoch_id.as_deref() {
            None => true,
            Some(expected) => item["contextEpochId"].as_str() == Some(expected),
        })
        .collect();
    let start = filtered.len().saturating_sub(limit);
    let mut tail = filtered.split_off(start);
    tail.reverse();
    Ok(Value::Array(tail))
}

pub fn handle_context_epochs_chain(
    ctx: &ServerContext,
    params_val: Value,
) -> Result<Value, RpcError> {
    let params: EpochChainParams = if params_val.is_null() {
        EpochChainParams::default()
    } else {
        serde_json::from_value(params_val).map_err(|err| {
            RpcError::invalid_params(format!("Invalid prompt_context_epochs.chain params: {err}"))
        })?
    };
    let limit = params.limit.unwrap_or(DEFAULT_LIMIT).clamp(1, MAX_LIMIT);
    let epochs = read_jsonl(&snapshots_dir(&ctx.config.data_home).join("context-epochs.jsonl"));
    let by_id: HashMap<String, Value> = epochs
        .into_iter()
        .filter_map(|epoch| {
            let id = epoch["contextEpochId"].as_str()?.to_owned();
            Some((id, epoch))
        })
        .collect();

    let mut current = match params.context_epoch_id.as_deref().filter(|s| !s.is_empty()) {
        Some(epoch_id) => by_id.get(epoch_id).cloned(),
        None => get_latest_context_epoch(&ctx.config.data_home, params.conversation_id.as_deref()),
    };

    let mut chain = Vec::new();
    let mut visited = HashSet::new();
    while let Some(epoch) = current {
        if chain.len() >= limit {
            break;
        }
        let id = epoch["contextEpochId"]
            .as_str()
            .unwrap_or_default()
            .to_owned();
        if !id.is_empty() && !visited.insert(id) {
            break;
        }
        let next_id = epoch["replacesContextEpochId"]
            .as_str()
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        chain.push(epoch);
        current = next_id.and_then(|id| by_id.get(&id).cloned());
    }

    Ok(Value::Array(chain))
}

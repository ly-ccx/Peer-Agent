//! TaskOverview RPC domain handlers (`task_overview.list`, `task_overview.mark_read`)
//! and real-time `task_overview.changed` notification fan-out.
//!
//! Aggregates active data sources owned by Rust Core (Project Agent attention/sessions,
//! active Classic conversations, and Automations/Routines) without reading retired
//! Classic GoalPlans. Persists read cursors in `<data_home>/task-overview-read-state.json`
//! without altering `v10/schema.sql`.

use crate::{protocol::RpcError, server::ServerContext, settings_rpc::atomic_write_private};
use chrono::Utc;
use peer_project_agent::SessionSupervisor;
use peer_protocol::routine::RoutineRunStatus;
use peer_store::{ConversationListQuery, ConversationStore, routine::RoutineStore};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet},
    fs,
    path::{Path, PathBuf},
    sync::Mutex,
};

const READ_STATE_FILE: &str = "task-overview-read-state.json";
const DEFAULT_LIMIT: usize = 50;
const MAX_LIMIT: usize = 500;

pub(crate) struct TaskOverviewState {
    read_file: PathBuf,
    cursors: Mutex<HashMap<String, String>>,
}

impl TaskOverviewState {
    pub(crate) fn new(data_home: &Path) -> Self {
        let read_file = data_home.join(READ_STATE_FILE);
        let cursors = load_read_cursors(&read_file);
        Self {
            read_file,
            cursors: Mutex::new(cursors),
        }
    }

    pub(crate) fn mark_read_batch(&self, ids: &[String], at: &str) -> Result<usize, RpcError> {
        let mut guard = self
            .cursors
            .lock()
            .map_err(|_| RpcError::internal_error("task overview read state poisoned"))?;
        for id in ids {
            guard.insert(id.clone(), at.to_owned());
        }
        let payload = json!({
            "version": 1,
            "updatedAt": at,
            "cursors": *guard,
        });
        let bytes = serde_json::to_vec_pretty(&payload)
            .map_err(|err| RpcError::internal_error(err.to_string()))?;
        atomic_write_private(&self.read_file, &bytes)
            .map_err(|err| RpcError::internal_error(format!("read_state_write_failed: {err}")))?;
        Ok(ids.len())
    }

    pub(crate) fn last_read_at(&self, id: &str) -> Option<String> {
        self.cursors
            .lock()
            .ok()
            .and_then(|guard| guard.get(id).cloned())
    }
}

fn load_read_cursors(path: &Path) -> HashMap<String, String> {
    let Ok(raw) = fs::read_to_string(path) else {
        return HashMap::new();
    };
    let Ok(parsed) = serde_json::from_str::<Value>(&raw) else {
        return HashMap::new();
    };
    parsed
        .get("cursors")
        .and_then(Value::as_object)
        .map(|map| {
            map.iter()
                .filter_map(|(k, v)| v.as_str().map(|ts| (k.clone(), ts.to_owned())))
                .collect()
        })
        .unwrap_or_default()
}

fn normalize_workspace_path(raw: Option<&str>) -> String {
    let Some(s) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return String::new();
    };
    s.trim_end_matches(['/', '\\']).to_owned()
}

fn workspace_label_from_path(raw: Option<&str>) -> Option<String> {
    let norm = normalize_workspace_path(raw);
    if norm.is_empty() {
        return None;
    }
    Path::new(&norm)
        .file_name()
        .and_then(|n| n.to_str())
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .or(Some(norm))
}

fn parse_rfc3339_ms(raw: Option<&str>) -> Option<i64> {
    let s = raw?.trim();
    if s.is_empty() {
        return None;
    }
    chrono::DateTime::parse_from_rfc3339(s)
        .ok()
        .map(|dt| dt.timestamp_millis())
}

fn is_within_active_window(iso: Option<&str>, active_within_ms: i64, now_ms: i64) -> bool {
    if active_within_ms <= 0 {
        return true;
    }
    let Some(ts) = parse_rfc3339_ms(iso) else {
        return false;
    };
    now_ms.saturating_sub(ts) <= active_within_ms
}

fn is_unread(updated_at: Option<&str>, last_read_at: Option<&str>) -> bool {
    let Some(updated_ms) = parse_rfc3339_ms(updated_at) else {
        return false;
    };
    let Some(read_ms) = parse_rfc3339_ms(last_read_at) else {
        return true;
    };
    updated_ms > read_ms
}

fn action_right_order(action_right: &str) -> u8 {
    match action_right {
        "needs_you" => 0,
        "result_ready" => 1,
        "peer_advancing" => 2,
        "paused" => 3,
        "terminal" => 4,
        _ => 99,
    }
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ListParams {
    #[serde(default)]
    workspace_path: Option<String>,
    #[serde(default)]
    conversation_id: Option<String>,
    #[serde(default)]
    include_terminal: bool,
    #[serde(default)]
    active_within_ms: Option<i64>,
    #[serde(default)]
    limit: Option<usize>,
    #[serde(default)]
    result_ready_limit: Option<usize>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct MarkReadParams {
    #[serde(default)]
    conversation_ids: Vec<String>,
}

pub(crate) async fn emit_changed(
    ctx: &ServerContext,
    reason: &str,
    mut event: peer_contract::events::TaskChanged,
) {
    event.reason = reason.into();
    event.changed_at = Utc::now().to_rfc3339();
    let _ = ctx
        .peer
        .emit::<peer_contract::registry::TaskOverviewChanged>(event)
        .await;
}

pub fn handle_list(ctx: &ServerContext, params_val: Value) -> Result<Value, RpcError> {
    let params: ListParams = if params_val.is_null() {
        ListParams::default()
    } else {
        serde_json::from_value(params_val).map_err(|err| {
            RpcError::invalid_params(format!("Invalid task_overview.list params: {err}"))
        })?
    };

    let wanted_ws = normalize_workspace_path(params.workspace_path.as_deref());
    let wanted_conv = params
        .conversation_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let active_within_ms = params.active_within_ms.unwrap_or(0);
    let limit = params.limit.unwrap_or(DEFAULT_LIMIT).clamp(1, MAX_LIMIT);
    let result_ready_limit = params.result_ready_limit.unwrap_or(usize::MAX);
    let now_ms = Utc::now().timestamp_millis();

    let mut items: Vec<Value> = Vec::new();
    let mut active_stream_convs: HashSet<String> = HashSet::new();
    if let Some(arr) = ctx.streams.list_active().as_array() {
        for entry in arr {
            if let Some(cid) = entry.get("conversationId").and_then(Value::as_str) {
                active_stream_convs.insert(cid.to_owned());
            }
        }
    }

    // 1. Active Classic Conversations
    let conv_store = ConversationStore::new(&ctx.config.data_home);
    let conv_list = conv_store
        .list_conversations_view(&ConversationListQuery {
            workspace_path: None,
            statuses: Some(vec!["active".to_owned()]),
            roles: None,
            include_message_count: true,
            limit: None,
            cursor: None,
            paginated: false,
        })
        .ok()
        .and_then(|v| v.as_array().cloned())
        .unwrap_or_default();

    for conv in conv_list {
        let Some(cid) = conv["id"].as_str().map(str::trim).filter(|s| !s.is_empty()) else {
            continue;
        };
        if let Some(filter_cid) = wanted_conv
            && filter_cid != cid
        {
            continue;
        }
        let ws_path = conv["workspacePath"].as_str();
        if !wanted_ws.is_empty() && normalize_workspace_path(ws_path) != wanted_ws {
            continue;
        }
        let updated_at = conv["updatedAt"]
            .as_str()
            .or_else(|| conv["createdAt"].as_str());
        if active_within_ms > 0 && !is_within_active_window(updated_at, active_within_ms, now_ms) {
            continue;
        }
        let running = active_stream_convs.contains(cid);
        if !running && !params.include_terminal && active_within_ms <= 0 {
            // Classic discussions remain visible in overview matching task-overview-aggregator.mjs.
        }
        let cursor_read = ctx.task_overview().last_read_at(cid);
        let meta_read = conv["lastReadAt"].as_str().map(str::to_owned);
        let effective_read = match (cursor_read.as_deref(), meta_read.as_deref()) {
            (Some(a), Some(b)) => {
                if parse_rfc3339_ms(Some(a)).unwrap_or(0) >= parse_rfc3339_ms(Some(b)).unwrap_or(0)
                {
                    Some(a)
                } else {
                    Some(b)
                }
            }
            (Some(a), None) => Some(a),
            (None, Some(b)) => Some(b),
            (None, None) => None,
        };
        let unread = is_unread(updated_at, effective_read);
        let title = conv["title"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("未命名沟通");

        let mut item = json!({
            "taskId": cid,
            "source": "conversation",
            "actionRight": if running { "peer_advancing" } else { "terminal" },
            "nextAction": "continue_task",
            "title": title,
            "conversationId": cid,
            "statusLabel": if running { "正在回复" } else { "沟通" },
            "lastActiveAt": updated_at.unwrap_or(""),
            "isUnread": unread,
        });
        if let Some(label) = workspace_label_from_path(ws_path) {
            item["workspaceLabel"] = json!(label);
        }
        if let Some(ws) = ws_path.filter(|s| !s.is_empty()) {
            item["workspacePath"] = json!(ws);
        }
        if let Some(model) = conv["model"].as_str().filter(|s| !s.is_empty()) {
            item["modelLabel"] = json!(model);
        }
        items.push(item);
    }

    // 2. Project Agent Attention items (needs_you)
    let sessions_by_ws =
        SessionSupervisor::new(&ctx.config.data_home, None).list_all_bot_sessions();
    if let Ok(attention_items) = ctx
        .project_host
        .host()
        .directory()
        .list_attention(None, &sessions_by_ws)
    {
        for att in attention_items {
            let ws_path = ctx
                .project_host
                .host()
                .registry()
                .get(&att.workspace_id)
                .ok()
                .flatten()
                .map(|e| e.path);
            if !wanted_ws.is_empty() && normalize_workspace_path(ws_path.as_deref()) != wanted_ws {
                continue;
            }
            if let Some(filter_cid) = wanted_conv
                && att.session_id.as_deref() != Some(filter_cid)
            {
                continue;
            }
            let att_id = format!("attention:{}:{}", att.workspace_id, att.id);
            let cursor_read = ctx.task_overview().last_read_at(&att_id);
            let created_at = att.created_at.as_deref();
            let unread = is_unread(created_at, cursor_read.as_deref());
            let mut item = json!({
                "taskId": att_id,
                "source": "conversation",
                "actionRight": "needs_you",
                "needsYouReason": "user_input",
                "nextAction": "answer_question",
                "title": if att.title.trim().is_empty() { att.bot_name.as_str() } else { att.title.as_str() },
                "workspaceId": att.workspace_id,
                "statusLabel": "需要你处理",
                "lastActiveAt": created_at.unwrap_or(""),
                "isUnread": unread,
            });
            if let Some(cid) = att.session_id.as_deref() {
                item["conversationId"] = json!(cid);
            }
            if let Some(label) = workspace_label_from_path(ws_path.as_deref()) {
                item["workspaceLabel"] = json!(label);
            }
            if let Some(ws) = ws_path.as_deref().filter(|s| !s.is_empty()) {
                item["workspacePath"] = json!(ws);
            }
            items.push(item);
        }
    }

    // 3. Automations / Routines
    let routine_store = RoutineStore::new(&ctx.config.data_home);
    let routine_rows = routine_store
        .read(|tx| {
            let entries = tx.list()?;
            let mut rows = Vec::with_capacity(entries.len());
            for entry in entries {
                let latest = tx.latest_run(&entry.routine.id)?;
                rows.push((entry, latest));
            }
            Ok::<_, peer_store::StoreError>(rows)
        })
        .ok()
        .flatten()
        .unwrap_or_default();
    for (entry, latest) in routine_rows {
        if entry.routine.archived {
            continue;
        }
        let routine_id = entry.routine.id.as_str();
        let (action_right, needs_you_reason, next_action, status_label) = match latest
            .as_ref()
            .map(|r| r.status)
        {
            Some(RoutineRunStatus::WaitingPermission) => (
                "needs_you",
                Some("user_input"),
                "grant_permission",
                "等待权限",
            ),
            Some(RoutineRunStatus::WaitingUser) => (
                "needs_you",
                Some("user_input"),
                "answer_question",
                "等待回复",
            ),
            Some(RoutineRunStatus::Blocked) => {
                ("needs_you", Some("decision"), "decide_blocked", "需要决策")
            }
            Some(
                RoutineRunStatus::Queued | RoutineRunStatus::Preparing | RoutineRunStatus::Running,
            ) => ("peer_advancing", None, "none", "运行中"),
            Some(
                RoutineRunStatus::Succeeded
                | RoutineRunStatus::Failed
                | RoutineRunStatus::Skipped
                | RoutineRunStatus::Cancelled
                | RoutineRunStatus::TimedOut,
            ) => {
                if !params.include_terminal {
                    continue;
                }
                ("terminal", None, "inspect", "已结束")
            }
            None => {
                if !entry.routine.definition.enabled {
                    ("paused", None, "enable", "已暂停")
                } else {
                    continue;
                }
            }
        };

        let run_conv = latest.as_ref().and_then(|r| r.conversation_id.as_deref());
        if let Some(filter_cid) = wanted_conv
            && run_conv != Some(filter_cid)
        {
            continue;
        }
        let last_active = latest
            .as_ref()
            .map(|r| r.scheduled_for.as_str())
            .unwrap_or(entry.created_at.as_str());
        if active_within_ms > 0
            && action_right == "terminal"
            && !is_within_active_window(Some(last_active), active_within_ms, now_ms)
        {
            continue;
        }
        let task_id = match latest.as_ref() {
            Some(r) => format!("automation:{routine_id}:{}", r.id),
            None => format!("automation:{routine_id}"),
        };
        let cursor_read = ctx.task_overview().last_read_at(&task_id);
        let mut item = json!({
            "taskId": task_id,
            "source": "automation",
            "actionRight": action_right,
            "nextAction": next_action,
            "title": entry.routine.definition.name,
            "automationId": routine_id,
            "statusLabel": status_label,
            "lastActiveAt": last_active,
            "isUnread": is_unread(Some(last_active), cursor_read.as_deref()),
        });
        if let Some(reason) = needs_you_reason {
            item["needsYouReason"] = json!(reason);
        }
        if let Some(cid) = run_conv {
            item["conversationId"] = json!(cid);
        }
        items.push(item);
    }

    // Sort by actionRight priority then lastActiveAt descending (stable).
    items.sort_by(|a, b| {
        let ord_a = action_right_order(a["actionRight"].as_str().unwrap_or(""));
        let ord_b = action_right_order(b["actionRight"].as_str().unwrap_or(""));
        ord_a.cmp(&ord_b).then_with(|| {
            let ta = parse_rfc3339_ms(a["lastActiveAt"].as_str()).unwrap_or(i64::MIN);
            let tb = parse_rfc3339_ms(b["lastActiveAt"].as_str()).unwrap_or(i64::MIN);
            tb.cmp(&ta)
        })
    });

    // Bucket cap matching capTaskOverviewByBucket.
    let mut shared_used = 0usize;
    let mut result_ready_used = 0usize;
    let mut capped = Vec::with_capacity(items.len().min(limit));
    for item in items {
        if item["actionRight"].as_str() == Some("result_ready") {
            if result_ready_used >= result_ready_limit {
                continue;
            }
            result_ready_used += 1;
            capped.push(item);
        } else {
            if shared_used >= limit {
                continue;
            }
            shared_used += 1;
            capped.push(item);
        }
    }

    Ok(Value::Array(capped))
}

pub async fn handle_mark_read(ctx: &ServerContext, params_val: Value) -> Result<Value, RpcError> {
    let params: MarkReadParams = if params_val.is_null() {
        MarkReadParams::default()
    } else {
        serde_json::from_value(params_val).map_err(|err| {
            RpcError::invalid_params(format!("Invalid task_overview.mark_read params: {err}"))
        })?
    };

    let mut seen = HashSet::new();
    let mut unique_ids = Vec::new();
    for raw in params.conversation_ids {
        let trimmed = raw.trim().to_owned();
        if !trimmed.is_empty() && seen.insert(trimmed.clone()) {
            unique_ids.push(trimmed);
        }
    }
    if unique_ids.is_empty() {
        return Ok(json!({ "markedCount": 0 }));
    }

    let now = Utc::now().to_rfc3339();
    let conv_store = ConversationStore::new(&ctx.config.data_home);
    for id in &unique_ids {
        let _ = conv_store.mark_read(id);
    }
    let marked_count = ctx.task_overview().mark_read_batch(&unique_ids, &now)?;

    emit_changed(
        ctx,
        "mark_read",
        peer_contract::events::TaskChanged {
            conversation_ids: Some(unique_ids),
            ..Default::default()
        },
    )
    .await;

    Ok(json!({ "markedCount": marked_count }))
}

//! System notification policy, deduplication receipts, and Core-pushed
//! `host.notification.show` delivery.
//!
//! Replaces Electron's `task-notification-{broker,policy,receipt-store}.mjs` and
//! `project-agent-notifier.mjs`. Electron keeps only a < 40-line thin OS shell
//! handler listening for `host.notification.show` to call `new Notification(...)`.
//! Persists receipts atomically in `<data_home>/task-notification-receipts.json`
//! without altering `v10/schema.sql`.

use crate::{protocol::RpcError, server::ServerContext, settings_rpc::atomic_write_private};
use chrono::Utc;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    fs,
    path::{Path, PathBuf},
    sync::Mutex,
};

const RECEIPTS_FILE: &str = "task-notification-receipts.json";
const MAX_RECEIPTS: usize = 500;
const NOTIFICATION_BODY_MAX: usize = 60;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct NotificationReceipt {
    #[serde(default)]
    attention_version: u64,
    #[serde(default)]
    last_notified_attention_version: u64,
    #[serde(default)]
    last_read_attention_version: u64,
    #[serde(default)]
    last_status: Option<String>,
    #[serde(default)]
    updated_at: String,
}

#[derive(Debug, Clone, Default)]
struct ForegroundState {
    is_app_foreground: bool,
    active_conversation_id: Option<String>,
    active_workspace_id: Option<String>,
}

#[derive(Debug, Clone)]
struct NotificationSettings {
    enabled: bool,
    completed: bool,
    failed: bool,
    waiting_user: bool,
    interrupted: bool,
    suppress_when_viewing_same_conversation: bool,
}

impl Default for NotificationSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            completed: true,
            failed: true,
            waiting_user: true,
            interrupted: true,
            suppress_when_viewing_same_conversation: true,
        }
    }
}

pub(crate) struct NotificationService {
    data_home: PathBuf,
    receipt_file: PathBuf,
    receipts: Mutex<HashMap<String, NotificationReceipt>>,
    foreground: Mutex<ForegroundState>,
}

impl NotificationService {
    pub(crate) fn new(data_home: &Path) -> Self {
        let receipt_file = data_home.join(RECEIPTS_FILE);
        let receipts = load_receipts(&receipt_file);
        Self {
            data_home: data_home.to_path_buf(),
            receipt_file,
            receipts: Mutex::new(receipts),
            foreground: Mutex::new(ForegroundState::default()),
        }
    }

    pub(crate) fn set_foreground(
        &self,
        is_app_foreground: Option<bool>,
        active_conversation_id: Option<Option<String>>,
        active_workspace_id: Option<Option<String>>,
    ) {
        if let Ok(mut fg) = self.foreground.lock() {
            if let Some(flag) = is_app_foreground {
                fg.is_app_foreground = flag;
            }
            if let Some(cid) = active_conversation_id {
                fg.active_conversation_id = cid.filter(|s| !s.trim().is_empty());
            }
            if let Some(ws) = active_workspace_id {
                fg.active_workspace_id = ws.filter(|s| !s.trim().is_empty());
            }
        }
    }

    pub(crate) fn mark_read(&self, task_id: &str, version: Option<u64>) -> Result<(), RpcError> {
        let key = task_id.trim();
        if key.is_empty() {
            return Ok(());
        }
        let mut guard = self
            .receipts
            .lock()
            .map_err(|_| RpcError::internal_error("notification receipts poisoned"))?;
        let entry = guard.entry(key.to_owned()).or_default();
        let target_version = version.unwrap_or_else(|| entry.attention_version.max(1));
        if target_version > entry.last_read_attention_version {
            entry.last_read_attention_version = target_version;
        }
        entry.updated_at = Utc::now().to_rfc3339();
        save_receipts(&self.receipt_file, &guard)
    }

    fn read_settings(&self) -> (NotificationSettings, String) {
        let settings_path = self.data_home.join("settings.json");
        let parsed = fs::read_to_string(&settings_path)
            .ok()
            .and_then(|raw| serde_json::from_str::<Value>(&raw).ok())
            .unwrap_or_else(|| json!({}));
        let locale = parsed["locale"]
            .as_str()
            .map(str::to_owned)
            .unwrap_or_else(|| "zh-CN".to_owned());
        let raw = parsed.get("taskNotifications");
        let bool_default_true = |key: &str| {
            raw.and_then(|obj| obj.get(key))
                .and_then(Value::as_bool)
                .unwrap_or(true)
        };
        let settings = NotificationSettings {
            enabled: bool_default_true("enabled"),
            completed: bool_default_true("completed"),
            failed: bool_default_true("failed"),
            waiting_user: bool_default_true("waitingUser"),
            interrupted: bool_default_true("interrupted"),
            suppress_when_viewing_same_conversation: bool_default_true(
                "suppressWhenViewingSameConversation",
            ),
        };
        (settings, locale)
    }

    fn evaluate_internal(
        &self,
        input: &EvaluateParams,
    ) -> Result<(Value, Option<peer_contract::events::HostNotification>), RpcError> {
        let (settings, default_locale) = self.read_settings();
        let locale = input
            .locale
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(default_locale.as_str());
        let fg = self
            .foreground
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default();

        if input.kind.as_deref() == Some("project_agent") {
            return self.evaluate_project_agent(input, &fg);
        }

        let task_id = input.task_id.as_deref().map(str::trim).unwrap_or("");
        if task_id.is_empty() {
            return Ok((
                json!({ "action": "skip", "reason": "missing_task_id", "shown": false }),
                None,
            ));
        }
        let next_status = input.status.as_deref().map(str::trim).unwrap_or("");
        if !matches!(
            next_status,
            "completed" | "failed" | "waiting_user" | "interrupted"
        ) {
            return Ok((
                json!({ "action": "skip", "reason": "non_notifiable_status", "shown": false }),
                None,
            ));
        }

        let mut guard = self
            .receipts
            .lock()
            .map_err(|_| RpcError::internal_error("notification receipts poisoned"))?;
        let receipt = guard.entry(task_id.to_owned()).or_default();
        let prev_status = input
            .previous_status
            .as_deref()
            .or(receipt.last_status.as_deref());
        let is_transition = prev_status != Some(next_status);
        let attention_version = if is_transition {
            receipt.attention_version.saturating_add(1)
        } else {
            receipt.attention_version
        };
        receipt.attention_version = attention_version;
        receipt.last_status = Some(next_status.to_owned());
        receipt.updated_at = Utc::now().to_rfc3339();

        let dedupe_key = format!("{task_id}#{attention_version}");
        if !settings.enabled {
            let _ = save_receipts(&self.receipt_file, &guard);
            return Ok((
                json!({
                    "action": "skip",
                    "reason": "disabled",
                    "attentionVersion": attention_version,
                    "dedupeKey": dedupe_key,
                    "shown": false,
                }),
                None,
            ));
        }
        let status_enabled = match next_status {
            "completed" => settings.completed,
            "failed" => settings.failed,
            "waiting_user" => settings.waiting_user,
            "interrupted" => settings.interrupted,
            _ => false,
        };
        if !status_enabled {
            let _ = save_receipts(&self.receipt_file, &guard);
            return Ok((
                json!({
                    "action": "skip",
                    "reason": "status_disabled",
                    "attentionVersion": attention_version,
                    "dedupeKey": dedupe_key,
                    "shown": false,
                }),
                None,
            ));
        }
        if !is_transition
            || receipt.last_notified_attention_version >= attention_version
            || receipt.last_read_attention_version >= attention_version
        {
            let _ = save_receipts(&self.receipt_file, &guard);
            return Ok((
                json!({
                    "action": "skip",
                    "reason": "duplicate",
                    "attentionVersion": attention_version,
                    "dedupeKey": dedupe_key,
                    "shown": false,
                }),
                None,
            ));
        }
        if settings.suppress_when_viewing_same_conversation
            && fg.is_app_foreground
            && let (Some(active), Some(target)) = (
                fg.active_conversation_id.as_deref(),
                input.conversation_id.as_deref().filter(|s| !s.is_empty()),
            )
            && active == target
        {
            let _ = save_receipts(&self.receipt_file, &guard);
            return Ok((
                json!({
                    "action": "skip",
                    "reason": "foreground_same_conversation",
                    "attentionVersion": attention_version,
                    "dedupeKey": dedupe_key,
                    "shown": false,
                }),
                None,
            ));
        }

        let (title, body) = build_task_copy(
            next_status,
            input.title.as_deref(),
            input.short_error.as_deref(),
            input.waiting_reason.as_deref(),
            locale,
        );
        receipt.last_notified_attention_version = attention_version;
        save_receipts(&self.receipt_file, &guard)?;

        let show_payload = peer_contract::events::HostNotification {
            id: Some(dedupe_key),
            title,
            body,
            route_payload: Some(peer_contract::events::NotificationRoute {
                kind: "conversation".into(),
                source: "system-notification".into(),
                task_id: Some(task_id.into()),
                conversation_id: input.conversation_id.clone(),
                workspace_path: input.workspace_path.clone(),
                message_id: input.message_id.clone(),
                attention_version: Some(attention_version),
                event_id: None,
                workspace_id: None,
            }),
        };

        Ok((
            json!({
                "action": "notify",
                "reason": "notified",
                "attentionVersion": attention_version,
                "dedupeKey": show_payload.id,
                "copy": { "title": show_payload.title, "body": show_payload.body },
                "shown": true,
            }),
            Some(show_payload),
        ))
    }

    fn evaluate_project_agent(
        &self,
        input: &EvaluateParams,
        fg: &ForegroundState,
    ) -> Result<(Value, Option<peer_contract::events::HostNotification>), RpcError> {
        let decision = input.surfacing_decision.as_deref().unwrap_or("");
        if decision != "interrupt" {
            return Ok((
                json!({ "action": "skip", "reason": "not_interrupt", "shown": false }),
                None,
            ));
        }
        let ws_id = input.workspace_id.as_deref().map(str::trim).unwrap_or("");
        if fg.is_app_foreground
            && !ws_id.is_empty()
            && fg.active_workspace_id.as_deref() == Some(ws_id)
        {
            return Ok((
                json!({ "action": "skip", "reason": "foreground_same_bot", "shown": false }),
                None,
            ));
        }
        let event_id = input
            .event_id
            .as_deref()
            .or(input.task_id.as_deref())
            .map(str::trim)
            .unwrap_or("");
        if event_id.is_empty() {
            return Ok((
                json!({ "action": "skip", "reason": "missing_event", "shown": false }),
                None,
            ));
        }

        let mut guard = self
            .receipts
            .lock()
            .map_err(|_| RpcError::internal_error("notification receipts poisoned"))?;
        let receipt = guard.entry(event_id.to_owned()).or_default();
        if receipt.last_notified_attention_version >= 1 {
            return Ok((
                json!({
                    "action": "skip",
                    "reason": "duplicate",
                    "eventId": event_id,
                    "shown": false,
                }),
                None,
            ));
        }
        receipt.attention_version = 1;
        receipt.last_notified_attention_version = 1;
        receipt.updated_at = Utc::now().to_rfc3339();
        save_receipts(&self.receipt_file, &guard)?;

        let title = input
            .bot_name
            .as_deref()
            .or(input.title.as_deref())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("Peer Agent");
        let body = format_bot_notification_body(
            input.body.as_deref().unwrap_or(""),
            input.card_summary.as_deref().unwrap_or(""),
        );
        let show_payload = peer_contract::events::HostNotification {
            id: Some(format!("{event_id}#1")),
            title: title.into(),
            body: body.clone(),
            route_payload: Some(peer_contract::events::NotificationRoute {
                kind: "bot".into(),
                source: "project-agent-notification".into(),
                event_id: Some(event_id.into()),
                workspace_id: Some(ws_id.into()),
                message_id: input.message_id.clone(),
                attention_version: Some(1),
                task_id: None,
                conversation_id: None,
                workspace_path: None,
            }),
        };
        Ok((
            json!({
                "action": "notify",
                "reason": "interrupt",
                "eventId": event_id,
                "dedupeKey": show_payload.id,
                "copy": { "title": title, "body": body },
                "shown": true,
            }),
            Some(show_payload),
        ))
    }
}

fn load_receipts(path: &Path) -> HashMap<String, NotificationReceipt> {
    let Ok(raw) = fs::read_to_string(path) else {
        return HashMap::new();
    };
    let Ok(val) = serde_json::from_str::<Value>(&raw) else {
        return HashMap::new();
    };
    let map_val = val.get("receipts").unwrap_or(&val);
    serde_json::from_value(map_val.clone()).unwrap_or_default()
}

fn save_receipts(
    path: &Path,
    receipts: &HashMap<String, NotificationReceipt>,
) -> Result<(), RpcError> {
    let mut entries: Vec<(&String, &NotificationReceipt)> = receipts.iter().collect();
    if entries.len() > MAX_RECEIPTS {
        entries.sort_by(|a, b| b.1.updated_at.cmp(&a.1.updated_at));
        entries.truncate(MAX_RECEIPTS);
    }
    let kept: HashMap<&String, &NotificationReceipt> = entries.into_iter().collect();
    let payload = json!({
        "version": 1,
        "receipts": kept,
    });
    let bytes = serde_json::to_vec_pretty(&payload)
        .map_err(|err| RpcError::internal_error(err.to_string()))?;
    atomic_write_private(path, &bytes)
        .map_err(|err| RpcError::internal_error(format!("receipt_write_failed: {err}")))
}

fn truncate_text(raw: &str, max_chars: usize) -> String {
    let flat: String = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.is_empty() {
        return String::new();
    }
    let count = flat.chars().count();
    if count <= max_chars {
        return flat;
    }
    if max_chars <= 1 {
        return "…".to_owned();
    }
    let prefix: String = flat.chars().take(max_chars - 1).collect();
    format!("{prefix}…")
}

fn first_sentence(flat: &str) -> String {
    let chars: Vec<char> = flat.chars().collect();
    for (idx, &ch) in chars.iter().enumerate() {
        if matches!(ch, '。' | '！' | '？' | '!' | '?') {
            return chars[..=idx].iter().collect();
        }
        if ch == '.' && (idx == chars.len() - 1 || chars[idx + 1] == ' ') {
            return chars[..=idx].iter().collect();
        }
    }
    flat.to_owned()
}

fn format_bot_notification_body(text: &str, card_summary: &str) -> String {
    let raw = if !text.trim().is_empty() {
        text
    } else {
        card_summary
    };
    let flat: String = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.is_empty() {
        return String::new();
    }
    first_sentence(&flat)
        .chars()
        .take(NOTIFICATION_BODY_MAX)
        .collect()
}

fn build_task_copy(
    status: &str,
    title: Option<&str>,
    short_error: Option<&str>,
    waiting_reason: Option<&str>,
    locale: &str,
) -> (String, String) {
    let zh = locale.is_empty() || locale.to_ascii_lowercase().starts_with("zh");
    let untitled = if zh {
        "未命名任务"
    } else {
        "Untitled task"
    };
    let task_title = {
        let t = truncate_text(title.unwrap_or(""), 60);
        if t.is_empty() { untitled.to_owned() } else { t }
    };
    match status {
        "completed" => (
            if zh {
                "任务已完成"
            } else {
                "Task completed"
            }
            .to_owned(),
            task_title,
        ),
        "failed" => {
            let err_short = truncate_text(short_error.unwrap_or(""), 80);
            let body = if err_short.is_empty() {
                task_title
            } else {
                format!("{task_title}: {err_short}")
            };
            (if zh { "任务失败" } else { "Task failed" }.to_owned(), body)
        }
        "interrupted" => (
            if zh {
                "已暂停，待恢复"
            } else {
                "Task paused"
            }
            .to_owned(),
            task_title,
        ),
        "waiting_user" => {
            let heading = match waiting_reason.unwrap_or("input") {
                "permission" => {
                    if zh {
                        "需要你的授权"
                    } else {
                        "Permission needed"
                    }
                }
                "confirmation" => {
                    if zh {
                        "需要你的确认"
                    } else {
                        "Confirmation needed"
                    }
                }
                _ => {
                    if zh {
                        "需要你的回复"
                    } else {
                        "Reply needed"
                    }
                }
            };
            (heading.to_owned(), task_title)
        }
        _ => (
            if zh { "任务更新" } else { "Task updated" }.to_owned(),
            task_title,
        ),
    }
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SetForegroundParams {
    #[serde(default)]
    is_app_foreground: Option<bool>,
    #[serde(default)]
    active_conversation_id: Option<Value>,
    #[serde(default)]
    active_workspace_id: Option<Value>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct MarkReadParams {
    task_id: String,
    #[serde(default)]
    attention_version: Option<u64>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct EvaluateParams {
    #[serde(default)]
    pub kind: Option<String>,
    #[serde(default)]
    pub task_id: Option<String>,
    #[serde(default)]
    pub event_id: Option<String>,
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default)]
    pub previous_status: Option<String>,
    #[serde(default)]
    pub surfacing_decision: Option<String>,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub bot_name: Option<String>,
    #[serde(default)]
    pub body: Option<String>,
    #[serde(default)]
    pub card_summary: Option<String>,
    #[serde(default)]
    pub short_error: Option<String>,
    #[serde(default)]
    pub waiting_reason: Option<String>,
    #[serde(default)]
    pub conversation_id: Option<String>,
    #[serde(default)]
    pub workspace_id: Option<String>,
    #[serde(default)]
    pub workspace_path: Option<String>,
    #[serde(default)]
    pub message_id: Option<String>,
    #[serde(default)]
    pub locale: Option<String>,
}

pub fn handle_set_foreground(ctx: &ServerContext, params_val: Value) -> Result<Value, RpcError> {
    let params: SetForegroundParams = if params_val.is_null() {
        SetForegroundParams::default()
    } else {
        serde_json::from_value(params_val).map_err(|err| {
            RpcError::invalid_params(format!(
                "Invalid notifications.set_foreground params: {err}"
            ))
        })?
    };
    let active_conv = params
        .active_conversation_id
        .map(|v| v.as_str().map(str::to_owned));
    let active_ws = params
        .active_workspace_id
        .map(|v| v.as_str().map(str::to_owned));
    ctx.notifications()
        .set_foreground(params.is_app_foreground, active_conv, active_ws);
    Ok(json!({ "ok": true }))
}

pub fn handle_mark_read(ctx: &ServerContext, params_val: Value) -> Result<Value, RpcError> {
    let params: MarkReadParams = serde_json::from_value(params_val).map_err(|err| {
        RpcError::invalid_params(format!("Invalid notifications.mark_read params: {err}"))
    })?;
    ctx.notifications()
        .mark_read(&params.task_id, params.attention_version)?;
    Ok(json!({ "ok": true }))
}

pub async fn handle_evaluate(ctx: &ServerContext, params_val: Value) -> Result<Value, RpcError> {
    let params: EvaluateParams = if params_val.is_null() {
        EvaluateParams::default()
    } else {
        serde_json::from_value(params_val).map_err(|err| {
            RpcError::invalid_params(format!("Invalid notifications.evaluate params: {err}"))
        })?
    };
    let (decision, show_payload) = ctx.notifications().evaluate_internal(&params)?;
    if let Some(payload) = show_payload {
        let _ = ctx
            .peer
            .emit::<peer_contract::registry::HostNotificationShow>(payload)
            .await;
    }
    Ok(decision)
}

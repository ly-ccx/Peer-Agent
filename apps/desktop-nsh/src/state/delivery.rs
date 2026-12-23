//! Keep host observations separate from the conversation page and versioned attempt actions.
use super::*;
use peer_core_rpc::LocalCoreError;
use serde_json::{Value, json};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Status {
    enabled: Option<bool>,
    owned: Option<bool>,
    blocker: Value,
    failure: Option<String>,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Recovery {
    Activate,
    Retry,
    Reconcile {
        logical: String,
        attempt: String,
        generation: u64,
        action: String,
        version: u64,
    },
    ConfirmSkip {
        logical: String,
        attempt: String,
        generation: u64,
        action: String,
        version: u64,
    },
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Notice {
    pub busy: bool,
    pub unknown: bool,
    pub refresh: bool,
    pub reason: String,
    pub action: Option<Recovery>,
    pub confirmation: Option<Recovery>,
}

pub(crate) fn safe_message(raw: &str) -> String {
    let mut secret = false;
    raw.split_whitespace()
        .take(36)
        .map(|word| {
            let lower = word.to_ascii_lowercase();
            // Keep symbolic Core failures visible, but never pass through a following secret.
            let error_code = word.len() <= 64
                && word.contains('_')
                && word
                    .bytes()
                    .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_')
                && [
                    "_MISSING",
                    "_UNAVAILABLE",
                    "_INVALID",
                    "_EXPIRED",
                    "_REQUIRED",
                    "_FAILED",
                    "_DENIED",
                    "_NOT_FOUND",
                ]
                .iter()
                .any(|suffix| word.ends_with(suffix));
            let sensitive = !error_code
                && [
                    "bearer",
                    "token",
                    "password",
                    "secret",
                    "api_key",
                    "apikey",
                    "authorization",
                    "credential",
                ]
                .iter()
                .any(|k| lower.contains(k));
            let mask = secret
                || sensitive
                || word.contains('/')
                || word.contains('\\')
                || lower.contains("sk-")
                || word.len() > 96;
            secret = sensitive && !word.contains('=');
            if mask { "…" } else { word }
        })
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(180)
        .collect()
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Scope {
    Bot(String, String),
    Group(String),
}
impl Scope {
    pub fn bot(s: &RuntimeSnapshot, ws: &str) -> Self {
        Self::Bot(
            ws.into(),
            s.conversations
                .get(ws)
                .map(|c| c.logical_conversation_id.clone())
                .filter(|id| !id.is_empty())
                .or_else(|| {
                    s.bots
                        .iter()
                        .find(|b| b.workspace_id == ws)
                        .map(BotListItem::effective_conversation_id)
                })
                .unwrap_or_default(),
        )
    }
    pub fn visible<'a>(&self, s: &'a RuntimeSnapshot) -> Option<&'a str> {
        s.chat_error
            .as_ref()
            .filter(|(owner, _)| owner == self)
            .map(|(_, text)| text.as_str())
    }
    pub(super) fn check(self, b: &RuntimeBridge, result: Result<Value, LocalCoreError>) -> bool {
        if result
            .as_ref()
            .is_ok_and(|v| v["ok"] != false && v["success"] != false && v["error"].is_null())
        {
            b.update_snapshot(|s| {
                if self.visible(s).is_some() {
                    s.chat_error = None
                }
            });
            return true;
        }
        b.update_snapshot(|s| {
            let zh = s.locale.starts_with("zh");
            s.chat_error = Some((
                self,
                match result {
                    Ok(v) => rejection(&v, zh),
                    Err(e) => error(&e, zh),
                },
            ));
        });
        false
    }
}
pub(crate) fn translated(raw: &str, zh: bool) -> Option<&'static str> {
    let code = raw.to_ascii_uppercase();
    let has = |words: &[&str]| words.iter().any(|w| code.contains(w));
    let (cn, en) = if has(&["ATTACHMENT_UNSUPPORTED"]) {
        (
            "无法使用此附件。请移除不支持的文件。视频可放入项目目录，在消息中告诉助手路径。",
            "Unsupported attachment. Remove it, put the video in the project and share its path.",
        )
    } else if has(&["ATTACHMENT", "PATH_DENIED"]) {
        (
            "无法使用此附件。请检查文件位置和权限后重新选择。",
            "Check file access and select the attachment again.",
        )
    } else if has(&["MODEL_MISMATCH"]) {
        (
            "当前引擎绑定或凭据可能已变化，请核对引擎与模型后重新发送。",
            "Check your engine and model before resending.",
        )
    } else if has(&[
        "RUNTIME_LOGIN_BEFORE_LAUNCH",
        "CLAUDE_UNAUTHORIZED",
        "AUTH_REQUIRED",
        "AUTH_REJECTED",
        "OAUTH_FAILED",
        "CREDENTIAL_MISSING",
    ]) {
        (
            "执行引擎需要登录或授权，请在引擎设置中检查账号和凭据。",
            "Sign in or check your account in engine settings.",
        )
    } else if has(&["CAPACITY", "RATE_LIMIT", "OVERLOADED"]) {
        (
            "模型服务繁忙，请稍后重试。",
            "The model is busy. Try again later.",
        )
    } else if has(&["NETWORK_ERROR", "TIMEOUT", "STREAM_DISCONNECTED"]) {
        (
            "连接中断或等待回复超时，请检查网络后重试。",
            "Connection lost or timed out. Check your network and try again.",
        )
    } else if has(&["WORKTREE_FENCED"]) {
        (
            "工作目录仍受保护，请先检查正在运行的任务和占用情况。",
            "Check active tasks and workspace use before continuing.",
        )
    } else {
        return None;
    };
    Some(if zh { cn } else { en })
}
pub(crate) fn human(raw: &str, zh: bool) -> String {
    if let Some(text) = translated(raw, zh) {
        return text.into();
    }
    if raw
        .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
        .any(|w| w.contains('_') && !w.bytes().any(|c| c.is_ascii_lowercase()))
        || (zh && raw.is_ascii())
    {
        return if zh {
            "操作未完成，请检查输入和引擎设置后重试。"
        } else {
            "Check your input and engine settings, then try again."
        }
        .into();
    }
    safe_message(raw)
}
pub(crate) fn error(e: &LocalCoreError, zh: bool) -> String {
    match e {
        LocalCoreError::Rpc(r) => human(&format!("{} {}", r.code, r.message), zh),
        LocalCoreError::Protocol { message } => human(message, zh),
        _ => startup::reason(e, zh).into(),
    }
}
pub(crate) fn rejection(v: &Value, zh: bool) -> String {
    let fields = [
        &v["errorCode"],
        &v["code"],
        &v["error"]["code"],
        &v["error"],
        &v["error"]["message"],
        &v["message"],
        &v["reason"],
        &v["status"],
    ];
    let detail = fields
        .into_iter()
        .filter_map(|v| match v {
            Value::String(s) => Some(s.clone()),
            Value::Number(n) => Some(n.to_string()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join(" · ");
    if !detail.is_empty() {
        human(&detail, zh)
    } else if zh {
        "本地服务未返回有效回执".into()
    } else {
        "Missing or invalid service receipt".into()
    }
}

pub(super) fn accept(s: &mut RuntimeSnapshot, ws: String, p: ProjectionSnapshot) -> bool {
    if s.bots
        .iter()
        .find(|b| b.workspace_id == ws)
        .is_none_or(|b| b.effective_conversation_id() != p.logical_conversation_id)
        || s.projections.get(&ws).is_some_and(|old| {
            old.logical_conversation_id == p.logical_conversation_id
                && (old.generation, old.snapshot_seq) > (p.generation, p.snapshot_seq)
        })
    {
        return false;
    }
    s.projections.insert(ws, p);
    true
}

pub(super) async fn status(rpc: &PeerRpcClient, b: &RuntimeBridge, ws: &str) -> Option<bool> {
    let generation = b.snapshot().generation;
    let result = rpc
        .inner()
        .request_with_timeout(
            "project.bot.hostStatus",
            json!({"workspaceId":ws}),
            Duration::from_secs(5),
        )
        .await;
    let mut enabled = None;
    b.update_snapshot(|s| {
        if s.generation != generation {
            return;
        }
        let zh = s.locale.starts_with("zh");
        let state = match result {
            Ok(v) if v["ok"] != false && v["enabled"].is_boolean() => {
                enabled = v["enabled"].as_bool();
                if enabled == Some(true) {
                    s.host_error = None;
                }
                Status {
                    enabled,
                    owned: v["ownedWorkspaces"]
                        .as_array()
                        .map(|a| a.iter().any(|i| i == ws)),
                    blocker: v["inputDeliveryBlockers"][ws].clone(),
                    failure: None,
                }
            }
            other => Status {
                failure: Some(match other {
                    Err(e) => error(&e, zh),
                    Ok(v) => rejection(&v, zh),
                }),
                ..Default::default()
            },
        };
        s.host_status.insert(ws.into(), state);
    });
    enabled
}

fn pending(c: &ConversationThreadState) -> bool {
    use DeliveryReceiptState::*;
    c.delivery_blocker.is_some()
        || c.messages.iter().any(|m| {
            matches!(
                m.delivery_state,
                Queued | WaitingForTurn | Uncertain | Blocked | Held | ModelUnavailable
            )
        })
}
pub(super) async fn probe(rpc: &PeerRpcClient, b: &RuntimeBridge, ws: &str) {
    let snap = b.presentation_snapshot();
    if snap.host_error.is_some() || snap.conversations.get(ws).is_some_and(pending) {
        status(rpc, b, ws).await;
    }
}
pub(super) async fn changed(rpc: &PeerRpcClient, b: &RuntimeBridge, params: &Value) {
    let snap = b.snapshot();
    for bot in &snap.bots {
        let ws = &bot.workspace_id;
        if params["workspaceId"].as_str().is_some_and(|id| id != ws)
            || params["workspaceIds"]
                .as_array()
                .is_some_and(|ids| !ids.is_empty() && !ids.iter().any(|id| id == ws))
        {
            continue;
        }
        hydrate_single_projection(rpc, b, ws).await;
        if snap.conversations.get(ws).is_some_and(|c| c.loaded) {
            hydrate_conversation_window(rpc, b, ws, None).await;
        }
    }
}

fn interruption(a: &Value, when: &str, zh: bool) -> String {
    let f = &a["failure"];
    let engine = a["runtimeManifestId"]
        .as_str()
        .or_else(|| a["runtimeKind"].as_str())
        .map(crate::ui::icons::runtime_brand_label)
        .unwrap_or_else(|| {
            match f["failureStage"].as_str() {
                Some("claude_turn") => "Claude Code",
                Some("codex_turn") => "Codex",
                Some("acp_turn") if zh => "外部引擎",
                Some("acp_turn") => "External engine",
                _ => "",
            }
            .into()
        });
    let engine = if engine.is_empty() {
        String::new()
    } else if zh {
        format!(" {engine} ")
    } else {
        format!(" {engine}")
    };
    let facts = if matches!(
        f["failureStage"].as_str(),
        Some("codex_turn" | "acp_turn" | "claude_turn" | "lease_recovery" | "timeline")
    ) && f["retryable"] == false
        && f["subject"]["attemptId"] == a["attemptId"]
    {
        // A driver having started is not proof of a dispatched user message.
        // Preserve the execution fence and surface the precise setup failure.
        if matches!(
            f["causeCode"].as_str(),
            Some(
                "RUNTIME_CONTROL_HTTP_UNAVAILABLE"
                    | "RUNTIME_CONTROL_DISCOVERY_TIMEOUT"
                    | "RUNTIME_CONTROL_UNAVAILABLE"
            )
        ) {
            let title =
                super::failure::present(f["causeCode"].as_str().unwrap_or_default(), "", false, zh)
                    .title;
            return if zh {
                format!("{title}后续消息已暂停。")
            } else {
                format!("{title} Later messages are paused.")
            };
        }
        match f["causeCode"].as_str() {
            Some("LEASE_EXPIRED") => Some((
                "长时间未收到执行状态，暂时无法确认结果",
                "no recent status updates, outcome unconfirmed",
            )),
            Some("EXECUTION_INTERRUPTED") => Some((
                "执行中断，结果未确认",
                "execution interrupted, outcome unconfirmed",
            )),
            Some("STREAM_DISCONNECTED") => Some(("连接意外断开", "connection lost")),
            Some("PROCESS_EXITED") => Some(("执行进程意外退出", "process exited unexpectedly")),
            Some("PROTOCOL_TIMEOUT") => Some(("等待响应超时", "response timed out")),
            Some("FRAME_LIMIT") => Some(("响应过大", "response too large")),
            Some("INVALID_FRAME") => Some(("响应格式异常", "invalid response")),
            Some("ENGINE_ERROR") => Some(("引擎报告错误", "engine reported an error")),
            Some("APPROVAL_UNRECONCILED") => {
                Some(("操作结果未确认", "operation result unconfirmed"))
            }
            Some("STOP_UNCONFIRMED") => Some(("未能确认停止", "stop unconfirmed")),
            _ => None,
        }
    } else {
        None
    };
    let duration = f["durationMs"]
        .as_u64()
        .filter(|ms| *ms >= 1000)
        .map(|ms| ms.saturating_add(500) / 1000);
    let lead = match (zh, facts) {
        (true, Some((cause, _))) => {
            let elapsed = duration
                .map(|n| format!("在运行约 {n} 秒后"))
                .unwrap_or_default();
            format!("{when} 的{engine}回合{elapsed}中断（{cause}）。")
        }
        (false, Some((_, cause))) => {
            let elapsed = duration
                .map(|n| format!(" after about {n} seconds"))
                .unwrap_or_default();
            format!("The {when}{engine} turn was interrupted{elapsed} ({cause}). ")
        }
        (true, None) => format!("{when} 的回合缺少中断详情，请先核对执行结果。"),
        (false, None) => {
            format!("The {when} turn has no interruption details. Check the outcome first. ")
        }
    };
    lead + if zh {
        "为避免重复执行，已暂停处理后续消息。"
    } else {
        "Later messages are paused to avoid repeating work."
    }
}

fn notice(s: &RuntimeSnapshot, ws: &str, c: &ConversationThreadState) -> Option<Notice> {
    let zh = s.locale.starts_with("zh");
    let tr = |cn: &'static str, en: &'static str| if zh { cn } else { en };
    let show = |reason: String, action| {
        Some(Notice {
            busy: s.recovering.contains(ws),
            unknown: false,
            refresh: true,
            reason,
            action,
            confirmation: None,
        })
    };
    let host = s.host_status.get(ws);
    let queued = pending(c);
    if let Some(p) = s.projections.get(ws).filter(|p| {
        !p.logical_conversation_id.is_empty()
            && p.logical_conversation_id == c.logical_conversation_id
    }) {
        // V1 projects unfinished phases as running. It does not expose a scheduler lane.
        let live = p
            .attempts
            .iter()
            .filter(|a| a["supersededByAttemptId"].is_null());
        if let Some(a) = live
            .clone()
            .filter(|a| a["state"] == "effect_unknown")
            .min_by_key(|a| a["createdAtMs"].as_u64().unwrap_or(0))
        {
            let projected = |kind: &str| {
                p.actions.iter().find_map(|x| {
                    if x["kind"] != kind
                        || x["enabled"] != true
                        || x["version"] != a["version"]
                        || x["subject"]["attemptId"].as_str()? != a["attemptId"].as_str()?
                        || !a["actionIds"].as_array()?.contains(&x["actionId"])
                    {
                        return None;
                    }
                    let logical = p.logical_conversation_id.clone();
                    let generation = p.generation;
                    let attempt = a["attemptId"].as_str()?.to_owned();
                    let action = x["actionId"].as_str()?.to_owned();
                    let version = x["version"].as_u64()?;
                    Some(if kind == "reconcile" {
                        Recovery::Reconcile {
                            logical,
                            generation,
                            attempt,
                            action,
                            version,
                        }
                    } else {
                        Recovery::ConfirmSkip {
                            logical,
                            generation,
                            attempt,
                            action,
                            version,
                        }
                    })
                })
            };
            let action = projected("reconcile");
            let confirmation = action
                .as_ref()
                .filter(|r| s.checked_turns.get(ws) == Some(*r))
                .and_then(|_| projected("confirm_skip_unknown"));
            let when = a["createdAtMs"]
                .as_u64()
                .map(|t| crate::local_time::display(&t.to_string()))
                .unwrap_or_else(|| tr("较早", "Earlier").to_owned());
            let count = live.filter(|a| a["state"] == "queued").count();
            let reason = match (confirmation.is_some(), zh) {
                (false, _) => interruption(a, &when, zh),
                (true, true) => {
                    let next = if count > 0 {
                        format!("继续处理排队的 {count} 条消息")
                    } else {
                        "恢复后续消息处理".into()
                    };
                    format!("{when} 的回合仍无法核实，可能已执行。确认后不会重发旧消息，将{next}。")
                }
                (true, false) => format!(
                    "{when} · This turn may have run. Skipping it resumes delivery without resending it. Queued messages: {count}."
                ),
            };
            return Some(Notice {
                busy: s.recovering.contains(ws),
                unknown: true,
                refresh: !s.connected
                    || host.is_some_and(|h| h.failure.is_some())
                    || s.command_error.is_some(),
                reason,
                action,
                confirmation,
            });
        }
    }
    if let Some(e) = &s.host_error {
        return show(
            format!(
                "{} · {e}",
                tr(
                    "本地助手激活未成功",
                    "Could not activate the local assistant"
                )
            ),
            Some(Recovery::Activate),
        );
    }
    if !queued {
        return None;
    }
    if host.and_then(|h| h.enabled) == Some(false) {
        return show(
            tr(
                "本地助手宿主未启用，消息等待投递",
                "Local assistant is disabled. Delivery is pending.",
            )
            .into(),
            Some(Recovery::Activate),
        );
    }
    let blockers = [host.map(|h| &h.blocker), c.delivery_blocker.as_ref()];
    if blockers
        .into_iter()
        .flatten()
        .any(|v| v["heldByOtherHost"] == true)
    {
        return show(
            tr(
                "当前工作区由其他设备或窗口持有",
                "Another device or window holds this workspace",
            )
            .into(),
            None,
        );
    }
    if let Some(v) = blockers.into_iter().flatten().find(|v| v.is_object()) {
        let mut reason = match v["stage"].as_str() {
            Some("model") => tr("模型配置暂不可用", "Model configuration unavailable"),
            _ => tr("消息投递受阻", "Message delivery blocked"),
        }
        .to_owned();
        if let Some(code) = v["errorCode"].as_str() {
            reason = human(code, zh)
        }
        return show(
            reason,
            v["suggestedActions"]
                .as_array()
                .is_some_and(|a| a.iter().any(|x| x == "retry"))
                .then_some(Recovery::Retry),
        );
    }
    if let Some(e) = host.and_then(|h| h.failure.as_ref()) {
        return show(
            format!(
                "{} · {e}",
                tr("无法读取助手状态", "Cannot check assistant status")
            ),
            None,
        );
    }
    // Ordinary queueing already has an inline receipt. Nothing here proves
    // a delivery failure until there is a concrete blocker or failed probe.
    None
}
pub(super) fn present(s: &mut RuntimeSnapshot) {
    for ws in s.conversations.keys().cloned().collect::<Vec<_>>() {
        let n = notice(s, &ws, &s.conversations[&ws]);
        if let Some(c) = s.conversations.get_mut(&ws) {
            c.delivery = n;
        }
    }
}
// Reject an early or stale confirmation before it can block the actual check.
// The worker revalidates the projection, and Core still enforces its CAS.
pub(super) fn begin_recovery(s: &mut RuntimeSnapshot, ws: &str, action: &Recovery) -> bool {
    if matches!(
        action,
        Recovery::ConfirmSkip { .. } | Recovery::Reconcile { .. }
    ) {
        let offered = s
            .conversations
            .get(ws)
            .and_then(|c| notice(s, ws, c))
            .and_then(|n| n.confirmation.or(n.action));
        if offered.as_ref() != Some(action) {
            return false;
        }
    }
    s.recovering.insert(ws.to_owned())
}

pub(super) async fn recover(
    rpc: &PeerRpcClient,
    b: &RuntimeBridge,
    ws: &str,
    action: Recovery,
) -> Option<Recovery> {
    let s = b.presentation_snapshot();
    let notice = s.conversations.get(ws)?.delivery.as_ref()?;
    if notice.action.as_ref() != Some(&action) && notice.confirmation.as_ref() != Some(&action) {
        return None;
    }
    let requested = action.clone();
    let zh = s.locale.starts_with("zh");
    let result = match action {
        Recovery::Activate => {
            startup::activate(rpc, b).await;
            Ok(json!({"ok":true}))
        }
        Recovery::Retry => rpc.retry_delivery(ws).await,
        Recovery::Reconcile {
            logical,
            action,
            version,
            attempt,
            ..
        }
        | Recovery::ConfirmSkip {
            logical,
            action,
            version,
            attempt,
            ..
        } => {
            let bot = s
                .bots
                .iter()
                .find(|bot| bot.workspace_id == ws && bot.effective_conversation_id() == logical)?;
            let mut params = json!({"workspaceId":ws,"botId":bot.effective_bot_id(),"logicalConversationId":logical,
                "operationId":format!("desktop-{action}-{version}"),"actionId":action,"expectedVersion":version});
            let method = if matches!(requested, Recovery::ConfirmSkip { .. }) {
                params["attemptId"] = json!(attempt);
                params["confirmed"] = json!(true);
                "project.bot.confirmSkipUnknown"
            } else {
                "project.bot.reconcileEffectUnknown"
            };
            rpc.inner().request(method, params).await
        }
    };
    let scope = Scope::bot(&s, ws);
    let mut pending = None;
    b.update_snapshot(|s| {
        let error = match result {
            Err(e) => Some(error(&e, zh)),
            Ok(v)
                if v["status"] == "pending_reconciliation"
                    && matches!(
                        v["reason"].as_str(),
                        Some("execution_not_proven" | "segment_integrity_unverified")
                    ) =>
            {
                pending = Some(requested);
                None
            }
            Ok(v) if v["status"] == "pending_reconciliation" => Some(
                if zh {
                    "当前工作区暂停处理，请先检查状态。"
                } else {
                    "Workspace paused. Check its status first."
                }
                .into(),
            ),
            Ok(v) if v["status"] == "committed" => {
                s.checked_turns.remove(ws);
                None
            }
            Ok(v) if v["ok"] == true => None,
            Ok(v) => Some(rejection(&v, zh)),
        };
        if error.is_some() || scope.visible(s).is_some() {
            s.chat_error = error.map(|e| (scope, e))
        }
    });
    hydrate_conversation_window(rpc, b, ws, None).await;
    hydrate_single_projection(rpc, b, ws).await;
    pending
}

pub(crate) fn check(b: &RuntimeBridge, result: Result<Value, LocalCoreError>) -> bool {
    if result
        .as_ref()
        .is_ok_and(|v| v["ok"] != false && v["success"] != false && v["error"].is_null())
    {
        return true;
    }
    b.update_snapshot(|s| {
        let zh = s.locale.starts_with("zh");
        s.command_error = Some(match result {
            Ok(v) => rejection(&v, zh),
            Err(e) => error(&e, zh),
        });
    });
    false
}
pub(super) fn group(
    b: &RuntimeBridge,
    result: Result<crate::rpc::group::GroupMutationResponse, LocalCoreError>,
) -> Option<crate::rpc::group::GroupMutationResponse> {
    match result {
        Ok(r) if r.ok => Some(r),
        other => {
            check(
                b,
                other.map(|r| json!({"ok":false,"code":r.code,"message":r.message})),
            );
            None
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn control_handshake_failure_keeps_the_attempt_fence_and_language() {
        for code in [
            "RUNTIME_CONTROL_HTTP_UNAVAILABLE",
            "RUNTIME_CONTROL_DISCOVERY_TIMEOUT",
            "RUNTIME_CONTROL_UNAVAILABLE",
        ] {
            let attempt = serde_json::json!({"attemptId":"a","failure":{"subject":{"attemptId":"a"},"causeCode":code,"failureStage":"acp_turn","retryable":false}});
            assert!(super::interruption(&attempt, "now", true).contains("消息尚未发送"));
            let en = super::interruption(&attempt, "now", false);
            assert!(en.contains("Your message was not sent.") && en.contains("paused"));
        }
    }
    use super::*;
    #[test]
    fn attachment_failure_stays_with_origin_and_has_one_readable_reason() {
        let mut s = RuntimeSnapshot::default();
        s.conversations
            .entry("research".into())
            .or_default()
            .logical_conversation_id = "first".into();
        let code = "CONVERSATION_ATTACHMENT_UNSUPPORTED";
        let msg = rejection(&json!({"code":code,"message":code}), true);
        assert!(msg.contains("项目目录") && !msg.contains(code) && !msg.contains(" · "));
        let scope = Scope::bot(&s, "research");
        s.chat_error = Some((scope.clone(), msg.clone()));
        assert_eq!(scope.visible(&s), Some(msg.as_str()));
        assert!(Scope::bot(&s, "Peer").visible(&s).is_none());
        assert!(Scope::Group("research".into()).visible(&s).is_none());
        s.conversations
            .get_mut("research")
            .unwrap()
            .logical_conversation_id = "second".into();
        assert!(Scope::bot(&s, "research").visible(&s).is_none());
        for code in [
            "MODEL_MISMATCH",
            "AUTH_REQUIRED",
            "RATE_LIMITED",
            "OVERLOADED",
            "NETWORK_ERROR",
            "WORKTREE_FENCED",
            "NEW_UNKNOWN_CODE",
        ] {
            assert!(!human(code, true).is_ascii())
        }
    }
    #[test]
    fn symbolic_failure_preserves_code_without_leaking_credentials() {
        assert_eq!(
            safe_message("CREDENTIAL_MISSING Bearer privateValue /secret/path"),
            "CREDENTIAL_MISSING … … …"
        );
    }
    #[test]
    fn acknowledged_queue_preserves_page_blocker_and_only_versioned_reconciliation() {
        let mut s = RuntimeSnapshot::default();
        s.bots.push(BotListItem {
            workspace_id: "w".into(),
            logical_conversation_id: "l".into(),
            ..Default::default()
        });
        let page = crate::rpc::decode_read_conversation(
            &json!({"logicalConversationId":"l","pendingInputs":[],"deliveryBlocker":{"stage":"model","suggestedActions":["retry"]},"messages":[{"id":"m","role":"user","inputId":"a","content":"hello"}]}),
        );
        merge_conversation_page(s.conversations.entry("w".into()).or_default(), page, false);
        let mut p:ProjectionSnapshot=serde_json::from_value(json!({"snapshotSeq":10,"logicalConversationId":"l","attempts":[{"inputId":"a","state":"queued"}]})).unwrap();
        accept(&mut s, "w".into(), p.clone());
        receipts::present(&mut s);
        let notice_for = |s: &RuntimeSnapshot| notice(s, "w", &s.conversations["w"]).unwrap();
        assert_eq!(notice_for(&s).action, Some(Recovery::Retry));
        assert_eq!(
            s.conversations["w"].messages[0].delivery_state,
            DeliveryReceiptState::Queued
        );
        p.attempts
            .push(json!({"attemptId":"old","state":"running","inputId":"older"}));
        p.snapshot_seq = 11;
        accept(&mut s, "w".into(), p.clone());
        // A running attempt may belong to this input. It cannot replace
        // an authoritative model blocker or create a transient banner.
        assert_eq!(notice_for(&s).reason, "模型配置暂不可用");
        assert_eq!(notice_for(&s).action, Some(Recovery::Retry));
        s.conversations.get_mut("w").unwrap().delivery_blocker = None;
        assert!(notice(&s, "w", &s.conversations["w"]).is_none());
        p.snapshot_seq = 12;
        p.attempts[1] =
            json!({"attemptId":"old","state":"effect_unknown","version":3,"actionIds":["check"]});
        p.actions.push(json!({"kind":"reconcile","version":2,"actionId":"check","enabled":true,"subject":{"attemptId":"old"}}));
        accept(&mut s, "w".into(), p.clone());
        assert_eq!(notice_for(&s).action, None);
        p.snapshot_seq = 13;
        p.actions[0]["version"] = json!(3);
        accept(&mut s, "w".into(), p.clone());
        p.snapshot_seq = 9;
        p.attempts.clear();
        accept(&mut s, "w".into(), p);
        assert!(matches!(
            notice_for(&s).action,
            Some(Recovery::Reconcile { version: 3, .. })
        ));
        s.projections.clear();
        s.host_status.insert(
            "w".into(),
            Status {
                blocker: json!({"heldByOtherHost":true}),
                ..Default::default()
            },
        );
        assert!(notice_for(&s).reason.contains("其他设备"));
        assert_eq!(notice_for(&s).action, None);
    }
}

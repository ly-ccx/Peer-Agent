//! Cross-platform native system notifications with event deduplication,
//! Do-Not-Disturb guardrails, and click-through deep routing into Bot / Group / Matter
//! (ADR 166 §4.1 #16, §5.3).

#![forbid(unsafe_code)]

use std::{
    collections::HashMap,
    time::{Duration, Instant},
};

use nsh_core::notifications::Notification;

use crate::rpc::SettingsSection;

/// Default deduplication window preventing duplicate bursts for the same logical event.
pub const NOTIFICATION_DEDUP_WINDOW: Duration = Duration::from_secs(30);

/// Maximum number of click-through target entries retained in memory.
pub const MAX_TRACKED_TARGETS: usize = 128;

/// Category of desktop notification emitted by Peer Agent.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum NotificationCategory {
    TaskCompleted,
    NeedsYou,
    ApprovalRequired,
    UpdateReady,
    EmergencyStop,
}

impl NotificationCategory {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::TaskCompleted => "task_completed",
            Self::NeedsYou => "needs_you",
            Self::ApprovalRequired => "approval_required",
            Self::UpdateReady => "update_ready",
            Self::EmergencyStop => "emergency_stop",
        }
    }

    pub fn from_wire(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "needs_you" | "needs-you" | "attention" => Self::NeedsYou,
            "approval" | "approval_required" | "permission" => Self::ApprovalRequired,
            "update" | "update_ready" | "updater" => Self::UpdateReady,
            "emergency_stop" | "computer_use_stop" => Self::EmergencyStop,
            _ => Self::TaskCompleted,
        }
    }

    /// Emergency stop & interactive approval alerts remain visible even under quiet mode,
    /// while routine completions respect DND / mute settings.
    pub const fn bypasses_quiet_mode(self) -> bool {
        matches!(self, Self::EmergencyStop)
    }
}

/// Destination opened and focused when the user clicks an OS notification.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NotificationTarget {
    Bot {
        workspace_id: String,
        matter_id: Option<String>,
    },
    Group {
        group_id: String,
    },
    Matter {
        matter_id: String,
        workspace_id: Option<String>,
    },
    Settings(SettingsSection),
    MainWindow,
}

/// Structured notification request submitted to [`NotificationCenter`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotificationRequest {
    /// Logical event key used for deduplication and native replacement (`Notification.id`).
    pub event_id: String,
    pub category: NotificationCategory,
    pub title: String,
    pub body: String,
    pub silent: bool,
    pub target: NotificationTarget,
}

impl NotificationRequest {
    pub fn new(
        event_id: impl Into<String>,
        category: NotificationCategory,
        title: impl Into<String>,
        body: impl Into<String>,
        target: NotificationTarget,
    ) -> Self {
        Self {
            event_id: event_id.into(),
            category,
            title: title.into(),
            body: body.into(),
            silent: false,
            target,
        }
    }

    pub fn silent(mut self, silent: bool) -> Self {
        self.silent = silent;
        self
    }
}

/// Outcome of attempting to deliver a notification through [`NotificationCenter`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NotificationDispatch {
    Delivered,
    SuppressedDnd,
    SuppressedDuplicate,
    SuppressedEmpty,
}

#[derive(Debug, Clone)]
struct TrackedNotification {
    sent_at: Instant,
    target: NotificationTarget,
}

/// Cross-platform notification dispatcher with deduplication, quiet/DND guardrails,
/// and click-through target resolution.
#[derive(Debug)]
pub struct NotificationCenter {
    do_not_disturb: bool,
    dedup_window: Duration,
    tracked: HashMap<String, TrackedNotification>,
    delivered_count: u64,
    suppressed_dnd_count: u64,
    suppressed_dup_count: u64,
}

impl Default for NotificationCenter {
    fn default() -> Self {
        Self::new()
    }
}

impl NotificationCenter {
    pub fn new() -> Self {
        Self {
            do_not_disturb: false,
            dedup_window: NOTIFICATION_DEDUP_WINDOW,
            tracked: HashMap::new(),
            delivered_count: 0,
            suppressed_dnd_count: 0,
            suppressed_dup_count: 0,
        }
    }

    pub fn with_dedup_window(mut self, window: Duration) -> Self {
        self.dedup_window = window;
        self
    }

    pub fn set_do_not_disturb(&mut self, dnd: bool) {
        self.do_not_disturb = dnd;
    }

    pub fn is_do_not_disturb(&self) -> bool {
        self.do_not_disturb
    }

    pub fn delivered_count(&self) -> u64 {
        self.delivered_count
    }

    pub fn suppressed_dnd_count(&self) -> u64 {
        self.suppressed_dnd_count
    }

    pub fn suppressed_dup_count(&self) -> u64 {
        self.suppressed_dup_count
    }

    /// Evaluates deduplication and DND policy, records the click-through target,
    /// and dispatches a native NSH notification when running inside a live surface
    /// (skipped during `embedded_capture`).
    pub fn notify_at(
        &mut self,
        request: NotificationRequest,
        now: Instant,
        embedded_capture: bool,
    ) -> NotificationDispatch {
        let id = request.event_id.trim().to_owned();
        let title = request.title.trim().to_owned();
        let body = request.body.trim().to_owned();
        if id.is_empty() || title.is_empty() {
            return NotificationDispatch::SuppressedEmpty;
        }

        if self.do_not_disturb && !request.category.bypasses_quiet_mode() {
            self.suppressed_dnd_count = self.suppressed_dnd_count.saturating_add(1);
            return NotificationDispatch::SuppressedDnd;
        }

        if let Some(prev) = self.tracked.get(&id)
            && now.saturating_duration_since(prev.sent_at) < self.dedup_window
        {
            self.suppressed_dup_count = self.suppressed_dup_count.saturating_add(1);
            return NotificationDispatch::SuppressedDuplicate;
        }

        self.evict_if_full();
        self.tracked.insert(
            id.clone(),
            TrackedNotification {
                sent_at: now,
                target: request.target,
            },
        );
        self.delivered_count = self.delivered_count.saturating_add(1);

        if !embedded_capture && nsh_core::element::try_os().is_some() {
            let native = Notification::new(id, title, body).silent(request.silent);
            std::mem::drop(nsh_core::element::show_notification(native));
        }

        NotificationDispatch::Delivered
    }

    /// Convenience wrapper using `Instant::now()`.
    pub fn notify(
        &mut self,
        request: NotificationRequest,
        embedded_capture: bool,
    ) -> NotificationDispatch {
        self.notify_at(request, Instant::now(), embedded_capture)
    }

    /// Resolves and returns the navigation target for a clicked notification `id`.
    pub fn resolve_click(&self, notification_id: &str) -> Option<NotificationTarget> {
        self.tracked
            .get(notification_id.trim())
            .map(|entry| entry.target.clone())
    }

    /// Dismisses a single notification by id both locally and on the OS.
    pub fn dismiss(&mut self, notification_id: &str, embedded_capture: bool) {
        let trimmed = notification_id.trim();
        self.tracked.remove(trimmed);
        if !embedded_capture && nsh_core::element::try_os().is_some() {
            nsh_core::element::close_notification(trimmed.to_owned());
        }
    }

    /// Clears all tracked targets and dismisses OS notifications.
    pub fn clear_all(&mut self, embedded_capture: bool) {
        self.tracked.clear();
        if !embedded_capture && nsh_core::element::try_os().is_some() {
            nsh_core::element::close_all_notifications();
        }
    }

    fn evict_if_full(&mut self) {
        if self.tracked.len() < MAX_TRACKED_TARGETS {
            return;
        }
        if let Some(oldest_key) = self
            .tracked
            .iter()
            .min_by_key(|(_, entry)| entry.sent_at)
            .map(|(k, _)| k.clone())
        {
            self.tracked.remove(&oldest_key);
        }
    }
}

/// Parses a reverse `host.notification.show` payload emitted by `peer-native`.
pub fn parse_host_notification_payload(payload: &serde_json::Value) -> Option<NotificationRequest> {
    let title = payload.get("title")?.as_str()?.trim();
    if title.is_empty() {
        return None;
    }
    let body = payload
        .get("body")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim();
    let category = payload
        .get("category")
        .or_else(|| payload.get("kind"))
        .and_then(|v| v.as_str())
        .map(NotificationCategory::from_wire)
        .unwrap_or(NotificationCategory::TaskCompleted);
    let workspace_id = payload
        .get("workspaceId")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let group_id = payload
        .get("groupId")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let matter_id = payload
        .get("matterId")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let event_id = payload
        .get("id")
        .or_else(|| payload.get("eventId"))
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| {
            format!(
                "{}:{}:{}",
                category.as_str(),
                workspace_id
                    .as_deref()
                    .or(group_id.as_deref())
                    .or(matter_id.as_deref())
                    .unwrap_or("main"),
                title
            )
        });
    let silent = payload
        .get("silent")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);

    let target = if let Some(gid) = group_id {
        NotificationTarget::Group { group_id: gid }
    } else if let Some(wid) = workspace_id {
        NotificationTarget::Bot {
            workspace_id: wid,
            matter_id,
        }
    } else if let Some(mid) = matter_id {
        NotificationTarget::Matter {
            matter_id: mid,
            workspace_id: None,
        }
    } else if category == NotificationCategory::UpdateReady {
        NotificationTarget::Settings(SettingsSection::Updates)
    } else {
        NotificationTarget::MainWindow
    };

    Some(NotificationRequest::new(event_id, category, title, body, target).silent(silent))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn notification_center_deduplicates_and_respects_dnd_and_routes_clicks() {
        let mut center = NotificationCenter::new().with_dedup_window(Duration::from_secs(20));
        let t0 = Instant::now();

        let req = NotificationRequest::new(
            "needs-you:bot-1:m-1",
            NotificationCategory::NeedsYou,
            "Mina 需要你拍板",
            "请确认是否执行数据库迁移脚本",
            NotificationTarget::Bot {
                workspace_id: "bot-1".to_owned(),
                matter_id: Some("m-1".to_owned()),
            },
        );
        assert_eq!(
            center.notify_at(req.clone(), t0, true),
            NotificationDispatch::Delivered
        );
        assert_eq!(
            center.notify_at(req.clone(), t0 + Duration::from_secs(5), true),
            NotificationDispatch::SuppressedDuplicate
        );
        assert_eq!(
            center.notify_at(req.clone(), t0 + Duration::from_secs(25), true),
            NotificationDispatch::Delivered
        );
        assert_eq!(
            center.resolve_click("needs-you:bot-1:m-1"),
            Some(NotificationTarget::Bot {
                workspace_id: "bot-1".to_owned(),
                matter_id: Some("m-1".to_owned()),
            })
        );

        center.set_do_not_disturb(true);
        assert_eq!(
            center.notify_at(
                NotificationRequest::new(
                    "done:bot-2",
                    NotificationCategory::TaskCompleted,
                    "任务完成",
                    "已完成代码检查",
                    NotificationTarget::MainWindow,
                ),
                t0 + Duration::from_secs(30),
                true,
            ),
            NotificationDispatch::SuppressedDnd
        );
        // Emergency stop bypasses DND.
        assert_eq!(
            center.notify_at(
                NotificationRequest::new(
                    "estop:1",
                    NotificationCategory::EmergencyStop,
                    "已紧急停止",
                    "所有受控操作已暂停",
                    NotificationTarget::MainWindow,
                ),
                t0 + Duration::from_secs(31),
                true,
            ),
            NotificationDispatch::Delivered
        );
    }
}

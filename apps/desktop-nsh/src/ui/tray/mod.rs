//! Cross-platform tilted solid-cat system tray and lazy non-activating
//! `WindowKind::Popup` status popover (ADR 166 §4.1 #3, §5.3).
//!
//! All six status templates share an optical 18 pt box
//! and embedded at compile time so the native binary has zero runtime asset path risk
//! after Wave 7 deletes `apps/desktop/`.

#![forbid(unsafe_code)]

pub mod controller;
pub mod popover;

pub use controller::{
    TRAY_RECENT_EXPANDED_LIMIT, TRAY_RECENT_LIMIT, TRAY_WORKING_FRAME_MS, TrayController,
    TrayIconMode, build_native_tray_menu, resolve_tray_icon_mode, tray_badge_title,
    tray_status_tooltip, truncate_tray_title,
};
pub use popover::{
    TRAY_POPOVER_GAP, TRAY_POPOVER_MAX_HEIGHT, TRAY_POPOVER_MIN_HEIGHT,
    TRAY_POPOVER_UNLOAD_DELAY_MS, TRAY_POPOVER_WIDTH, TrayPopoverLifecycle,
    resolve_tray_popover_bounds, tray_popover_card, tray_popover_window,
};

use crate::rpc::types::BotPresentation;

use crate::{
    rpc::BotListItem,
    state::RuntimeSnapshot,
    ui::cat_avatar::{BotAvatarSpec, CatMood},
};

/// Idle template has a tighter viewport than the shared brand asset.
pub const TRAY_IDLE_SVG: &str = include_str!("../../../assets/tray/statusTemplate.svg");

/// Needs-you solid tilted cat template SVG with top-right alert dot
/// sized for the menu bar.
pub const TRAY_NEEDS_YOU_SVG: &str = include_str!("../../../assets/tray/trayNeedsYouTemplate.svg");

/// Four-frame 450ms working-cat template SVGs with animated four-point star
/// (byte-identical to `apps/desktop/build/trayWorking0..3Template.svg`).
pub const TRAY_WORKING_SVGS: [&str; 4] = [
    include_str!("../../../assets/tray/trayWorking0Template.svg"),
    include_str!("../../../assets/tray/trayWorking1Template.svg"),
    include_str!("../../../assets/tray/trayWorking2Template.svg"),
    include_str!("../../../assets/tray/trayWorking3Template.svg"),
];

/// Single Bot entry projected into the tray popover and native context menu.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrayBotEntry {
    pub workspace_id: String,
    pub name: String,
    pub avatar_spec: BotAvatarSpec,
    pub mood: CatMood,
    pub custom_avatar_data_url: Option<String>,
    pub runtime_kind: String,
    pub runtime_manifest_id: Option<String>,
    pub summary: String,
    pub needs_you_count: u32,
    pub working: bool,
    pub active_matter_id: Option<String>,
}

/// Complete tray status snapshot projected from [`RuntimeSnapshot`].
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct TraySnapshot {
    pub locale: String,
    pub needs_you: Vec<TrayBotEntry>,
    pub working: Vec<TrayBotEntry>,
    pub idle: Vec<TrayBotEntry>,
    pub needs_you_count: usize,
    pub working_count: usize,
    pub automation_active_count: usize,
    pub automation_paused: bool,
    pub updater_status_label: Option<String>,
    pub updater_downloading: bool,
    pub updater_ready: bool,
}

impl TraySnapshot {
    pub fn is_zh(&self) -> bool {
        !self.locale.to_ascii_lowercase().starts_with("en")
    }

    pub fn headline(&self) -> String {
        let zh = self.is_zh();
        match (self.needs_you_count, self.working_count) {
            (n, w) if n > 0 && w > 0 => {
                if zh {
                    format!("{n} 项等你拍板 · {w} 个运行中")
                } else {
                    format!("{n} needs you · {w} running")
                }
            }
            (n, _) if n > 0 => {
                if zh {
                    format!("{n} 项等你拍板")
                } else {
                    format!("{n} needs your attention")
                }
            }
            (_, w) if w > 0 => {
                if zh {
                    format!("{w} 个机器人正在运行")
                } else {
                    format!("{w} bots working")
                }
            }
            _ => {
                if zh {
                    "全部空闲待命".to_owned()
                } else {
                    "All bots idle".to_owned()
                }
            }
        }
    }
}

/// Actions triggered from either the native tray right-click menu or the Frost v2 tray popover.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TrayAction {
    OpenMain,
    OpenBot {
        workspace_id: String,
        matter_id: Option<String>,
    },
    OpenSettings,
    OpenUpdates,
    CheckUpdates,
    OpenUsage,
    OpenAutomations,
    ToggleAutomations(bool),
    NewConversation,
    Dismiss,
    Quit,
}

fn clip_summary(raw: &str, max_chars: usize) -> String {
    let normalized = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    if normalized.is_empty() {
        return String::new();
    }
    let count = normalized.chars().count();
    if count <= max_chars {
        return normalized;
    }
    let mut out: String = normalized
        .chars()
        .take(max_chars.saturating_sub(1).max(1))
        .collect();
    out.push('…');
    out
}

/// Returns whether `bot` is currently actively running (matches `tray-popover-model.mjs`).
pub fn bot_is_working(bot: &BotListItem) -> bool {
    if bot.state.running > 0 {
        return true;
    }
    matches!(
        bot.state.agent_status.as_deref(),
        Some("thinking" | "waiting_provider" | "running")
    )
}

fn build_tray_bot_entry(bot: &BotListItem, snap: &RuntimeSnapshot, working: bool) -> TrayBotEntry {
    const SETTLED: &[&str] = &["completed", "cancelled", "canceled", "failed", "delivered"];
    let live_session = bot
        .active_sessions
        .iter()
        .find(|s| !SETTLED.contains(&s.status.as_str()));
    use crate::ui::{
        i18n::{Locale, UiStrings},
        roster::{bot_preview, strip_preview_markdown},
    };
    let strings = UiStrings::for_locale(Locale::from_code(&snap.locale));
    let summary_source = live_session
        .map(|s| s.title.as_str())
        .filter(|t| !t.trim().is_empty())
        .map(|title| {
            if title.trim() == "Agent unavailable" {
                strings.agent_unavailable.to_owned()
            } else {
                strip_preview_markdown(title)
            }
        })
        .unwrap_or_else(|| bot_preview(bot, strings));
    let (runtime_kind, runtime_manifest_id) = bot.effective_runtime();
    let active_matter_id = snap
        .projections
        .get(&bot.workspace_id)
        .and_then(|proj| proj.items.first().map(|m| m.matter_id.clone()));

    TrayBotEntry {
        workspace_id: bot.workspace_id.clone(),
        name: bot.display_name().to_owned(),
        avatar_spec: bot.avatar_spec(),
        mood: bot.mood(),
        custom_avatar_data_url: snap.custom_avatars.get(&bot.workspace_id).cloned(),
        runtime_kind: runtime_kind.unwrap_or("peer").to_owned(),
        runtime_manifest_id: runtime_manifest_id.map(str::to_owned),
        summary: clip_summary(&summary_source, 72),
        needs_you_count: bot.state.needs_you,
        working,
        active_matter_id,
    }
}

/// Projects live Bot, Automation, and Updater state into a concise [`TraySnapshot`].
pub fn project_tray_snapshot(snap: &RuntimeSnapshot) -> TraySnapshot {
    let mut needs_you = Vec::new();
    let mut working = Vec::new();
    let mut idle = Vec::new();
    let mut needs_you_count = 0usize;

    for bot in &snap.bots {
        if bot.workspace_id.trim().is_empty() {
            continue;
        }
        if bot.profile.status.as_deref() == Some("archived") {
            continue;
        }
        let is_working = bot_is_working(bot);
        let auth_needs_you = snap
            .projections
            .get(&bot.workspace_id)
            .map(|proj| {
                let count = proj
                    .active_items()
                    .iter()
                    .filter(|item| {
                        item.presentation.as_ref().is_some_and(|p| {
                            matches!(
                                p.phase,
                                crate::rpc::MatterPresentationPhase::NeedsUser
                                    | crate::rpc::MatterPresentationPhase::EffectUnknown
                            )
                        })
                    })
                    .count() as u32;
                if proj.attempts.iter().any(|a| {
                    a.state == peer_contract::projection::AttemptState::EffectUnknown
                        && a.superseded_by_attempt_id.is_none()
                }) {
                    count.max(1)
                } else {
                    count
                }
            })
            .unwrap_or(bot.state.needs_you);
        if auth_needs_you > 0 {
            needs_you_count += auth_needs_you as usize;
            let mut entry = build_tray_bot_entry(bot, snap, is_working);
            entry.needs_you_count = auth_needs_you;
            needs_you.push(entry);
        }
        if is_working {
            working.push(build_tray_bot_entry(bot, snap, true));
        } else if auth_needs_you == 0 {
            idle.push(build_tray_bot_entry(bot, snap, false))
        }
    }

    let working_count = working.len();
    let automation_active_count = snap
        .automations
        .routines
        .iter()
        .filter(|r| !r.paused)
        .count();
    let automation_paused = !snap.automations.routines.is_empty() && automation_active_count == 0;
    let zh = !snap.locale.to_ascii_lowercase().starts_with("en");
    let updater_downloading = snap.updater_state.phase.is_downloading();
    let updater_ready =
        crate::updater::restart_supported() && snap.updater_state.phase.is_ready_to_restart();
    let updater_status_label = if updater_downloading {
        Some(format!(
            "{} · {}",
            snap.updater_state.stage_label(zh),
            snap.updater_state.downloaded_mb_label()
        ))
    } else if updater_ready {
        Some(if zh {
            "新版本已就绪 · 点击重启安装".to_owned()
        } else {
            "Update ready · Restart to install".to_owned()
        })
    } else {
        None
    };

    TraySnapshot {
        locale: if snap.locale.is_empty() {
            "zh-CN".to_owned()
        } else {
            snap.locale.clone()
        },
        needs_you,
        working,
        idle,
        needs_you_count,
        working_count,
        automation_active_count,
        automation_paused,
        updater_status_label,
        updater_downloading,
        updater_ready,
    }
}

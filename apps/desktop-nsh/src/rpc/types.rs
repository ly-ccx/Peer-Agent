//! Strongly typed domain request/response structs for the Wave 0–1 NSH RPC facade.
//!
//! Aligned 1:1 with `crates/peer-core-rpc/src/` (`project_bot_read.rs`, `project_bot.rs`,
//! `group_chat.rs`, `vnext_projection.rs`) and `crates/peer-protocol/src/projection.rs`.

#![forbid(unsafe_code)]

use serde::{Deserialize, Serialize};

use crate::ui::{
    cat_avatar::{BotAvatarSpec, CatMood},
    i18n::Locale,
    theme::StatusTone,
};

pub use peer_contract::common::*;
/// Strongly typed subset of `settings.get` needed by startup and theme/locale sync,
/// plus raw snapshot fields for full Settings Center hydration.
#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SettingsSnapshot {
    #[serde(default)]
    pub locale: String,
    #[serde(default)]
    pub local_access_level: Option<String>,
    #[serde(default)]
    pub appearance: SettingsAppearance,
    #[serde(default)]
    pub raw_json: Option<peer_contract::responses::UserSettings>,
}

impl From<peer_contract::responses::UserSettings> for SettingsSnapshot {
    fn from(raw: peer_contract::responses::UserSettings) -> Self {
        use peer_contract::responses::AppearanceSetting;
        let mode = match &raw.appearance {
            Some(AppearanceSetting::Mode(m)) => Some(m.as_str()),
            Some(AppearanceSetting::Options(m)) => match m.get("mode") {
                Some(peer_contract::params::AppearancePreference::Text(m)) => Some(m.as_str()),
                _ => None,
            },
            _ => None,
        };
        let mode = match mode {
            Some("dark") => SettingsAppearanceMode::Dark,
            Some("light") => SettingsAppearanceMode::Light,
            _ => SettingsAppearanceMode::System,
        };
        Self {
            locale: raw.locale.clone().unwrap_or_default(),
            local_access_level: raw.local_access_level.clone(),
            appearance: SettingsAppearance { mode },
            raw_json: Some(raw),
        }
    }
}
impl SettingsSnapshot {
    pub fn effective_locale(&self) -> &str {
        if self.locale.trim().is_empty() {
            "zh-CN"
        } else {
            self.locale.as_str()
        }
    }
}

/// Bilingual localized string emitted by Core (`peer_protocol::projection::LocalizedText`).
#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LocalizedText {
    #[serde(default)]
    pub zh: String,
    #[serde(default)]
    pub en: String,
}

impl LocalizedText {
    pub fn new(zh: impl Into<String>, en: impl Into<String>) -> Self {
        Self {
            zh: zh.into(),
            en: en.into(),
        }
    }

    pub fn pick(&self, locale: Locale) -> &str {
        if locale.is_zh() {
            if !self.zh.trim().is_empty() {
                &self.zh
            } else {
                &self.en
            }
        } else if !self.en.trim().is_empty() {
            &self.en
        } else {
            &self.zh
        }
    }
}

pub use peer_contract::projection::{
    MatterPresentationPhase, MatterPresentationTone, MatterWorkGroup,
};
impl From<MatterPresentationTone> for StatusTone {
    fn from(value: MatterPresentationTone) -> Self {
        match value {
            MatterPresentationTone::Neutral => Self::Idle,
            MatterPresentationTone::Active => Self::Running,
            MatterPresentationTone::Good => Self::Success,
            MatterPresentationTone::Warn => Self::Warning,
            MatterPresentationTone::Danger => Self::Error,
        }
    }
}

/// Authoritative Matter presentation emitted by Core (`MatterPresentationV1`).
/// The shell renders `badge_label` / `detail_line` directly without privately
/// re-translating status enums.
#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MatterPresentationV1 {
    #[serde(default)]
    pub phase: MatterPresentationPhase,
    #[serde(default)]
    pub tone: MatterPresentationTone,
    #[serde(default)]
    pub badge_label: LocalizedText,
    #[serde(default)]
    pub detail_line: Option<LocalizedText>,
    #[serde(default)]
    pub duration_ms: Option<u64>,
}

/// Single Matter item inside `project.bot.readProjectionV1`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MatterProjectionItem {
    #[serde(default)]
    pub action_ids: Vec<String>,
    #[serde(default)]
    pub result_id: Option<String>,
    #[serde(default)]
    pub matter_id: String,
    #[serde(default)]
    pub number: Option<u64>,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub display: Option<LocalizedText>,
    #[serde(default)]
    pub presentation: Option<MatterPresentationV1>,
    #[serde(default)]
    pub updated_at: Option<String>,
    #[serde(default)]
    pub elapsed_label: Option<String>,
    #[serde(default)]
    pub archived: bool,
}

impl MatterProjectionItem {
    pub fn pure_title(&self, locale: Locale) -> String {
        let raw = peer_state_kernel::strip_title_status_suffix(&self.title);
        if !raw.is_empty() {
            return match self.number {
                Some(n) if !raw.starts_with(&format!("#{n} ")) => format!("#{n} {raw}"),
                _ => raw,
            };
        }
        let full = peer_state_kernel::strip_title_status_suffix(self.display_title(locale));
        if let Some((head, _tail)) = full.rsplit_once(" · ")
            && !head.trim().is_empty()
        {
            return peer_state_kernel::strip_title_status_suffix(head);
        }
        full
    }

    pub fn display_title(&self, locale: Locale) -> &str {
        if let Some(ref disp) = self.display {
            let text = disp.pick(locale);
            if !text.trim().is_empty() {
                return text;
            }
        }
        if !self.title.trim().is_empty() {
            return &self.title;
        }
        &self.matter_id
    }

    pub fn authoritative_badge(&self, locale: Locale) -> &str {
        self.presentation
            .as_ref()
            .map(|p| p.badge_label.pick(locale))
            .unwrap_or("")
    }

    pub fn detail_line(&self, locale: Locale) -> Option<&str> {
        self.presentation
            .as_ref()
            .and_then(|p| p.detail_line.as_ref())
            .map(|d| d.pick(locale).trim())
            .filter(|s| !s.is_empty())
    }

    pub fn tone(&self) -> StatusTone {
        self.presentation
            .as_ref()
            .map(|p| match p.phase {
                MatterPresentationPhase::Running | MatterPresentationPhase::Settling => {
                    StatusTone::Running
                }
                MatterPresentationPhase::NeedsUser | MatterPresentationPhase::EffectUnknown => {
                    StatusTone::Warning
                }
                MatterPresentationPhase::Failed => {
                    if p.tone == MatterPresentationTone::Warn
                        || (p.tone == MatterPresentationTone::Neutral
                            && p.badge_label.zh == "执行中断")
                    {
                        StatusTone::Warning
                    } else {
                        StatusTone::Error
                    }
                }
                MatterPresentationPhase::Queued | MatterPresentationPhase::Cancelled => {
                    StatusTone::Idle
                }
                MatterPresentationPhase::Done => StatusTone::Success,
            })
            .unwrap_or(StatusTone::Idle)
    }

    pub fn formatted_duration(&self) -> String {
        if let Some(ref label) = self.elapsed_label
            && !label.trim().is_empty()
        {
            return label.clone();
        }
        let Some(ms) = self.presentation.as_ref().and_then(|p| p.duration_ms) else {
            return String::new();
        };
        let secs = ms / 1000;
        if secs < 60 {
            format!("{secs}s")
        } else if secs < 3600 {
            format!("{}m", secs / 60)
        } else {
            format!("{}h", secs / 3600)
        }
    }

    /// A legacy archive hint cannot override a current unresolved presentation.
    /// This grouping grants no actions, including for rows without a presentation.
    pub fn work_group(&self) -> MatterWorkGroup {
        self.presentation
            .as_ref()
            .map_or(MatterWorkGroup::Closed, |p| p.phase.work_group())
    }
}

pub use peer_contract::projection::ReadProjectionV1Request as ReadProjectionRequest;

/// Display rows are derived from the complete authoritative wire snapshot.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ProjectionSnapshot {
    pub wire: peer_contract::projection::ReadProjectionV1Response,
    pub items: Vec<MatterProjectionItem>,
}
impl std::ops::Deref for ProjectionSnapshot {
    type Target = peer_contract::projection::ReadProjectionV1Response;
    fn deref(&self) -> &Self::Target {
        &self.wire
    }
}
impl From<peer_contract::projection::ReadProjectionV1Response> for ProjectionSnapshot {
    fn from(wire: peer_contract::projection::ReadProjectionV1Response) -> Self {
        let items = wire.items.iter().map(MatterProjectionItem::from).collect();
        Self { wire, items }
    }
}
impl<'de> Deserialize<'de> for ProjectionSnapshot {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        peer_contract::projection::ReadProjectionV1Response::deserialize(deserializer)
            .map(Self::from)
    }
}
impl From<&peer_contract::projection::MatterPresentationV1> for MatterPresentationV1 {
    fn from(p: &peer_contract::projection::MatterPresentationV1) -> Self {
        let text = |t: &peer_contract::projection::LocalizedText| LocalizedText::new(&t.zh, &t.en);
        Self {
            phase: p.phase,
            tone: p.tone,
            badge_label: text(&p.badge_label),
            detail_line: p.detail_line.as_ref().map(text),
            duration_ms: p.duration_ms,
        }
    }
}
impl From<&peer_contract::projection::MatterProjectionV2> for MatterProjectionItem {
    fn from(item: &peer_contract::projection::MatterProjectionV2) -> Self {
        let p = &item.presentation;
        let text = |t: &peer_contract::projection::LocalizedText| LocalizedText::new(&t.zh, &t.en);
        Self {
            action_ids: item.action_ids.clone(),
            result_id: item.result_id.clone(),
            matter_id: item.matter_id.clone(),
            number: Some(item.number),
            display: Some(text(&item.display)),
            presentation: Some(p.into()),
            ..Default::default()
        }
    }
}
impl ProjectionSnapshot {
    pub fn active_items(&self) -> Vec<&MatterProjectionItem> {
        let mut rows: Vec<_> = self
            .items
            .iter()
            .filter(|m| m.work_group() != MatterWorkGroup::Closed)
            .collect();
        rows.sort_by_key(|m| (m.work_group(), std::cmp::Reverse(m.number)));
        rows
    }

    pub fn archived_items(&self) -> Vec<&MatterProjectionItem> {
        let mut rows: Vec<&MatterProjectionItem> = self
            .items
            .iter()
            .filter(|m| m.work_group() == MatterWorkGroup::Closed)
            .collect();
        // Always sort archived/history Matters strictly newest-ended / newest-number
        // first (`updated_at DESC, number DESC, matter_id DESC`) so settled Matters
        // from either projection partition appear newest-first (#88 top, #60 bottom)
        // (r45f Fix 11).
        rows.sort_by(|a, b| {
            let ts = |item: &MatterProjectionItem| -> i64 {
                item.updated_at
                    .as_deref()
                    .and_then(|raw| {
                        raw.trim().parse::<i64>().ok().or_else(|| {
                            chrono::DateTime::parse_from_rfc3339(raw.trim())
                                .ok()
                                .map(|dt| dt.timestamp_millis())
                        })
                    })
                    .unwrap_or(0)
            };
            ts(b)
                .cmp(&ts(a))
                .then_with(|| b.number.unwrap_or(0).cmp(&a.number.unwrap_or(0)))
                .then_with(|| b.matter_id.cmp(&a.matter_id))
        });
        rows
    }

    pub fn archived_count(&self) -> usize {
        let local_archived = self
            .items
            .iter()
            .filter(|m| m.work_group() == MatterWorkGroup::Closed)
            .count();
        local_archived
            .max(usize::try_from(self.archived_total.unwrap_or_default()).unwrap_or(usize::MAX))
    }
}

/// Typed summary of a workspace returned by `workspace.list`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceSummary {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub path: String,
    #[serde(default)]
    pub name: Option<String>,
}

/// Typed bootstrap snapshot hydrated on connect or after `ResyncRequired`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct BootstrapSnapshot {
    pub server_version: String,
    pub daemon_pid: u32,
    pub connection_generation: u64,
    pub settings: SettingsSnapshot,
    pub bots: Vec<BotListItem>,
    pub groups: Vec<GroupChatView>,
    pub global_preferences: GlobalBotPreferences,
    pub workspaces: Vec<WorkspaceSummary>,
}

pub trait BotPresentation {
    fn avatar_spec(&self) -> BotAvatarSpec;
    fn status_tone(&self) -> StatusTone;
    fn mood(&self) -> CatMood;
}
impl BotPresentation for BotListItem {
    /// Resolves the deterministic original cat avatar specification.
    fn avatar_spec(&self) -> BotAvatarSpec {
        match &self.profile.avatar {
            Some(BotAvatarModel::Generated {
                shape,
                color,
                variant,
                head,
                neck,
                ..
            }) => BotAvatarSpec::from_generated_fields(
                shape,
                color,
                *variant,
                head.as_deref(),
                neck.as_deref(),
                &self.workspace_id,
            ),
            _ if self.is_global() => BotAvatarSpec::global_peer(),
            _ => BotAvatarSpec::generated_for_key(&self.workspace_id),
        }
    }

    fn mood(&self) -> CatMood {
        let status = self
            .state
            .agent_status
            .as_deref()
            .or(self.state.phase.as_deref());
        CatMood::from_bot_state(self.state.needs_you, status, false)
    }

    fn status_tone(&self) -> StatusTone {
        if self.state.running > 0
            || self
                .active_sessions
                .iter()
                .any(|s| s.status_tone() == StatusTone::Running)
        {
            return StatusTone::Running;
        }
        if self.state.needs_you > 0
            || self
                .active_sessions
                .iter()
                .any(|s| s.status_tone() == StatusTone::Warning)
        {
            return StatusTone::Warning;
        }
        match self
            .state
            .agent_status
            .as_deref()
            .or(self.state.phase.as_deref())
            .unwrap_or("idle")
            .to_ascii_lowercase()
            .as_str()
        {
            "blocked" | "error" | "failed" | "unavailable" | BotListItem::HISTORY_UNAVAILABLE => {
                StatusTone::Error
            }
            "effect_unknown" | "waiting_provider" | "needs_you" | "waiting_user"
            | "waiting_input" | "needs_user" => StatusTone::Warning,
            "thinking" | "working" | "running" | "responding" | "streaming" | "in_progress" => {
                StatusTone::Running
            }
            _ if self
                .active_sessions
                .iter()
                .any(|s| s.status_tone() == StatusTone::Error) =>
            {
                StatusTone::Error
            }
            "done_recent" | "done" => StatusTone::Success,
            _ => StatusTone::Idle,
        }
    }
}
pub trait SessionPresentation {
    fn status_tone(&self) -> StatusTone;
}
impl SessionPresentation for BotListSession {
    fn status_tone(&self) -> StatusTone {
        if self.needs_you > 0 {
            return StatusTone::Warning;
        }
        StatusTone::from_status(&self.status)
    }
}

#[cfg(test)]
mod tone_tests {
    use super::*;

    #[test]
    fn interrupted_uses_warning_dot_while_failed_stays_error() {
        let interrupted = MatterProjectionItem {
            presentation: Some(MatterPresentationV1 {
                phase: MatterPresentationPhase::Failed,
                tone: MatterPresentationTone::Warn,
                badge_label: LocalizedText {
                    zh: "执行中断".into(),
                    en: "Interrupted".into(),
                },
                ..Default::default()
            }),
            ..Default::default()
        };
        assert_eq!(interrupted.tone(), StatusTone::Warning);

        let legacy_interrupted = MatterProjectionItem {
            presentation: Some(MatterPresentationV1 {
                phase: MatterPresentationPhase::Failed,
                tone: MatterPresentationTone::Neutral,
                badge_label: LocalizedText {
                    zh: "执行中断".into(),
                    en: "Interrupted".into(),
                },
                ..Default::default()
            }),
            ..Default::default()
        };
        assert_eq!(legacy_interrupted.tone(), StatusTone::Warning);

        let failed = MatterProjectionItem {
            presentation: Some(MatterPresentationV1 {
                phase: MatterPresentationPhase::Failed,
                tone: MatterPresentationTone::Danger,
                badge_label: LocalizedText {
                    zh: "执行失败".into(),
                    en: "Failed".into(),
                },
                ..Default::default()
            }),
            ..Default::default()
        };
        assert_eq!(failed.tone(), StatusTone::Error);
    }

    #[test]
    fn r45f_active_items_pins_needs_user_then_running_then_queued_newest_first() {
        let mk = |id: &str, num: u64, phase: MatterPresentationPhase| MatterProjectionItem {
            matter_id: id.into(),
            number: Some(num),
            presentation: Some(MatterPresentationV1 {
                phase,
                ..Default::default()
            }),
            ..Default::default()
        };
        let snap = ProjectionSnapshot {
            items: vec![
                mk("m86", 86, MatterPresentationPhase::Queued),
                mk("m87", 87, MatterPresentationPhase::Queued),
                mk("m88", 88, MatterPresentationPhase::Running),
                mk("m80", 80, MatterPresentationPhase::NeedsUser),
                mk("m89", 89, MatterPresentationPhase::Done),
                MatterProjectionItem {
                    archived: true,
                    ..mk("m95", 95, MatterPresentationPhase::Failed)
                },
                mk("m90", 90, MatterPresentationPhase::EffectUnknown),
                mk("m93", 93, MatterPresentationPhase::Settling),
                mk("m91", 91, MatterPresentationPhase::Cancelled),
            ],
            ..Default::default()
        };
        let ordered: Vec<&str> = snap
            .active_items()
            .into_iter()
            .map(|m| m.matter_id.as_str())
            .collect();
        assert_eq!(ordered, ["m95", "m90", "m80", "m93", "m88", "m87", "m86"]);
        assert_eq!(snap.archived_count(), 2);
        assert_eq!(
            snap.archived_items()
                .iter()
                .map(|r| r.matter_id.as_str())
                .collect::<Vec<_>>(),
            ["m91", "m89"]
        );
    }
}

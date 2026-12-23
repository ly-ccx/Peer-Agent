//! Strongly typed domain request/response structs for the Wave 0–1 NSH RPC facade.
//!
//! Aligned 1:1 with `crates/peer-core-rpc/src/` (`project_bot_read.rs`, `project_bot.rs`,
//! `group_chat.rs`, `vnext_projection.rs`) and `crates/peer-protocol/src/projection.rs`.

#![forbid(unsafe_code)]

use serde::{Deserialize, Deserializer, Serialize};

use crate::ui::{
    cat_avatar::{BotAvatarSpec, CatMood},
    i18n::Locale,
    theme::StatusTone,
};

fn deserialize_u32_or_bool<'de, D>(deserializer: D) -> Result<u32, D::Error>
where
    D: Deserializer<'de>,
{
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum U32OrBool {
        Num(u32),
        Bool(bool),
    }
    match Option::<U32OrBool>::deserialize(deserializer)? {
        Some(U32OrBool::Num(n)) => Ok(n),
        Some(U32OrBool::Bool(true)) => Ok(1),
        Some(U32OrBool::Bool(false)) | None => Ok(0),
    }
}

/// Response from `core.ping`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CorePingResult {
    #[serde(default)]
    pub ok: bool,
    #[serde(default)]
    pub host_probe: Option<HostProbeResult>,
}

/// Nested reverse `host.ping` verification payload returned by `core.ping({ probeHost: true })`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HostProbeResult {
    #[serde(default)]
    pub ok: bool,
    #[serde(default)]
    pub surface: Option<String>,
}

/// Persisted appearance mode inside `settings.get`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum SettingsAppearanceMode {
    Light,
    Dark,
    #[default]
    System,
}

/// Appearance sub-object in `settings.get`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SettingsAppearance {
    #[serde(default)]
    pub mode: SettingsAppearanceMode,
}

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
    pub raw_json: Option<serde_json::Value>,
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

/// Bot scope kind matching `peer_project_agent::profile::BotKind`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum BotKind {
    #[default]
    Project,
    Global,
}

/// Persisted Bot avatar model (`crates/peer-project-agent/src/profile.rs#BotAvatar`).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum BotAvatarModel {
    Generated {
        #[serde(default)]
        shape: String,
        #[serde(default)]
        color: String,
        #[serde(default)]
        variant: Option<u32>,
        #[serde(default)]
        head: Option<String>,
        #[serde(default)]
        neck: Option<String>,
        #[serde(default)]
        backdrop: Option<bool>,
    },
    Image {
        #[serde(rename = "ref", default)]
        image_ref: String,
    },
}

/// Execution runtime binding attached to a Bot profile or active direct thread.
#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RuntimeBinding {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fast_mode: Option<bool>,
    #[serde(default)]
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instance_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub acp_product_id: Option<String>,
}

impl RuntimeBinding {
    /// Produces a protocol-valid [`RuntimeBinding`] accepted by `peer_protocol::RuntimeBinding::validate`:
    /// strips synthetic `"local:*"` / invalid `instanceId` tokens (which contain `:`) and clears
    /// `acpProductId` whenever `kind != "acp"`.
    pub fn sanitized_for_rpc(&self) -> Self {
        let kind = if self.kind.trim().is_empty() {
            "peer".to_owned()
        } else {
            self.kind.trim().to_owned()
        };
        let valid_instance_id = |id: &str| {
            !id.is_empty()
                && id.len() <= 128
                && id
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
        };
        let instance_id = self
            .instance_id
            .as_deref()
            .map(str::trim)
            .filter(|id| valid_instance_id(id))
            .map(str::to_owned);
        let acp_product_id = if kind.eq_ignore_ascii_case("acp") {
            self.acp_product_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
        } else {
            None
        };
        let model = self
            .model
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let effort = self
            .effort
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        Self {
            kind,
            instance_id,
            model,
            effort,
            fast_mode: self.fast_mode,
            acp_product_id,
        }
    }
}

fn deserialize_null_default<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    T: Default + Deserialize<'de>,
    D: Deserializer<'de>,
{
    let opt = Option::<T>::deserialize(deserializer)?;
    Ok(opt.unwrap_or_default())
}

/// Bot profile fields returned inside `project.bot.list`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BotProfileSummary {
    #[serde(default, alias = "name", deserialize_with = "deserialize_null_default")]
    pub display_name: String,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub kind: BotKind,
    #[serde(default)]
    pub avatar: Option<BotAvatarModel>,
    #[serde(default)]
    pub runtime_binding: Option<RuntimeBinding>,
    /// Legacy/sparse engine hint preserved for compatibility with thin test fixtures.
    #[serde(default)]
    pub engine: Option<String>,
    #[serde(default)]
    pub role_summary: Option<String>,
    #[serde(default)]
    pub status: Option<String>,
}

/// Active delegated child work session displayed beneath a Bot in `WorkspaceRoster`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BotListSession {
    #[serde(default, alias = "id")]
    pub session_id: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub updated_at: Option<String>,
    #[serde(default)]
    pub elapsed_label: Option<String>,
    #[serde(default, deserialize_with = "deserialize_u32_or_bool")]
    pub needs_you: u32,
    #[serde(default)]
    pub matter_id: Option<String>,
}

impl BotListSession {
    pub fn status_tone(&self) -> StatusTone {
        if self.needs_you > 0 {
            return StatusTone::Warning;
        }
        StatusTone::from_status(&self.status)
    }
}

/// Bot runtime state returned inside `project.bot.list`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BotStateSummary {
    #[serde(default)]
    pub phase: Option<String>,
    #[serde(default)]
    pub agent_status: Option<String>,
    #[serde(default, deserialize_with = "deserialize_u32_or_bool")]
    pub needs_you: u32,
    #[serde(default, deserialize_with = "deserialize_u32_or_bool")]
    pub unread: u32,
    #[serde(default, deserialize_with = "deserialize_u32_or_bool")]
    pub running: u32,
    #[serde(default)]
    pub attention_expires_at: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct PreviewCard {
    pub kind: String,
}

/// Single Bot row returned by `project.bot.list`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BotListItem {
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub workspace_id: String,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub bot_id: String,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub logical_conversation_id: String,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub path: String,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub profile: BotProfileSummary,
    #[serde(default)]
    pub active_runtime_binding: Option<RuntimeBinding>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub state: BotStateSummary,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub preview: String,
    #[serde(default)]
    pub last_preview_card: Option<PreviewCard>,
    #[serde(default)]
    pub last_active_at: Option<String>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub active_sessions: Vec<BotListSession>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub active_session_total: u32,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub history_session_total: u32,
}

impl BotListItem {
    pub fn display_name(&self) -> &str {
        if let Some(name) = self.name.as_deref().filter(|s| !s.trim().is_empty()) {
            return name;
        }
        if !self.profile.display_name.trim().is_empty() {
            return self.profile.display_name.as_str();
        }
        if !self.workspace_id.trim().is_empty() {
            return self.workspace_id.as_str();
        }
        "Peer Bot"
    }

    pub fn is_global(&self) -> bool {
        self.profile.kind == BotKind::Global
            || self.workspace_id == "__global__"
            || self.workspace_id == "global"
    }

    pub fn roster_key(&self) -> String {
        format!("bot:{}", self.workspace_id)
    }

    pub fn effective_bot_id(&self) -> &str {
        if !self.bot_id.trim().is_empty() {
            &self.bot_id
        } else {
            &self.workspace_id
        }
    }

    pub fn effective_conversation_id(&self) -> String {
        if !self.logical_conversation_id.trim().is_empty() {
            self.logical_conversation_id.clone()
        } else {
            format!("bot:{}", self.workspace_id)
        }
    }

    /// Resolves `(executor_kind, runtime_manifest_id)` with exact `botChannelBadge.ts` priority:
    /// active thread binding -> profile default binding -> legacy `engine` field -> `Peer Core`.
    pub fn effective_runtime(&self) -> (Option<&str>, Option<&str>) {
        if let Some(binding) = self
            .active_runtime_binding
            .as_ref()
            .or(self.profile.runtime_binding.as_ref())
            .filter(|b| !b.kind.trim().is_empty())
        {
            let kind = binding.kind.as_str();
            let manifest = if kind.eq_ignore_ascii_case("acp") {
                binding.acp_product_id.as_deref().or(Some("custom_acp"))
            } else if kind.eq_ignore_ascii_case("peer") {
                None
            } else {
                Some(kind)
            };
            return (Some(kind), manifest);
        }
        if let Some(engine) = self
            .profile
            .engine
            .as_deref()
            .filter(|s| !s.trim().is_empty())
        {
            return (Some(engine), None);
        }
        (Some("peer"), None)
    }

    /// Resolves the deterministic original cat avatar specification.
    pub fn avatar_spec(&self) -> BotAvatarSpec {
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

    pub fn has_custom_image_avatar(&self) -> bool {
        matches!(self.profile.avatar, Some(BotAvatarModel::Image { .. }))
    }

    pub fn mood(&self) -> CatMood {
        let status = self
            .state
            .agent_status
            .as_deref()
            .or(self.state.phase.as_deref());
        CatMood::from_bot_state(self.state.needs_you, status, false)
    }

    pub fn status_tone(&self) -> StatusTone {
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
            "blocked" | "error" | "failed" | "unavailable" => StatusTone::Error,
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

    pub fn active_subtask_count(&self) -> usize {
        (self.active_session_total as usize).max(self.active_sessions.len())
    }
}

/// Response from `project.bot.list`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BotListResponse {
    #[serde(default)]
    pub ok: bool,
    #[serde(default)]
    pub items: Vec<BotListItem>,
}

/// Response from `project.bot.globalPreferences.get` / `update`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GlobalBotPreferences {
    #[serde(default)]
    pub ok: bool,
    #[serde(default = "default_true")]
    pub visible: bool,
    #[serde(default = "default_true")]
    pub pinned: bool,
    #[serde(default)]
    pub revision: u64,
}

impl Default for GlobalBotPreferences {
    fn default() -> Self {
        Self {
            ok: true,
            visible: true,
            pinned: true,
            revision: 0,
        }
    }
}

fn default_true() -> bool {
    true
}

/// Response from `project.profile.readAvatar`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReadAvatarResponse {
    #[serde(default)]
    pub ok: bool,
    #[serde(default)]
    pub data_url: Option<String>,
}

/// Response from `project.bot.ensureGlobal` / `project.bot.create`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BotMutationResponse {
    #[serde(default)]
    pub ok: bool,
    #[serde(default)]
    pub workspace_id: String,
    #[serde(default)]
    pub created: bool,
}

/// Group chat metadata (`crates/peer-protocol/src/group_chat.rs`).
#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GroupChatMeta {
    #[serde(default)]
    pub created_by_bot_id: Option<String>,
    #[serde(default)]
    pub created_by_name: Option<String>,
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub member_bot_ids: Vec<String>,
    #[serde(default)]
    pub coordinator_bot_id: Option<String>,
    #[serde(default)]
    pub updated_at: Option<String>,
    #[serde(default)]
    pub archived: bool,
    #[serde(default)]
    pub revision: u64,
}

/// Single Group Chat view returned by `group.chat.list`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GroupChatView {
    #[serde(default)]
    pub bot_receipt: Option<serde_json::Value>,
    #[serde(default)]
    pub meta: GroupChatMeta,
    #[serde(default)]
    pub latest_seq: u64,
    #[serde(default)]
    pub preview: String,
    #[serde(default)]
    pub unread: u32,
}

impl GroupChatView {
    pub fn receipt_for(&self, ws: &str) -> bool {
        self.bot_receipt.as_ref().is_some_and(|r| {
            !self.meta.archived
                && !self.meta.id.is_empty()
                && self.meta.member_bot_ids.iter().any(|id| id == ws)
                && r["actorBotId"] == ws
                && r["groupChatId"] == self.meta.id
                && r["seq"]
                    .as_u64()
                    .is_some_and(|n| n > 0 && n <= self.latest_seq)
                && match r["status"].as_str() {
                    Some("created") => {
                        self.meta.created_by_bot_id.as_deref() == Some(ws) && r["seq"] == 1
                    }
                    Some("posted" | "accepted") => {
                        r["messageId"].as_str().is_some_and(|s| !s.is_empty())
                    }
                    _ => false,
                }
        })
    }
    pub fn roster_key(&self) -> String {
        format!("group:{}", self.meta.id)
    }

    pub fn display_title(&self) -> &str {
        if !self.meta.title.trim().is_empty() {
            &self.meta.title
        } else {
            &self.meta.id
        }
    }
}

/// Response from `group.chat.list`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GroupChatListResponse {
    #[serde(default)]
    pub next_cursor: Option<String>,
    #[serde(default)]
    pub code: Option<String>,
    #[serde(default)]
    pub ok: bool,
    #[serde(default)]
    pub items: Vec<GroupChatView>,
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

/// Authoritative Core Matter presentation phase (`peer_protocol::projection::MatterPresentationPhase`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum MatterPresentationPhase {
    #[default]
    Queued,
    Running,
    NeedsUser,
    Settling,
    Done,
    Failed,
    Cancelled,
    EffectUnknown,
}

/// Authoritative Core Matter presentation tone (`peer_protocol::projection::MatterPresentationTone`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum MatterPresentationTone {
    #[default]
    Neutral,
    Active,
    Good,
    Warn,
    Danger,
}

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
    pub number: Option<u32>,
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

    pub fn is_active(&self) -> bool {
        if self.archived {
            return false;
        }
        !matches!(
            self.presentation.as_ref().map(|p| p.phase),
            Some(
                MatterPresentationPhase::Done
                    | MatterPresentationPhase::Failed
                    | MatterPresentationPhase::Cancelled
            )
        )
    }
}

/// Request payload for `project.bot.readProjectionV1`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReadProjectionRequest {
    pub workspace_id: String,
    pub bot_id: String,
    pub logical_conversation_id: String,
    pub locale: String,
    pub limit: u32,
}

/// Typed envelope returned by `project.bot.readProjectionV1`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectionSnapshot {
    #[serde(default)]
    pub attempts: Vec<serde_json::Value>,
    #[serde(default)]
    pub actions: Vec<serde_json::Value>,
    #[serde(default)]
    pub schema_version: u32,
    #[serde(default)]
    pub generation: u64,
    #[serde(default)]
    pub snapshot_seq: u64,
    #[serde(default)]
    pub logical_conversation_id: String,
    #[serde(default)]
    pub items: Vec<MatterProjectionItem>,
    #[serde(default)]
    pub archived_total: u32,
    #[serde(default)]
    pub has_more_archived: bool,
}

impl ProjectionSnapshot {
    pub fn active_items(&self) -> Vec<&MatterProjectionItem> {
        self.items.iter().filter(|m| m.is_active()).collect()
    }

    pub fn archived_count(&self) -> usize {
        let local_archived = self.items.iter().filter(|m| !m.is_active()).count();
        local_archived.max(self.archived_total as usize)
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
}

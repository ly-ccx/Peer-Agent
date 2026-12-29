use serde::{Deserialize, Serialize};
/// Response from `core.ping`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CorePingResult {
    #[serde(default, deserialize_with = "crate::lenient::lenient_bool")]
    pub ok: bool,
    #[serde(default)]
    pub host_probe: Option<HostProbeResult>,
}

/// Nested reverse `host.ping` verification payload returned by `core.ping({ probeHost: true })`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HostProbeResult {
    #[serde(default, deserialize_with = "crate::lenient::lenient_bool")]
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
    pub profile: Option<BotProfileSummary>,
    pub code: Option<String>,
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
    #[serde(default, deserialize_with = "crate::lenient::null_string")]
    pub id: String,
    #[serde(default, deserialize_with = "crate::lenient::null_string")]
    pub title: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default, deserialize_with = "crate::lenient::null_vec_string")]
    pub member_bot_ids: Vec<String>,
    #[serde(default)]
    pub coordinator_bot_id: Option<String>,
    #[serde(default)]
    pub updated_at: Option<String>,
    #[serde(default, deserialize_with = "crate::lenient::lenient_bool")]
    pub archived: bool,
    #[serde(default, deserialize_with = "crate::lenient::lenient_u64")]
    pub revision: u64,
}

/// Structured `@mention` span inside a group chat message (`GroupMention` 1:1).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GroupMentionSpan {
    pub bot_id: String,
    pub start: usize,
    pub end: usize,
}

/// Request payload for `group.chat.create`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateGroupChatRequest {
    pub operation_id: String,
    pub title: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub member_bot_ids: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub coordinator_bot_id: Option<String>,
}

/// Patch object inside `group.chat.update`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GroupChatPatch {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub member_bot_ids: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub coordinator_bot_id: Option<String>,
}

/// Request payload for `group.chat.update`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateGroupChatRequest {
    pub group_chat_id: String,
    pub operation_id: String,
    pub expected_revision: u64,
    pub patch: GroupChatPatch,
}

/// Request payload for `group.chat.archive`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ArchiveGroupChatRequest {
    pub group_chat_id: String,
    pub operation_id: String,
    pub expected_revision: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GroupImage {
    pub workspace_id: String,
    pub message_id: String,
    pub attachment_id: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GroupAnswer {
    pub turn_id: String,
    pub question_id: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GroupBotReceipt {
    #[serde(default, deserialize_with = "crate::lenient::null_string")]
    pub actor_bot_id: String,
    #[serde(default, deserialize_with = "crate::lenient::null_string")]
    pub group_chat_id: String,
    #[serde(default, deserialize_with = "crate::lenient::lenient_u64")]
    pub seq: u64,
    #[serde(default, deserialize_with = "crate::lenient::null_string")]
    pub status: String,
    #[serde(default)]
    pub message_id: Option<String>,
}

/// Request payload for `group.chat.send`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SendGroupChatRequest {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<GroupImage>,
    pub group_chat_id: String,
    pub operation_id: String,
    pub input_id: String,
    pub text: String,
    #[serde(default)]
    pub mentions: Vec<GroupMentionSpan>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub answer_to: Option<GroupAnswer>,
    pub on_busy: String,
}

/// Request payload for `group.chat.cancel` (high-priority stop).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CancelGroupTurnRequest {
    pub group_chat_id: String,
    pub turn_id: String,
    pub scope: String,
}

/// Response from `group.chat.create` / `update` / `archive`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GroupMutationResponse {
    #[serde(default)]
    pub ok: bool,
    #[serde(default)]
    pub meta: Option<GroupChatMeta>,
    #[serde(default)]
    pub code: Option<String>,
    #[serde(default)]
    pub message: Option<String>,
}

use serde::Deserializer;
fn deserialize_u32_or_bool<'de, D>(deserializer: D) -> Result<u32, D::Error>
where
    D: Deserializer<'de>,
{
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum U32OrBool {
        Num(u32),
        Bool(bool),
        Other(serde::de::IgnoredAny),
    }
    match Option::<U32OrBool>::deserialize(deserializer)? {
        Some(U32OrBool::Num(n)) => Ok(n),
        Some(U32OrBool::Bool(true)) => Ok(1),
        Some(U32OrBool::Other(_)) | Some(U32OrBool::Bool(false)) | None => Ok(0),
    }
}

/// Request payload for `project.conversation.setRuntime`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SetConversationRuntimeRequest {
    /// Frozen at picker open, mandatory for an explicit Peer model.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub selection: Option<crate::params::ProviderSelection>,
    pub workspace_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub conversation_id: Option<String>,
    pub runtime_binding: RuntimeBinding,
}

/// Request payload for `input_prediction.request` (ADR 115).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InputPredictionRequest {
    pub request_id: String,
    pub workspace_id: String,
    pub conversation_id: String,
    pub composer_instance_id: String,
    pub surface: String,
    pub mode: String,
    pub draft_version: i64,
    pub draft_text: String,
    pub selection_start: usize,
    pub selection_end: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub quote_message_id: Option<String>,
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

fn deserialize_null_default<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    T: Default + Deserialize<'de>,
    D: Deserializer<'de>,
{
    let opt = Option::<T>::deserialize(deserializer)?;
    Ok(opt.unwrap_or_default())
}

records! {
    #[derive(PartialEq,Eq)] Familiarization {kind:String} [session_id:String,started_at:String,finished_at:String,summary:String,reason:String]
}
/// Bot profile fields returned inside `project.bot.list`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BotProfileSummary {
    pub schema_version: Option<u64>,
    pub registration_id: Option<String>,
    pub workspace_id: Option<String>,
    pub proactivity: Option<String>,
    pub managed: Option<bool>,
    pub active_conversation_id: Option<String>,
    pub agent_conversation_id: Option<String>,
    pub auto_handoff_on_policy_accept: Option<bool>,
    pub familiarize: Option<Familiarization>,
    pub created_at: Option<String>,
    pub updated_at: Option<String>,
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

/// Live sub-worker row rendered beneath a Bot avatar in the left sidebar roster (Item #735).
/// Strictly excludes resting, completed, failed, cancelled, or owner-decision-waiting Matters.
#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ActiveWorkerRow {
    #[serde(default, deserialize_with = "crate::lenient::null_string")]
    pub run_id: String,
    #[serde(default, deserialize_with = "crate::lenient::null_string")]
    pub session_id: String,
    #[serde(default, deserialize_with = "crate::lenient::lenient_u64")]
    pub follow_up_epoch: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub worker_conversation_id: Option<String>,
    /// `None` for standalone direct workers spawned without a Matter.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub matter_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub matter_seq: Option<u32>,
    /// Cleaned, 10–28 display-width human-readable action title.
    #[serde(default, deserialize_with = "crate::lenient::null_string")]
    pub title: String,
    /// Only live statuses: queued | running | verifying | stopping | awaiting_approval | waiting_agent.
    #[serde(default, deserialize_with = "crate::lenient::null_string")]
    pub status: String,
    #[serde(default, deserialize_with = "crate::lenient::null_string")]
    pub runtime_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub started_at: Option<String>,
    /// Snapshot elapsed seconds at projection time (UI ticks locally on a leaf clock signal).
    #[serde(default, deserialize_with = "crate::lenient::lenient_u64")]
    pub elapsed_sec: u64,
    #[serde(default, deserialize_with = "crate::lenient::lenient_bool")]
    pub is_standalone: bool,
}

/// Active delegated child work session displayed beneath a Bot in `WorkspaceRoster`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BotListSession {
    #[serde(
        default,
        alias = "id",
        deserialize_with = "crate::lenient::null_string"
    )]
    pub session_id: String,
    #[serde(default, deserialize_with = "crate::lenient::null_string")]
    pub title: String,
    #[serde(default, deserialize_with = "crate::lenient::null_string")]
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
    pub fn lifecycle(&self) -> crate::EntityLifecycle {
        crate::EntityLifecycle::from(self.status.as_str())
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
    pub active_workers: Vec<ActiveWorkerRow>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub active_session_total: u32,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub history_session_total: u32,
}

impl BotListItem {
    /// Existing agentStatus channel. This marks a failed history check, never
    /// a deletion, a successful empty conversation or authority to dispatch.
    pub const HISTORY_UNAVAILABLE: &'static str = "historical_source_unavailable";

    pub fn history_unavailable(&self) -> bool {
        self.state.agent_status.as_deref() == Some(Self::HISTORY_UNAVAILABLE)
    }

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

    pub fn has_custom_image_avatar(&self) -> bool {
        matches!(self.profile.avatar, Some(BotAvatarModel::Image { .. }))
    }

    pub fn active_subtask_count(&self) -> usize {
        (self.active_session_total as usize).max(self.active_sessions.len())
    }
}

/// Response from `project.bot.list`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BotListResponse {
    #[serde(default, deserialize_with = "crate::lenient::lenient_bool")]
    pub ok: bool,
    #[serde(default, deserialize_with = "crate::lenient::null_vec")]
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
    pub revision: Option<crate::events::WireRevision>,
}

impl Default for GlobalBotPreferences {
    fn default() -> Self {
        Self {
            ok: true,
            visible: true,
            pinned: true,
            revision: None,
        }
    }
}

fn default_true() -> bool {
    true
}

/// Single Group Chat view returned by `group.chat.list`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GroupChatView {
    #[serde(default)]
    pub bot_receipt: Option<GroupBotReceipt>,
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
                && r.actor_bot_id == ws
                && r.group_chat_id == self.meta.id
                && r.seq > 0
                && r.seq <= self.latest_seq
                && match r.status.as_str() {
                    "created" => self.meta.created_by_bot_id.as_deref() == Some(ws) && r.seq == 1,
                    "posted" | "accepted" => r.message_id.as_deref().is_some_and(|s| !s.is_empty()),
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
    pub snapshot_revision: Option<String>,
    pub next_cursor: Option<String>,
    #[serde(default)]
    pub code: Option<String>,
    #[serde(default, deserialize_with = "crate::lenient::lenient_bool")]
    pub ok: bool,
    #[serde(default, deserialize_with = "crate::lenient::null_vec")]
    pub items: Vec<GroupChatView>,
}

#[cfg(test)]
mod item735_tests {
    use super::*;
    use crate::responses::{MatterView, WorkerThreadSummary};

    #[test]
    fn active_worker_row_and_worker_thread_summary_roundtrip() {
        let row = ActiveWorkerRow {
            run_id: "run-735".into(),
            session_id: "sess-735".into(),
            follow_up_epoch: 2,
            worker_conversation_id: Some("worker-735".into()),
            matter_id: Some("m-71".into()),
            matter_seq: Some(71),
            title: "对比 r41 源码核实 diff 索引逻辑".into(),
            status: "awaiting_approval".into(),
            runtime_id: "codex".into(),
            model_id: Some("gpt-6.3-astra".into()),
            started_at: Some("2026-12-24T01:00:00Z".into()),
            elapsed_sec: 78,
            is_standalone: false,
        };
        let encoded = serde_json::to_string(&row).unwrap();
        let decoded: ActiveWorkerRow = serde_json::from_str(&encoded).unwrap();
        assert_eq!(decoded, row);

        let bot: BotListItem = serde_json::from_value(serde_json::json!({
            "workspaceId": "ws-a",
            "activeWorkers": [serde_json::to_value(&row).unwrap()],
        }))
        .unwrap();
        assert_eq!(bot.active_workers.len(), 1);
        assert_eq!(bot.active_workers[0].status, "awaiting_approval");

        let summary = WorkerThreadSummary {
            run_id: "run-735".into(),
            session_id: "sess-735".into(),
            follow_up_epoch: 1,
            worker_conversation_id: Some("worker-735".into()),
            title: "核查四引擎只读 Git 工具平权门禁".into(),
            status: "running".into(),
            host_status: Some("running".into()),
            runtime_id: "claude_code".into(),
            model_id: Some("sonnet-4-6".into()),
            reasoning_effort: Some("medium".into()),
            started_at: Some("2026-12-24T01:05:00Z".into()),
            ended_at: None,
            duration_ms: None,
            is_active: true,
            is_read_only: true,
        };
        let view: MatterView = serde_json::from_value(serde_json::json!({
            "ok": true,
            "workerRuns": [serde_json::to_value(&summary).unwrap()],
            "matter": {
                "matterId": "m-71",
                "workerRuns": [serde_json::to_value(&summary).unwrap()],
            },
        }))
        .unwrap();
        let round: MatterView =
            serde_json::from_value(serde_json::to_value(&view).unwrap()).unwrap();
        assert_eq!(round.worker_runs.unwrap()[0], summary);
        assert_eq!(round.matter.unwrap().worker_runs.unwrap()[0], summary);
    }
}

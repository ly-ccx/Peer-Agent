//! Strongly typed domain request/response structs for the Wave 0–1 NSH RPC facade.

use serde::{Deserialize, Serialize};
use serde_json::Value;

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

/// Strongly typed subset of `settings.get` needed by Wave 0–1 startup and theme/locale sync.
#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SettingsSnapshot {
    #[serde(default)]
    pub locale: String,
    #[serde(default)]
    pub local_access_level: Option<String>,
    #[serde(default)]
    pub appearance: SettingsAppearance,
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

/// Optional Bot profile fields returned inside `project.bot.list`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BotProfileSummary {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub engine: Option<String>,
}

/// Optional Bot runtime state returned inside `project.bot.list`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BotStateSummary {
    #[serde(default)]
    pub phase: Option<String>,
    #[serde(default)]
    pub needs_you: bool,
}

/// Single Bot row returned by `project.bot.list`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BotListItem {
    #[serde(default)]
    pub workspace_id: String,
    #[serde(default)]
    pub bot_id: String,
    #[serde(default)]
    pub logical_conversation_id: String,
    #[serde(default)]
    pub path: String,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub profile: BotProfileSummary,
    #[serde(default)]
    pub state: BotStateSummary,
}

impl BotListItem {
    pub fn display_name(&self) -> &str {
        if let Some(name) = self.name.as_deref().filter(|s| !s.trim().is_empty()) {
            return name;
        }
        if !self.profile.name.trim().is_empty() {
            return self.profile.name.as_str();
        }
        if !self.workspace_id.trim().is_empty() {
            return self.workspace_id.as_str();
        }
        "Peer Bot"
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
#[derive(Debug, Clone, PartialEq, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectionSnapshot {
    #[serde(default)]
    pub schema_version: u32,
    #[serde(default)]
    pub logical_conversation_id: String,
    #[serde(default)]
    pub items: Vec<Value>,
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
    pub workspaces: Vec<WorkspaceSummary>,
}

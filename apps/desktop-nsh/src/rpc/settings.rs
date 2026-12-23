//! Typed Wave 4 settings, execution engine directory, LLM providers, OAuth prompt
//! loop, model routing, Vault security, OS sandbox, Computer Use, ADR 155 mobile
//! remote access, ADR 61 updates, redacted diagnostics, Bot memory, and global search
//! data models & decoders aligned 1:1 with `crates/peer-core-rpc`.

#![forbid(unsafe_code)]

use peer_core_rpc::OAuthPromptEvent;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::rpc::{RuntimeBinding, SettingsAppearanceMode};

/// All 11 official Settings Center sections (ADR 166 §4.2) across 4 groups.
/// Legacy aliases `git -> General`, `model -> Providers`, `models -> Providers`
/// resolve deterministically via [`resolve_settings_section`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SettingsSection {
    #[default]
    General,
    Appearance,
    Instructions,
    Shortcuts,
    Runtimes,
    Providers,
    Usage,
    Rules,
    Remote,
    Updates,
}

impl SettingsSection {
    pub const ALL: &'static [SettingsSection] = &[
        Self::General,
        Self::Appearance,
        Self::Instructions,
        Self::Shortcuts,
        Self::Runtimes,
        Self::Providers,
        Self::Usage,
        Self::Rules,
        Self::Remote,
        Self::Updates,
    ];

    pub const fn id(self) -> &'static str {
        match self {
            Self::General => "general",
            Self::Appearance => "appearance",
            Self::Instructions => "instructions",
            Self::Shortcuts => "shortcuts",
            Self::Runtimes => "runtimes",
            Self::Providers => "providers",
            Self::Usage => "usage",
            Self::Rules => "rules",
            Self::Remote => "remote",
            Self::Updates => "updates",
        }
    }

    pub const fn group_index(self) -> usize {
        match self {
            Self::General | Self::Appearance | Self::Instructions | Self::Shortcuts => 0,
            Self::Runtimes | Self::Providers | Self::Usage => 1,
            Self::Rules | Self::Remote => 2,
            Self::Updates => 3,
        }
    }

    pub const fn label(self, zh: bool) -> &'static str {
        match (self, zh) {
            (Self::General, true) => "通用",
            (Self::General, false) => "General",
            (Self::Appearance, true) => "外观",
            (Self::Appearance, false) => "Appearance",
            (Self::Instructions, true) => "个性化与记忆",
            (Self::Instructions, false) => "Personalization & Memory",
            (Self::Shortcuts, true) => "快捷键",
            (Self::Shortcuts, false) => "Shortcuts",
            (Self::Runtimes, true) => "执行引擎",
            (Self::Runtimes, false) => "Execution Engines",
            (Self::Providers, true) => "模型提供商",
            (Self::Providers, false) => "Model Providers",
            (Self::Usage, true) => "使用统计",
            (Self::Usage, false) => "Usage Stats",
            (Self::Rules, true) => "权限与安全",
            (Self::Rules, false) => "Permissions & Security",
            (Self::Remote, true) => "移动端远程访问",
            (Self::Remote, false) => "Mobile Remote Access",
            (Self::Updates, true) => "更新与关于",
            (Self::Updates, false) => "Updates & About",
        }
    }
}

/// Resolves any canonical section ID or one of the 3 compatibility aliases
/// (`git -> general`, `model -> providers`, `models -> providers`).
/// Returns `(resolved_section, locate_git_anchor)`.
pub fn resolve_settings_section(raw: &str) -> (SettingsSection, bool) {
    match raw.trim().to_ascii_lowercase().as_str() {
        "git" => (SettingsSection::General, true),
        "model" | "models" | "providers" => (SettingsSection::Providers, false),
        "appearance" => (SettingsSection::Appearance, false),
        "instructions" | "personalization" | "memory" => (SettingsSection::Instructions, false),
        "shortcuts" => (SettingsSection::Shortcuts, false),
        "runtimes" | "engines" => (SettingsSection::Runtimes, false),
        "routing" => (SettingsSection::Runtimes, false),
        "usage" => (SettingsSection::Usage, false),
        "rules" | "security" | "permissions" => (SettingsSection::Rules, false),
        "remote" => (SettingsSection::Remote, false),
        "updates" | "about" => (SettingsSection::Updates, false),
        _ => (SettingsSection::General, false),
    }
}

/// Update channel preference per ADR 61 (`auto` / `beta` / `stable`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum UpdateChannelPreference {
    #[default]
    Auto,
    Beta,
    Stable,
}

impl UpdateChannelPreference {
    pub fn from_api_str(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "beta" => Self::Beta,
            "stable" => Self::Stable,
            _ => Self::Auto,
        }
    }

    pub const fn as_api_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Beta => "beta",
            Self::Stable => "stable",
        }
    }
}

/// Diff display style persisted in Appearance settings.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AppearanceDiffStyle {
    #[default]
    Unified,
    Split,
}

impl AppearanceDiffStyle {
    pub fn from_api_str(raw: &str) -> Self {
        if raw.trim().eq_ignore_ascii_case("split") {
            Self::Split
        } else {
            Self::Unified
        }
    }

    pub const fn as_api_str(self) -> &'static str {
        match self {
            Self::Unified => "unified",
            Self::Split => "split",
        }
    }
}

/// Single configurable desktop shortcut binding.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ShortcutBinding {
    pub id: String,
    pub label_zh: String,
    pub label_en: String,
    pub accelerator: String,
    pub default_accelerator: String,
    pub category: String,
}

pub fn default_shortcut_bindings() -> Vec<ShortcutBinding> {
    vec![
        ShortcutBinding {
            id: "global_search".to_owned(),
            label_zh: "打开全局检索".to_owned(),
            label_en: "Open global search".to_owned(),
            accelerator: "CmdOrCtrl+K".to_owned(),
            default_accelerator: "CmdOrCtrl+K".to_owned(),
            category: "navigation".to_owned(),
        },
        ShortcutBinding {
            id: "open_settings".to_owned(),
            label_zh: "打开设置中心".to_owned(),
            label_en: "Open settings center".to_owned(),
            accelerator: "CmdOrCtrl+,".to_owned(),
            default_accelerator: "CmdOrCtrl+,".to_owned(),
            category: "navigation".to_owned(),
        },
        ShortcutBinding {
            id: "new_conversation".to_owned(),
            label_zh: "新开对话".to_owned(),
            label_en: "New conversation".to_owned(),
            accelerator: "CmdOrCtrl+N".to_owned(),
            default_accelerator: "CmdOrCtrl+N".to_owned(),
            category: "chat".to_owned(),
        },
        ShortcutBinding {
            id: "new_bot".to_owned(),
            label_zh: "新建或绑定机器人".to_owned(),
            label_en: "New or bind bot".to_owned(),
            accelerator: "CmdOrCtrl+Shift+N".to_owned(),
            default_accelerator: "CmdOrCtrl+Shift+N".to_owned(),
            category: "navigation".to_owned(),
        },
        ShortcutBinding {
            id: "toggle_work_panel".to_owned(),
            label_zh: "展开或收起工作现场".to_owned(),
            label_en: "Toggle work panel".to_owned(),
            accelerator: "CmdOrCtrl+Shift+L".to_owned(),
            default_accelerator: "CmdOrCtrl+Shift+L".to_owned(),
            category: "workspace".to_owned(),
        },
        ShortcutBinding {
            id: "computer_use_emergency_stop".to_owned(),
            label_zh: "电脑操控急停热键".to_owned(),
            label_en: "Computer Use emergency stop".to_owned(),
            accelerator: "CmdOrCtrl+Shift+.".to_owned(),
            default_accelerator: "CmdOrCtrl+Shift+.".to_owned(),
            category: "security".to_owned(),
        },
    ]
}

/// Complete client-editable settings state hydrated from `settings.get` + `vault.global_rules.get`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FullSettingsState {
    pub locale: String,
    pub reply_language: String,
    pub appearance_mode: SettingsAppearanceMode,
    pub glass_opacity: u8,
    pub chat_ambient_style: usize,
    pub chat_ambient_flow: bool,
    pub body_font_size: i32,
    pub code_font_size: i32,
    pub diff_style: AppearanceDiffStyle,
    pub default_worktree_base: String,
    pub git_branch_prefix: String,
    pub system_instructions: String,
    pub global_rules_revision: String,
    pub memory_markdown_dir: String,
    pub memory_auto_organize: bool,
    pub memory_preference_learning: bool,
    pub update_channel: UpdateChannelPreference,
    pub shortcuts: Vec<ShortcutBinding>,
}

impl Default for FullSettingsState {
    fn default() -> Self {
        Self {
            locale: "zh-CN".to_owned(),
            reply_language: "auto".to_owned(),
            appearance_mode: SettingsAppearanceMode::System,
            glass_opacity: 72,
            chat_ambient_style: 0,
            chat_ambient_flow: true,
            body_font_size: 14,
            code_font_size: 13,
            diff_style: AppearanceDiffStyle::Unified,
            default_worktree_base: "main".to_owned(),
            git_branch_prefix: "peer/".to_owned(),
            system_instructions: String::new(),
            global_rules_revision: String::new(),
            memory_markdown_dir: "~/.peer-agent/memory".to_owned(),
            memory_auto_organize: true,
            memory_preference_learning: true,
            update_channel: UpdateChannelPreference::Auto,
            shortcuts: default_shortcut_bindings(),
        }
    }
}

/// Rich runtime directory entry for Settings -> `runtimes` (`276pt` master + full-width detail).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RuntimeDirectoryEntry {
    pub account_status: String,
    pub status_diagnostic: Option<String>,
    pub companion_version: Option<String>,
    pub command_preview: Option<String>,
    pub probe_state: String,
    pub instance_id: String,
    pub kind: String,
    pub acp_product_id: Option<String>,
    pub display_name: String,
    pub version_label: String,
    pub protocol_label: String,
    pub status_label: String,
    pub admitted: bool,
    pub is_builtin: bool,
    pub is_default: bool,
    pub auth_mode_label: String,
    pub binary_path: Option<String>,
    pub resolved_path: Option<String>,
    pub catalog_unverified: bool,
    pub effective_config: Option<(String, String)>,
    pub config_dir: Option<String>,
    pub idle_release_minutes: u32,
    pub managed_install_supported: bool,
    pub cli_missing: bool,
    pub diagnostic: Option<String>,
    pub models: Vec<String>,
    pub efforts: Vec<String>,
}

/// Runtime engine pool & directory state.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RuntimeDirectoryState {
    pub manifests: Vec<(String, String, bool)>,
    pub guides: std::collections::BTreeMap<String, InstallGuide>,
    pub configured: Vec<Value>,
    pub load_failed: bool,
    pub entries: Vec<RuntimeDirectoryEntry>,
    pub default_instance_id: String,
    pub revision: u64,
    pub active_pool_processes: usize,
    pub idle_pool_processes: usize,
    pub last_install_status: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct InstallGuide {
    pub description: Option<String>,
    pub login_hint: Option<String>,
    pub executable: Option<String>,
    pub command: Option<String>,
    pub website: Option<String>,
    pub hint: Option<String>,
}

impl InstallGuide {
    pub fn has_install_steps(&self) -> bool {
        self.command.is_some() || self.website.is_some() || self.hint.is_some()
    }
}

/// Single configured model entry nested inside one grouped [`LlmProviderRecord`] channel.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct LlmChannelModelEntry {
    /// Internal model config UUID (`id` in `llm-providers.json`, used for RPC `update`/`remove`/`set_default`/`test`).
    pub id: String,
    /// Model wire slug (`model`, e.g. `deepseek-chat`, `glm-5`, `gpt-5.4`).
    pub model: String,
    /// Human-readable display label (`modelLabel` or `model`, never a UUID).
    pub label: String,
    pub enabled: bool,
    pub is_default: bool,
    pub context_window: Option<u64>,
    pub supports_vision: bool,
    pub supports_reasoning: bool,
    pub reasoning_efforts: Vec<String>,
    pub connection_state: Option<String>,
    pub last_diagnostic: Option<String>,
}

/// Configured LLM provider channel (grouped by `groupId` 1:1 with `v0.1.0` `ProviderDirectory`)
/// for Settings -> `providers`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct LlmProviderRecord {
    /// Representative config row ID (first model's UUID, or `group_id` for an empty channel).
    pub id: String,
    pub group_id: String,
    pub name: String,
    pub channel_id: String,
    pub service_template_id: Option<String>,
    pub protocol: String,
    pub auth_method: String,
    pub base_url: String,
    pub api_key_configured: bool,
    pub api_key_masked: String,
    pub is_default: bool,
    pub connected: bool,
    pub model_count: usize,
    /// Flat list of configured model display slugs/labels for quick inspection.
    pub models: Vec<String>,
    /// Detailed per-model records belonging to this channel group.
    pub model_entries: Vec<LlmChannelModelEntry>,
    pub supports_oauth: bool,
    pub oauth_flow: Option<String>,
    pub oauth_status: Option<String>,
    pub last_test_summary: Option<String>,
    pub monthly_budget_limit: Option<String>,
    pub estimated_spend_usd: Option<String>,
    pub budget_percent_used: Option<u8>,
    pub budget_currency: String,
    pub budget_revision: String,
    pub billing_portal_url: Option<String>,
    pub last_calibration_note: Option<String>,
}

/// Human-readable protocol display label (never exposes raw `openai_compatible` / `anthropic_messages`).
pub fn protocol_display_label(raw: &str, zh: bool) -> &'static str {
    match raw.trim().to_ascii_lowercase().as_str() {
        "anthropic" | "anthropic_messages" | "anthropic-messages" => {
            if zh {
                "Anthropic 接口"
            } else {
                "Anthropic API"
            }
        }
        "google" | "gemini" | "google_gemini" | "google-gemini" => {
            if zh {
                "Google Gemini 接口"
            } else {
                "Google Gemini API"
            }
        }
        "openai_responses" | "openai-responses" | "responses" => {
            if zh {
                "OpenAI Responses 接口"
            } else {
                "OpenAI Responses API"
            }
        }
        "openai" => {
            if zh {
                "OpenAI 接口"
            } else {
                "OpenAI API"
            }
        }
        _ => {
            if zh {
                "OpenAI 兼容接口"
            } else {
                "OpenAI-compatible API"
            }
        }
    }
}

/// Human-readable authentication method label (never exposes raw `api_key` / `oauth_chatgpt` / `oauth_grok`).
pub fn auth_method_display_label(raw: &str, zh: bool) -> &'static str {
    match raw.trim().to_ascii_lowercase().as_str() {
        "oauth_chatgpt" => {
            if zh {
                "ChatGPT 订阅授权"
            } else {
                "ChatGPT subscription"
            }
        }
        "oauth_grok" => {
            if zh {
                "Grok 订阅授权"
            } else {
                "Grok subscription"
            }
        }
        other if other.contains("oauth") => {
            if zh {
                "订阅授权"
            } else {
                "OAuth subscription"
            }
        }
        _ => {
            if zh {
                "API 密钥"
            } else {
                "API Key"
            }
        }
    }
}

/// Human-readable OAuth login flow label (never exposes raw `pkce` / `device_code`).
pub fn oauth_flow_display_label(raw: &str, zh: bool) -> &'static str {
    match raw.trim().to_ascii_lowercase().as_str() {
        "device_code" | "device" => {
            if zh {
                "设备码授权登录"
            } else {
                "Device Code sign-in"
            }
        }
        _ => {
            if zh {
                "浏览器安全授权登录"
            } else {
                "Browser sign-in"
            }
        }
    }
}

/// Human-readable OAuth connection status label (`v0.1.0:ProviderDirectory.tsx`).
pub fn oauth_status_display_label(status: Option<&str>, zh: bool) -> &'static str {
    match status.unwrap_or("").trim().to_ascii_lowercase().as_str() {
        "connected" => {
            if zh {
                "已登录"
            } else {
                "Signed in"
            }
        }
        "expired" => {
            if zh {
                "登录已过期"
            } else {
                "Session expired"
            }
        }
        _ => {
            if zh {
                "未登录"
            } else {
                "Not signed in"
            }
        }
    }
}

/// Active OAuth flow state driven by `classic.llm.oauth.*` / `classic.mcp.oauth.*`
/// and Core-pushed `oauth.prompt` (`OAuthPromptEvent`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OAuthSessionState {
    pub domain: String,
    pub session_id: String,
    pub flow: String,
    pub provider_or_server_id: String,
    pub authorization_url: String,
    pub user_code: Option<String>,
    pub expires_at: Option<String>,
    pub status: OAuthSessionPhase,
    pub message: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OAuthSessionPhase {
    AwaitingAuthorization,
    SubmittingCode,
    Completed,
    Cancelled,
    Failed,
}

impl OAuthSessionState {
    pub fn from_prompt_event(ev: &OAuthPromptEvent) -> Self {
        Self {
            domain: ev.domain.clone(),
            session_id: ev.session_id.clone(),
            flow: ev.flow.clone(),
            provider_or_server_id: ev
                .provider_id
                .clone()
                .or_else(|| ev.server_id.clone())
                .unwrap_or_default(),
            authorization_url: ev.authorization_url.clone(),
            user_code: ev.user_code.clone(),
            expires_at: ev.expires_at.clone(),
            status: OAuthSessionPhase::AwaitingAuthorization,
            message: None,
        }
    }
}

/// Role-based model routing assignment (uses unified dynamic `RuntimeBinding`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ModelRoutingRoleEntry {
    pub role_id: String,
    pub label_zh: String,
    pub label_en: String,
    pub description_zh: String,
    pub description_en: String,
    pub binding: RuntimeBinding,
}

/// Complete Model Routing state (`model_routing.get` / `model_routing.update`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ModelRoutingState {
    pub primary: RuntimeBinding,
    pub fallback: Option<RuntimeBinding>,
    pub roles: Vec<ModelRoutingRoleEntry>,
}

/// Vault authorization rule entry.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct VaultApprovalRuleItem {
    pub rule_id: String,
    pub scope_label: String,
    pub capability: String,
    pub decision: String,
    pub workspace_id: Option<String>,
    pub created_at: String,
    pub revision: u64,
}

/// Vault reusable template entry.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct VaultTemplateRecord {
    pub template_id: String,
    pub name: String,
    pub summary: String,
    pub rule_count: usize,
}

/// Local OS execution sandbox & Computer Use security state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SecurityCenterState {
    pub computer_use_enabled: bool,
    pub computer_use_revision: u64,
    pub computer_use_policy_raw: Option<Value>,
    pub active_hotkey: Option<String>,
    pub emergency_stop_hotkey: String,
    pub emergency_stop_triggered: bool,
    pub sandbox_platform: String,
    pub sandbox_backend: String,
    pub sandbox_enforced: Option<bool>,
    pub sandbox_summary: String,
    pub sandbox_hooks: Vec<String>,
    pub approval_rules: Vec<VaultApprovalRuleItem>,
    pub templates: Vec<VaultTemplateRecord>,
}

impl Default for SecurityCenterState {
    fn default() -> Self {
        let platform = std::env::consts::OS.to_owned();
        Self {
            computer_use_enabled: false,
            computer_use_revision: 0,
            computer_use_policy_raw: None,
            active_hotkey: None,
            emergency_stop_hotkey: "CmdOrCtrl+Shift+.".to_owned(),
            emergency_stop_triggered: false,
            sandbox_platform: platform,
            sandbox_backend: String::new(),
            sandbox_enforced: None,
            sandbox_summary: String::new(),
            sandbox_hooks: Vec::new(),
            approval_rules: Vec::new(),
            templates: Vec::new(),
        }
    }
}

/// Paired mobile device entry (ADR 155).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RemotePairedDevice {
    pub device_id: String,
    pub name: String,
    pub platform: String,
    pub last_seen: String,
    pub transport: String,
}

/// Active QR pairing payload & 6-digit security fingerprint (ADR 155).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RemotePairingSession {
    pub pairing_id: String,
    pub uri: String,
    pub fingerprint_6digit: String,
    pub expires_in_secs: u64,
    pub confirmed: bool,
}

/// ADR 155 Mobile Remote Access state (strictly OFF by default with zero listening).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RemoteAccessState {
    pub confirmation: Option<String>,
    pub expires: Option<std::time::Instant>,
    pub routes_ready: u64,
    pub cleanup_pending: u64,
    pub unavailable: bool,
    pub enabled: bool,
    pub listening: bool,
    pub host_id: String,
    pub revision: u64,
    pub lan_discovery_enabled: bool,
    pub relay_enabled: bool,
    pub relay_url: String,
    pub active_pairing: Option<RemotePairingSession>,
    pub devices: Vec<RemotePairedDevice>,
    pub status_message: Option<String>,
}

/// App update state (ADR 61) & diagnostics export preview.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdateCenterState {
    pub current_version: String,
    pub channel: UpdateChannelPreference,
    pub phase: String,
    pub latest_version: Option<String>,
    pub release_notes: String,
    pub last_checked_label: Option<String>,
    pub export_path: Option<String>,
    pub last_exported_diagnostics: Option<String>,
}

impl Default for UpdateCenterState {
    fn default() -> Self {
        Self {
            current_version: env!("CARGO_PKG_VERSION").to_owned(),
            channel: UpdateChannelPreference::Auto,
            phase: "idle".to_owned(),
            latest_version: None,
            release_notes: "v0.2.0-rc.1 纯 Rust 原生桌面预览：10 分区全幅设置中心、实时猫猫工坊、四层统一用量与零信任移动端配对。".to_owned(),
            last_checked_label: None,
            export_path:None,last_exported_diagnostics: None,
        }
    }
}

/// Bot memory record (`MEMORY.md` & `topics/*.md`) for Bot Settings Drawer.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct BotMemoryEntry {
    pub id: String,
    pub source_file: String,
    pub title: String,
    pub excerpt: String,
    pub pinned: bool,
    pub updated_at: String,
}

/// Pending memory suggestion awaiting user confirmation or dismissal.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct BotMemoryCandidate {
    pub revision: u64,
    pub candidate_id: String,
    pub topic: String,
    pub summary: String,
    pub confidence_label: String,
}

/// Per-Bot memory governance state.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct BotMemoryState {
    pub settings_revision: String,
    pub profile_revision: String,
    pub global_memory_enabled: bool,
    pub project_memory_enabled: bool,
    pub items: Vec<BotMemoryEntry>,
    pub candidates: Vec<BotMemoryCandidate>,
}

/// Global `Cmd+K` search result category.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GlobalSearchCategory {
    Bot,
    Group,
    Matter,
    Message,
    Memory,
    Page,
    Settings,
}

/// Single hit inside the `Cmd+K` global search command palette.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GlobalSearchHit {
    pub id: String,
    pub category: GlobalSearchCategory,
    pub title: String,
    pub subtitle: String,
    pub target_workspace_id: Option<String>,
    pub target_group_id: Option<String>,
    pub target_matter_id: Option<String>,
    pub target_settings_section: Option<String>,
}

/// Generates a strictly redacted diagnostics JSON bundle containing zero message bodies,
/// zero absolute local paths, and zero credentials/secrets.
#[allow(clippy::too_many_arguments)]
pub fn build_redacted_diagnostics_json(
    server_version: &str,
    daemon_pid: u32,
    channel: UpdateChannelPreference,
    runtime_count: usize,
    provider_count: usize,
    bot_count: usize,
    sandbox_backend: &str,
    remote_enabled: bool,
) -> String {
    let payload = json!({
        "schemaVersion": 1,
        "redaction": "strict_no_prompts_no_paths_no_secrets",
        "appVersion": env!("CARGO_PKG_VERSION"),
        "coreVersion": server_version,
        "daemonPid": daemon_pid,
        "platform": std::env::consts::OS,
        "arch": std::env::consts::ARCH,
        "updateChannel": channel.as_api_str(),
        "counts": {
            "runtimes": runtime_count,
            "providers": provider_count,
            "bots": bot_count,
        },
        "security": {
            "sandboxBackend": sandbox_backend,
            "remoteAccessEnabled": remote_enabled,
        }
    });
    serde_json::to_string_pretty(&payload).unwrap_or_else(|_| "{}".to_owned())
}

/// Decodes `classic.llm.providers.list` or `classic.llm.providers.groups` response JSON
/// into channel-grouped [`LlmProviderRecord`]s (1:1 with `v0.1.0:ProviderDirectory.tsx:providerGroups`).
///
/// Multiple model rows sharing the same `groupId` are folded into ONE channel card with accurate
/// `model_count`, `models`, `model_entries`, `api_key_configured`/`api_key_masked`, `oauth_status`,
/// and `monthly_budget_limit` — eliminating duplicate bare cards and bogus `0 模型` counts.
pub fn decode_providers_list(raw: &Value) -> Vec<LlmProviderRecord> {
    let arr = raw
        .as_array()
        .or_else(|| raw.get("items").and_then(Value::as_array))
        .or_else(|| raw.get("providers").and_then(Value::as_array));
    let Some(items) = arr else {
        return Vec::new();
    };

    let mut order: Vec<String> = Vec::new();
    let mut grouped: std::collections::HashMap<String, Vec<&Value>> =
        std::collections::HashMap::new();
    for item in items {
        let Some(id) = item.get("id").and_then(Value::as_str) else {
            continue;
        };
        let group_id = item
            .get("groupId")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(id)
            .to_owned();
        if !grouped.contains_key(&group_id) {
            order.push(group_id.clone());
        }
        grouped.entry(group_id).or_default().push(item);
    }

    let mut out = Vec::with_capacity(order.len());
    for group_id in order {
        let Some(rows) = grouped.get(&group_id) else {
            continue;
        };
        let Some(&head) = rows.first() else {
            continue;
        };
        let head_id = head
            .get("id")
            .and_then(Value::as_str)
            .unwrap_or(&group_id)
            .to_owned();
        let name = head
            .get("name")
            .or_else(|| head.get("displayName"))
            .or_else(|| head.get("provider"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(&group_id)
            .to_owned();
        let channel_id = head
            .get("channelId")
            .or_else(|| head.get("provider"))
            .and_then(Value::as_str)
            .unwrap_or("custom")
            .to_owned();
        let service_template_id = head
            .get("serviceTemplateId")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let auth_method = head
            .get("authMethod")
            .and_then(Value::as_str)
            .unwrap_or("api_key")
            .to_owned();
        let protocol = head
            .get("wireOverride")
            .or_else(|| head.get("resolvedWire"))
            .or_else(|| head.get("protocol"))
            .or_else(|| head.get("kind"))
            .or_else(|| head.get("provider"))
            .and_then(Value::as_str)
            .unwrap_or("openai_compatible")
            .to_owned();
        let base_url = head
            .get("baseUrl")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();

        let api_key_configured = rows.iter().any(|v| {
            v.get("apiKeyConfigured")
                .or_else(|| v.get("hasApiKey"))
                .and_then(Value::as_bool)
                .unwrap_or(false)
                || v.get("apiKeyMasked")
                    .and_then(Value::as_str)
                    .is_some_and(|s| !s.trim().is_empty())
        });
        let raw_masked = rows
            .iter()
            .find_map(|v| {
                v.get("apiKeyMasked")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
            })
            .unwrap_or("");
        let api_key_masked = if !raw_masked.is_empty() {
            raw_masked.to_owned()
        } else if api_key_configured {
            "sk-••••••••••••".to_owned()
        } else {
            String::new()
        };

        let oauth_status = rows.iter().find_map(|v| {
            v.get("oauthStatus")
                .and_then(|st| st.get("status").or(Some(st)))
                .and_then(Value::as_str)
                .map(str::to_owned)
        });
        // OAuth subscription login is ONLY supported when `authMethod` is genuinely an OAuth mode
        // (`oauth_chatgpt` / `oauth_grok`). Pure `api_key` channels never show OAuth UI.
        let supports_oauth = auth_method.contains("oauth");
        let oauth_flow = if auth_method.contains("grok") || auth_method.contains("device") {
            Some("device_code".to_owned())
        } else if supports_oauth {
            Some("pkce".to_owned())
        } else {
            None
        };

        // Collect all real models belonging to this channel group.
        // Supports both real Core flat rows (`model: "deepseek-chat"`) AND legacy fixture rows (`models: [...]`).
        let mut model_entries: Vec<LlmChannelModelEntry> = Vec::new();
        let mut model_names: Vec<String> = Vec::new();
        for v in rows {
            if let Some(model_slug) = v
                .get("model")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                let row_id = v
                    .get("id")
                    .and_then(Value::as_str)
                    .unwrap_or(model_slug)
                    .to_owned();
                let label = v
                    .get("modelLabel")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty() && !crate::rpc::runtime::looks_like_uuid(s))
                    .unwrap_or(model_slug)
                    .to_owned();
                let efforts: Vec<String> = v
                    .get("reasoningEffortLevels")
                    .or_else(|| v.get("reasoningEffortValues"))
                    .and_then(Value::as_array)
                    .map(|ea| {
                        ea.iter()
                            .filter_map(Value::as_str)
                            .map(str::to_owned)
                            .collect()
                    })
                    .unwrap_or_default();
                let entry = LlmChannelModelEntry {
                    id: row_id,
                    model: model_slug.to_owned(),
                    label: label.clone(),
                    enabled: v.get("enabled").and_then(Value::as_bool).unwrap_or(true),
                    is_default: v.get("isDefault").and_then(Value::as_bool).unwrap_or(false),
                    context_window: v.get("contextWindow").and_then(Value::as_u64),
                    supports_vision: v
                        .get("supportsVision")
                        .and_then(Value::as_bool)
                        .unwrap_or(false),
                    supports_reasoning: v
                        .get("supportsReasoning")
                        .and_then(Value::as_bool)
                        .unwrap_or(!efforts.is_empty()),
                    reasoning_efforts: crate::rpc::runtime::normalize_and_dedup_efforts(&efforts),
                    connection_state: v
                        .get("connectionState")
                        .and_then(Value::as_str)
                        .map(str::to_owned),
                    last_diagnostic: v
                        .get("lastDiagnostic")
                        .and_then(Value::as_str)
                        .map(str::to_owned),
                };
                if !model_names.iter().any(|existing| existing == &entry.label) {
                    model_names.push(entry.label.clone());
                }
                model_entries.push(entry);
            } else if let Some(arr_models) = v.get("models").and_then(Value::as_array) {
                for item in arr_models {
                    if let Some(slug) = item
                        .as_str()
                        .or_else(|| item.get("id").and_then(Value::as_str))
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    {
                        let label = item
                            .get("label")
                            .or_else(|| item.get("name"))
                            .and_then(Value::as_str)
                            .unwrap_or(slug)
                            .to_owned();
                        if !model_names.iter().any(|existing| existing == &label) {
                            model_names.push(label.clone());
                        }
                        model_entries.push(LlmChannelModelEntry {
                            id: slug.to_owned(),
                            model: slug.to_owned(),
                            label,
                            enabled: true,
                            is_default: false,
                            ..Default::default()
                        });
                    }
                }
            }
        }

        let is_default = rows
            .iter()
            .any(|v| v.get("isDefault").and_then(Value::as_bool).unwrap_or(false));
        let connected = if supports_oauth {
            oauth_status.as_deref() == Some("connected")
        } else {
            rows.iter().any(|v| {
                v.get("connectionState").and_then(Value::as_str) == Some("ready")
                    || v.get("enabled")
                        .or_else(|| v.get("connected"))
                        .and_then(Value::as_bool)
                        .unwrap_or(api_key_configured)
            })
        };

        // Decode inline `spendBudget` from `to_view` if present (later enriched by `classic.usage.channelBudget`).
        let spend_budget = rows.iter().find_map(|v| v.get("spendBudget"));
        let monthly_budget_limit = spend_budget
            .and_then(|b| {
                b.get("monthlyLimitUsd")
                    .or_else(|| b.get("monthlyLimit"))
                    .and_then(|lim| {
                        lim.as_str()
                            .map(str::to_owned)
                            .or_else(|| lim.as_f64().map(|f| format!("{f:.2}")))
                    })
            })
            .filter(|s| !s.trim().is_empty());
        // Channel invoice currency can differ from the local USD budget.
        let budget_currency = if spend_budget.is_some_and(|v| !v["monthlyLimitUsd"].is_null()) {
            "USD".to_owned()
        } else {
            head.get("currency")
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
                .unwrap_or("USD")
                .to_owned()
        };
        let last_test_summary = rows.iter().find_map(|v| {
            v.get("lastDiagnostic")
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
                .map(str::to_owned)
        });

        let declared_count = head.get("modelCount").and_then(Value::as_u64).unwrap_or(0) as usize;
        let model_count = model_entries
            .len()
            .max(model_names.len())
            .max(declared_count);

        out.push(LlmProviderRecord {
            id: head_id,
            group_id,
            name,
            channel_id,
            service_template_id,
            protocol,
            auth_method,
            base_url,
            api_key_configured,
            api_key_masked,
            is_default,
            connected,
            model_count,
            models: model_names,
            model_entries,
            supports_oauth,
            oauth_flow,
            oauth_status,
            last_test_summary,
            monthly_budget_limit,
            estimated_spend_usd: None,
            budget_percent_used: None,
            budget_currency,
            budget_revision: String::new(),
            billing_portal_url: None,
            last_calibration_note: None,
        });
    }
    out
}

/// Applies a `classic.usage.channelBudget` response onto the matching [`LlmProviderRecord`].
pub fn apply_channel_budget_response(target: &mut LlmProviderRecord, raw: &Value) {
    let usd = !raw["config"]["monthlyLimitUsd"].is_null();
    if let Some(rev) = raw.get("revision").and_then(Value::as_str) {
        target.budget_revision = rev.to_owned();
    }
    if let Some(cfg) = raw.get("config").filter(|v| v.is_object()) {
        let enabled = cfg.get("enabled").and_then(Value::as_bool).unwrap_or(true);
        if enabled {
            if let Some(lim) = cfg
                .get("monthlyLimitUsd")
                .or_else(|| cfg.get("monthlyLimit"))
                .and_then(|v| {
                    v.as_str()
                        .map(str::to_owned)
                        .or_else(|| v.as_f64().map(|f| format!("{f:.2}")))
                })
                .filter(|s| !s.trim().is_empty())
            {
                target.monthly_budget_limit = Some(lim);
            }
        } else {
            target.monthly_budget_limit = None;
        }
        if let Some(url) = cfg
            .get("billingPortalUrl")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
        {
            target.billing_portal_url = Some(url.to_owned());
        }
    }
    if let Some(snapshot) = raw
        .get("localBudget")
        .or_else(|| raw.get("snapshot"))
        .filter(|v| v.is_object())
    {
        if let Some(spend) = snapshot
            .get("estimatedSpendUsd")
            .or_else(|| snapshot.get("spendUsd"))
            .and_then(|v| {
                v.as_str()
                    .map(str::to_owned)
                    .or_else(|| v.as_f64().map(|f| format!("{f:.2}")))
            })
        {
            target.estimated_spend_usd = Some(spend);
        }
        if let Some(pct) = snapshot
            .get("percentUsed")
            .and_then(|v| v.as_u64().or_else(|| v.as_f64().map(|f| f.round() as u64)))
        {
            target.budget_percent_used = Some(pct.min(100) as u8);
        }
        if let Some(cur) = snapshot
            .get("currency")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
        {
            target.budget_currency = cur.to_owned();
        }
    }
    if usd {
        target.budget_currency = "USD".into();
    }
}

/// Hydrates [`FullSettingsState`] from raw `settings.get` + optional `vault.global_rules.get`.
pub fn apply_settings_json(
    target: &mut FullSettingsState,
    settings_val: Option<&Value>,
    global_rules_val: Option<&Value>,
) {
    if let Some(raw) = settings_val {
        if let Some(text) = raw["systemInstructions"].as_str() {
            target.system_instructions = text.into();
        }
        if let Some(loc) = raw
            .get("locale")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
        {
            target.locale = loc.to_owned();
        }
        if let Some(rl) = raw
            .get("replyLanguage")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
        {
            target.reply_language = rl.to_owned();
        }
        if let Some(app) = raw.get("appearance") {
            if let Some(mode) = app.get("mode").and_then(Value::as_str) {
                target.appearance_mode = match mode.trim().to_ascii_lowercase().as_str() {
                    "light" => SettingsAppearanceMode::Light,
                    "dark" => SettingsAppearanceMode::Dark,
                    _ => SettingsAppearanceMode::System,
                };
            }
            if let Some(style) = app.get("chatAmbientStyle").and_then(Value::as_str) {
                target.chat_ambient_style = crate::ui::ambient::STYLES
                    .iter()
                    .position(|s| *s == style)
                    .unwrap_or_default();
            }
            if let Some(flow) = app.get("chatAmbientFlow").and_then(Value::as_bool) {
                target.chat_ambient_flow = flow;
            }
            if let Some(op) = app.get("glassOpacity").and_then(Value::as_i64) {
                target.glass_opacity = op.clamp(40, 100) as u8;
            }
            if let Some(fs) = app.get("bodyFontSize").and_then(Value::as_i64) {
                target.body_font_size = (fs as i32).clamp(12, 20);
            }
            if let Some(cfs) = app.get("codeFontSize").and_then(Value::as_i64) {
                target.code_font_size = (cfs as i32).clamp(11, 18);
            }
            if let Some(ds) = app.get("diffStyle").and_then(Value::as_str) {
                target.diff_style = AppearanceDiffStyle::from_api_str(ds);
            }
        }
        if let Some(git) = raw.get("git") {
            if let Some(base) = git
                .get("defaultWorktreeBase")
                .or_else(|| git.get("defaultBaseBranch"))
                .and_then(Value::as_str)
            {
                target.default_worktree_base = base.to_owned();
            }
            if let Some(prefix) = git.get("branchPrefix").and_then(Value::as_str) {
                target.git_branch_prefix = prefix.to_owned();
            }
        }
        if let Some(keys) = raw.get("shortcuts").and_then(Value::as_object) {
            for binding in &mut target.shortcuts {
                if let Some(key) = keys.get(&binding.id).and_then(Value::as_str) {
                    binding.accelerator = key.into();
                }
            }
        }
        if let Some(key) = raw["emergencyStopHotkey"].as_str()
            && let Some(binding) = target
                .shortcuts
                .iter_mut()
                .find(|b| b.id == "computer_use_emergency_stop")
        {
            binding.accelerator = key.into();
        }
        if let Some(mem) = raw.get("memory") {
            if let Some(auto) = mem
                .get("autoCurate")
                .or_else(|| mem.get("autoOrganize"))
                .and_then(Value::as_bool)
            {
                target.memory_auto_organize = auto;
            }
            if let Some(pref) = mem
                .get("learnPreferences")
                .or_else(|| mem.get("preferenceLearning"))
                .and_then(Value::as_bool)
            {
                target.memory_preference_learning = pref;
            }
            if let Some(dir) = mem.get("markdownDir").and_then(Value::as_str) {
                target.memory_markdown_dir = dir.to_owned();
            }
        }
        if let Some(ch) = raw
            .get("updateChannel")
            .or_else(|| raw.get("updates").and_then(|u| u.get("channel")))
            .and_then(Value::as_str)
        {
            target.update_channel = UpdateChannelPreference::from_api_str(ch);
        }
    }
    if let Some(rules) = global_rules_val {
        // Vault rule text must never be promoted to system instructions.
        if let Some(rev) = rules.get("revision").and_then(Value::as_str) {
            target.global_rules_revision = rev.to_owned();
        }
    }
}

/// Decodes `runtime.instances.list` + `runtime.manifests.list` + `runtime.instances.probe` +
/// `runtime.pool.status` into [`RuntimeDirectoryState`].
pub fn decode_runtime_directory(
    instances_val: Option<&Value>,
    manifests_val: Option<&Value>,
    probes_val: Option<&Value>,
    pool_val: Option<&Value>,
) -> RuntimeDirectoryState {
    let mut state = RuntimeDirectoryState::default();
    let mut manifest_map: std::collections::HashMap<String, &Value> =
        std::collections::HashMap::new();
    if let Some(man_root) = manifests_val {
        let arr = man_root
            .as_array()
            .or_else(|| man_root.get("manifests").and_then(Value::as_array))
            .or_else(|| man_root.get("items").and_then(Value::as_array));
        if let Some(items) = arr {
            for m in items {
                if let Some(id) = m
                    .get("id")
                    .or_else(|| m.get("manifestId"))
                    .and_then(Value::as_str)
                {
                    if id != "peer"
                        && let Some(label) = m["displayName"].as_str()
                    {
                        let spec = &m["managedInstall"];
                        let clean = |v: &Value| {
                            v.as_str()
                                .filter(|v| {
                                    !v.is_empty() && v.len() < 512 && !v.contains(char::is_control)
                                })
                                .map(str::to_owned)
                        };
                        state.guides.insert(
                            id.into(),
                            InstallGuide {
                                description: clean(&m["shortDescription"]),
                                login_hint: clean(&m["discovery"]["loginHint"]),
                                executable: clean(&m["discovery"]["binaryNames"][0]),
                                command: clean(&spec["manualCommand"]),
                                website: clean(&spec["website"]).filter(|v| {
                                    reqwest::Url::parse(v).is_ok_and(|url| {
                                        url.scheme() == "https"
                                            && url.has_host()
                                            && url.username().is_empty()
                                            && url.password().is_none()
                                    })
                                }),
                                hint: m["discovery"]["installHint"]
                                    .as_str()
                                    .filter(|s| {
                                        !s.is_empty()
                                            && s.len() < 512
                                            && s.lines().all(|line| {
                                                !line.is_empty() && !line.contains(char::is_control)
                                            })
                                    })
                                    .map(str::to_owned),
                            },
                        );
                        state
                            .manifests
                            .push((id.into(), label.into(), spec["supported"] == true));
                    }
                    manifest_map.insert(id.to_owned(), m);
                }
            }
        }
    }

    let probes = probes_val
        .filter(|v| super::runtime::probe_current(instances_val, v))
        .map(|v| {
            v.as_array()
                .or_else(|| v["probes"].as_array())
                .map(Vec::as_slice)
                .unwrap_or_else(|| std::slice::from_ref(v))
        })
        .unwrap_or_default();
    if let Some(inst_root) = instances_val {
        state.revision = inst_root
            .get("revision")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        state.default_instance_id = inst_root
            .get("defaultInstanceId")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        state.configured = inst_root["instances"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        let mut all_items: Vec<&Value> = Vec::new();
        for key in ["instances", "discoveredInstances"] {
            if let Some(arr) = inst_root.get(key).and_then(Value::as_array) {
                all_items.extend(arr.iter());
            }
        }
        for item in all_items {
            let Some(kind) = crate::rpc::runtime::instance_kind(item, manifests_val) else {
                continue;
            };
            let instance_id = item
                .get("instanceId")
                .and_then(Value::as_str)
                .unwrap_or(kind)
                .to_owned();
            if state.entries.iter().any(|e| e.instance_id == instance_id) {
                continue;
            }
            let acp_product_id = item
                .get("acpProductId")
                .or_else(|| item.get("manifestId"))
                .and_then(Value::as_str)
                .map(str::to_owned);
            let manifest = acp_product_id
                .as_deref()
                .and_then(|mid| manifest_map.get(mid).copied());
            let probe = probes.iter().find(|p| {
                super::runtime::probe_matches(p, &instance_id, kind, acp_product_id.as_deref())
                    && (p["instanceId"].is_string()
                        || ["instances", "discoveredInstances"]
                            .iter()
                            .filter_map(|key| inst_root[key].as_array())
                            .flatten()
                            .filter(|e| {
                                super::runtime::probe_matches(
                                    p,
                                    e["instanceId"].as_str().unwrap_or_default(),
                                    super::runtime::instance_kind(e, manifests_val)
                                        .unwrap_or_default(),
                                    e["manifestId"].as_str(),
                                )
                            })
                            .count()
                            == 1)
            });
            let display_name = item
                .get("displayName")
                .or_else(|| item.get("name"))
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
                .map(str::to_owned)
                .or_else(|| {
                    manifest
                        .and_then(|m| m.get("displayName").or_else(|| m.get("name")))
                        .and_then(Value::as_str)
                        .map(str::to_owned)
                })
                .unwrap_or_else(|| {
                    crate::ui::icons::runtime_brand_label(acp_product_id.as_deref().unwrap_or(kind))
                });
            let is_builtin = kind.eq_ignore_ascii_case("peer")
                || item
                    .get("builtin")
                    .or_else(|| item.get("builtIn"))
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
            let facts = probe.unwrap_or(&Value::Null);
            let admitted = if is_builtin {
                facts["admitted"].as_bool().unwrap_or(true)
            } else {
                super::runtime::selectable_probe(facts)
            };
            let is_default = (!state.default_instance_id.is_empty()
                && state.default_instance_id == instance_id)
                || (state.default_instance_id.is_empty() && is_builtin);
            // Core exposes symbolic diagnostics, never raw process output. Only
            // project bounded identifiers, including the exact failure stage.
            let diagnostic = probe.and_then(|p| {
                let mut parts = Vec::new();
                for v in [
                    &p["stage"],
                    &p["diagnosticCode"],
                    &p["diagnostic"],
                    &p["admissionCode"],
                ]
                .into_iter()
                .chain(
                    p["admissionBlockers"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .map(|b| &b["code"]),
                ) {
                    if let Some(code) = v.as_str().filter(|v| {
                        !v.is_empty()
                            && v.len() <= 96
                            && v.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_')
                    }) && !parts.contains(&code)
                    {
                        parts.push(code)
                    }
                }
                (!parts.is_empty()).then(|| parts.join(" · "))
            });
            let models: Vec<String> = probe
                .and_then(|p| {
                    p["routingModels"]
                        .as_array()
                        .filter(|a| !a.is_empty())
                        .or_else(|| p["capabilities"]["models"].as_array())
                })
                .map(|arr| {
                    arr.iter()
                        .filter_map(|m| {
                            m.get("label")
                                .or_else(|| m.get("displayName"))
                                .or_else(|| m.get("id"))
                                .or_else(|| m.get("modelId"))
                                .or(Some(m))
                                .and_then(Value::as_str)
                                .filter(|s| !crate::rpc::runtime::looks_like_uuid(s))
                                .map(str::to_owned)
                        })
                        .collect()
                })
                .unwrap_or_default();
            let probe_state = if is_builtin && admitted {
                "ready"
            } else if !state
                .configured
                .iter()
                .any(|r| r["instanceId"] == instance_id)
            {
                "unconfigured"
            } else {
                facts["state"].as_str().unwrap_or("unprobed")
            };
            let status = match probe_state {
                "ready" if admitted => "已就绪",
                "connected" if admitted => "已连接",
                "auth_required" => "需登录",
                "uninstalled" => "未安装",
                "unconfigured" => "待启用",
                "unprobed" => "待检测",
                "error" => "异常",
                _ => "未就绪",
            };
            let mut raw_efforts: Vec<String> = probe
                .and_then(|p| p.get("capabilities"))
                .and_then(|c| c.get("efforts"))
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(Value::as_str)
                        .map(str::to_owned)
                        .collect()
                })
                .unwrap_or_default();
            if let Some(rows) = probe.and_then(|p| p["routingModels"].as_array()) {
                raw_efforts.extend(
                    rows.iter()
                        .filter_map(|m| m["reasoningEffortLevels"].as_array())
                        .flatten()
                        .filter_map(Value::as_str)
                        .map(str::to_owned),
                );
            }
            state.entries.push(RuntimeDirectoryEntry {
                account_status: match facts["authState"].as_str() {
                    Some("authenticated") => "authenticated",
                    Some("auth_required") => "auth_required",
                    _ => "unknown",
                }
                .into(),
                status_diagnostic: facts["statusDiagnostic"]
                    .as_str()
                    .filter(|v| {
                        v.len() <= 96 && v.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
                    })
                    .map(str::to_owned),
                companion_version: facts["companionVersion"].as_str().map(str::to_owned),
                command_preview: None,
                instance_id,
                kind: kind.to_owned(),
                acp_product_id,
                display_name,
                version_label: probe
                    .and_then(|p| p.get("version").and_then(Value::as_str))
                    .or_else(|| item.get("version").and_then(Value::as_str))
                    .unwrap_or_default()
                    .to_owned(),
                protocol_label: if kind.eq_ignore_ascii_case("peer") {
                    "Peer Core".to_owned()
                } else if kind.eq_ignore_ascii_case("acp") {
                    "ACP 协议".to_owned()
                } else {
                    "外部执行引擎".to_owned()
                },
                status_label: status.into(),
                probe_state: probe_state.into(),
                resolved_path: facts["resolvedPath"].as_str().map(str::to_owned),
                catalog_unverified: facts["catalogSource"] == "cli_reported_unverified",
                admitted,
                is_builtin,
                is_default,
                auth_mode_label: if is_builtin {
                    "使用已配置的模型提供商".to_owned()
                } else if probe_state == "connected" && admitted {
                    "ACP 外部鉴权 · 握手已通过".to_owned()
                } else {
                    "使用引擎账号".to_owned()
                },
                binary_path: probe
                    .and_then(|p| p.get("displayPath"))
                    .filter(|v| v.is_string())
                    .or_else(|| item.get("binaryPath"))
                    .or_else(|| item.get("command"))
                    .or_else(|| facts.get("installationPath"))
                    .and_then(Value::as_str)
                    .map(str::to_owned),
                effective_config: probe.and_then(|v| {
                    Some((
                        v["effectiveConfigDir"].as_str()?.to_owned(),
                        v["configDirSource"].as_str()?.to_owned(),
                    ))
                }),
                config_dir: item
                    .get("configDir")
                    .and_then(Value::as_str)
                    .map(str::to_owned),
                idle_release_minutes: item
                    .get("idleReleaseMinutes")
                    .and_then(Value::as_u64)
                    .unwrap_or_default() as u32,
                managed_install_supported: manifest
                    .is_some_and(|m| m["managedInstall"]["supported"] == true),
                cli_missing: !admitted
                    && !is_builtin
                    && probe.is_some_and(|p| {
                        p["state"] == "uninstalled" || p["admissionCode"] == "runtime_not_installed"
                    }),
                diagnostic,
                models,
                efforts: crate::rpc::runtime::normalize_and_dedup_efforts(&raw_efforts),
            });
        }
    }

    state.entries.sort_by_key(|e| !e.is_builtin);
    if let Some(slots) = pool_val.and_then(|p| p["slots"].as_array()) {
        state.active_pool_processes = slots.iter().filter(|s| s["state"] == "busy").count();
        state.idle_pool_processes = slots.iter().filter(|s| s["state"] == "idle").count();
    } else if let Some(pool) = pool_val {
        state.active_pool_processes = pool
            .get("activeCount")
            .or_else(|| pool.get("active"))
            .and_then(Value::as_u64)
            .unwrap_or(0) as usize;
        state.idle_pool_processes = pool
            .get("idleCount")
            .or_else(|| pool.get("idle"))
            .and_then(Value::as_u64)
            .unwrap_or(0) as usize;
    }
    state
}

/// Decodes `model_routing.get` response into [`ModelRoutingState`], resolving provider UUIDs
/// into human-readable bindings while keeping exact `kind` / `model` / `effort` fields.
pub fn decode_model_routing(raw: &Value, existing: &ModelRoutingState) -> ModelRoutingState {
    let config = raw
        .get("routing")
        .or_else(|| raw.get("config"))
        .unwrap_or(raw);
    let mut out = existing.clone();

    let parse_target = |v: &Value| -> Option<RuntimeBinding> {
        if let Some(obj) = v
            .get("primaryTarget")
            .or_else(|| v.get("target"))
            .and_then(Value::as_object)
        {
            let runtime = obj.get("runtimeId").and_then(Value::as_str);
            let engine = raw["runtimes"].as_array().and_then(|rows| {
                rows.iter()
                    .find(|row| row["instanceId"].as_str() == runtime)
            });
            let kind = obj
                .get("kind")
                .or_else(|| engine.and_then(|r| r.get("kind")))
                .and_then(Value::as_str)
                .unwrap_or("peer")
                .to_owned();
            let model = obj
                .get("providerId")
                .or_else(|| obj.get("model"))
                .or_else(|| obj.get("modelId"))
                .and_then(Value::as_str)
                .map(str::to_owned);
            let instance_id = obj
                .get("instanceId")
                .or_else(|| obj.get("runtimeId").filter(|v| *v != "local:peer"))
                .and_then(Value::as_str)
                .map(str::to_owned);
            let effort = obj
                .get("effort")
                .or_else(|| obj.get("reasoningEffort"))
                .and_then(Value::as_str)
                .map(str::to_owned);
            return Some(RuntimeBinding {
                fast_mode: obj
                    .get("fastMode")
                    .or_else(|| v.get("fastMode"))
                    .and_then(Value::as_bool),
                kind,
                instance_id,
                model,
                effort,
                acp_product_id: None,
            });
        }
        if let Some(primary_id) = v
            .get("primary")
            .or_else(|| v.get("modelProviderId"))
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
        {
            return Some(RuntimeBinding {
                fast_mode: None,
                kind: "peer".to_owned(),
                instance_id: None,
                model: Some(primary_id.to_owned()),
                effort: None,
                acp_product_id: None,
            });
        }
        None
    };

    let defaults = config
        .get("newBotDefaults")
        .unwrap_or(&config["tiers"]["fast"]);
    out.primary = parse_target(defaults).unwrap_or_default();
    out.fallback = defaults
        .pointer("/fallbackTargets/0")
        .and_then(|t| parse_target(&serde_json::json!({"target":t})))
        .or_else(|| {
            defaults
                .pointer("/fallbacks/0")
                .and_then(|v| parse_target(&serde_json::json!({"primary":v})))
        });
    if let Some(roles_obj) = config.get("roles").and_then(Value::as_object) {
        let tier_map = config.get("tiers").and_then(Value::as_object);
        if raw.get("routing").is_some() {
            out.roles = [
                ("project_agent", "项目助手", "Project agent"),
                ("session_worker", "会话执行", "Session worker"),
                ("explorer", "探索", "Explorer"),
                ("verifier", "核验", "Verifier"),
                ("visual_verifier", "视觉核验", "Visual verifier"),
                ("memory_curator", "记忆整理", "Memory curator"),
                ("objective_probe", "目标检查", "Objective probe"),
                ("compactor", "上下文压缩", "Compactor"),
            ]
            .into_iter()
            .filter(|(id, _, _)| roles_obj.contains_key(*id))
            .map(|(id, zh, en)| {
                let (description_zh, description_en) = match roles_obj[id]["tier"].as_str() {
                    Some("fast") => ("快速", "Fast"),
                    Some("strong") => ("高性能", "Strong"),
                    Some("vision") => ("视觉", "Vision"),
                    Some("economy") => ("经济", "Economy"),
                    _ if roles_obj[id]["mode"] == "fixed" => ("指定模型", "Fixed model"),
                    _ => ("自动选择", "Automatic"),
                };
                ModelRoutingRoleEntry {
                    role_id: id.into(),
                    label_zh: zh.into(),
                    label_en: en.into(),
                    description_zh: description_zh.into(),
                    description_en: description_en.into(),
                    ..Default::default()
                }
            })
            .collect();
        }
        for entry in &mut out.roles {
            let role_val = roles_obj
                .get(&entry.role_id)
                .or_else(|| match entry.role_id.as_str() {
                    "planner" => roles_obj
                        .get("orchestrator")
                        .or_else(|| roles_obj.get("planning")),
                    "coder" => roles_obj
                        .get("worker")
                        .or_else(|| roles_obj.get("implementation")),
                    "reviewer" => roles_obj
                        .get("verifier")
                        .or_else(|| roles_obj.get("review")),
                    "vision" => roles_obj.get("vision"),
                    _ => None,
                });
            if let Some(rv) = role_val {
                if let Some(b) = parse_target(rv) {
                    entry.binding = b;
                } else if let Some(tier_name) = rv.get("tier").and_then(Value::as_str)
                    && let Some(tier_val) = tier_map.and_then(|tm| tm.get(tier_name))
                    && let Some(b) = parse_target(tier_val)
                {
                    entry.binding = b;
                }
            }
        }
    }
    out
}

/// Decodes `vault.rules.list` / `vault.summary` / `computerUse.policy.get` / `sandbox.hooks.list`
/// into [`SecurityCenterState`].
pub fn decode_security_center_extras(
    target: &mut SecurityCenterState,
    rules_val: Option<&Value>,
    hooks_val: Option<&Value>,
    computer_use_val: Option<&Value>,
) {
    if let Some(rv) = rules_val {
        let arr = rv
            .as_array()
            .or_else(|| rv.get("rules").and_then(Value::as_array))
            .or_else(|| rv.get("items").and_then(Value::as_array));
        if let Some(items) = arr {
            target.approval_rules = items
                .iter()
                .filter_map(|r| {
                    let rule_id = r
                        .get("ruleId")
                        .or_else(|| r.get("id"))
                        .and_then(Value::as_str)?
                        .to_owned();
                    Some(VaultApprovalRuleItem {
                        rule_id,
                        scope_label: r
                            .get("scope")
                            .or_else(|| r.get("scopeLabel"))
                            .and_then(Value::as_str)
                            .unwrap_or("global")
                            .to_owned(),
                        capability: r
                            .get("capability")
                            .or_else(|| r.get("toolName"))
                            .or_else(|| r.get("pattern"))
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_owned(),
                        decision: r
                            .get("decision")
                            .or_else(|| r.get("effect"))
                            .and_then(Value::as_str)
                            .unwrap_or("allow")
                            .to_owned(),
                        workspace_id: r
                            .get("workspaceId")
                            .or_else(|| r["botScope"].get("botId"))
                            .and_then(Value::as_str)
                            .map(str::to_owned),
                        created_at: r
                            .get("createdAt")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_owned(),
                        revision: r.get("revision").and_then(Value::as_u64).unwrap_or(0),
                    })
                })
                .collect();
        }
    }

    if let Some(hv) = hooks_val {
        let mut hooks = Vec::new();
        if let Some(layers) = hv.get("layers").and_then(Value::as_array) {
            for layer in layers {
                if let Some(rules) = layer.get("rules").and_then(Value::as_array) {
                    for rule in rules {
                        if let Some(id) = rule.get("id").and_then(Value::as_str) {
                            hooks.push(id.to_owned());
                        }
                    }
                }
            }
        }
        if hv["layers"].is_array() {
            target.sandbox_hooks = hooks;
        }
    }

    if let Some(cu) = computer_use_val {
        if let Some(rev) = cu.get("revision").and_then(Value::as_u64) {
            target.computer_use_revision = rev;
        }
        let policy = cu.get("policy").unwrap_or(cu);
        if policy.is_object() {
            target.computer_use_policy_raw = Some(policy.clone());
            if let Some(enabled) = policy.get("enabled").and_then(Value::as_bool) {
                target.computer_use_enabled = enabled;
            }
            if let Some(hk) = policy
                .get("emergencyStopHotkey")
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
            {
                target.emergency_stop_hotkey = hk.to_owned();
            }
        }
    }
}

/// Decodes `remoteAccess.status` + `remoteAccess.listDevices` into [`RemoteAccessState`].
pub fn decode_remote_access_state(
    status: Option<&Value>,
    devices: Option<&Value>,
) -> RemoteAccessState {
    let mut out = RemoteAccessState::default();
    if let Some(st) = status {
        out.enabled = st.get("enabled").and_then(Value::as_bool).unwrap_or(false);
        out.listening = st
            .get("listening")
            .or_else(|| st.get("lanListening"))
            .and_then(Value::as_bool)
            .unwrap_or_else(|| st["lanListener"].is_string() || st["directListener"].is_string());
        out.host_id = st
            .get("hostId")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        out.revision = st.get("revision").and_then(Value::as_u64).unwrap_or(0);
        out.lan_discovery_enabled = st
            .get("lanDiscoveryEnabled")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        out.relay_url = st
            .get("relayUrl")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        out.relay_enabled = !out.relay_url.trim().is_empty();
        out.routes_ready = st["relayRoutesReady"].as_u64().unwrap_or_default();
        out.cleanup_pending = st["relayCleanupPending"].as_u64().unwrap_or_default();
    }
    if let Some(dv) = devices
        && let Some(arr) = dv.get("devices").and_then(Value::as_array)
    {
        out.devices = arr
            .iter()
            .filter_map(|d| {
                let device_id = d.get("deviceId").and_then(Value::as_str)?.to_owned();
                let last_seen = d
                    .get("lastSeenAt")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
                    .or_else(|| {
                        d.get("lastActiveAtMs")
                            .and_then(Value::as_u64)
                            .filter(|&ms| ms > 0)
                            .map(|_| "最近活跃".to_owned())
                    })
                    .unwrap_or_else(|| "暂无活动".to_owned());
                Some(RemotePairedDevice {
                    device_id,
                    name: d
                        .get("deviceName")
                        .or_else(|| d.get("name"))
                        .and_then(Value::as_str)
                        .unwrap_or("Mobile Device")
                        .to_owned(),
                    platform: d
                        .get("platform")
                        .and_then(Value::as_str)
                        .unwrap_or("移动设备")
                        .to_owned(),
                    last_seen,
                    transport: d
                        .get("channel")
                        .or_else(|| d.get("transport"))
                        .and_then(Value::as_str)
                        .unwrap_or("LAN")
                        .to_owned(),
                })
            })
            .collect();
    }
    out
}

/// Decodes `sandbox.status` response JSON into platform sandbox fields (handles nested `probe`).
pub fn decode_sandbox_status(raw: &Value, target: &mut SecurityCenterState) {
    let probe = raw.get("probe").filter(|v| v.is_object()).unwrap_or(raw);
    if let Some(platform) = raw
        .get("platform")
        .or_else(|| probe.get("platform"))
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
    {
        target.sandbox_platform = platform.to_owned();
    }
    if let Some(backend) = probe
        .get("backend")
        .or_else(|| probe.get("engine"))
        .or_else(|| raw.get("backend"))
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
    {
        target.sandbox_backend = backend.to_owned();
    }
    target.sandbox_enforced = if raw["ok"] == false || probe["ok"] == false {
        None
    } else {
        probe
            .get("enforced")
            .or_else(|| raw.get("enforced"))
            .and_then(Value::as_bool)
            .or_else(|| match probe["availability"].as_str() {
                Some("enforced") => Some(true),
                Some("degraded" | "unavailable") => Some(false),
                _ if probe["availability"]["partial_or_unavailable"].is_object()
                    || probe["availability"]["unavailable"].is_object()
                    || probe["available"] == false =>
                {
                    Some(false)
                }
                _ => None,
            })
    };
    target.sandbox_summary.clear();
    if target.sandbox_enforced.is_none() {
        target.sandbox_backend.clear();
        return;
    }
    if let Some(summary) = probe
        .get("summary")
        .or_else(|| probe.get("reason"))
        .or_else(|| raw.get("summary"))
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
    {
        target.sandbox_summary = summary.to_owned();
    }
}

#[test]
fn ambient_roundtrip() {
    let mut s = FullSettingsState::default();
    assert_eq!((s.chat_ambient_style, s.chat_ambient_flow), (0, true));
    for (i, key) in crate::ui::ambient::STYLES.iter().enumerate() {
        apply_settings_json(
            &mut s,
            Some(
                &serde_json::json!({"appearance":{"chatAmbientStyle":key,"chatAmbientFlow":false}}),
            ),
            None,
        );
        assert_eq!((s.chat_ambient_style, s.chat_ambient_flow), (i, false));
    }
}

#[test]
fn enforcement_needs_explicit_evidence() {
    let mut s = SecurityCenterState::default();
    assert_eq!(s.sandbox_enforced, None);
    for (v, e) in [
        (serde_json::json!({"enforced":true}), Some(true)),
        (serde_json::json!({"available":true}), None),
        (
            serde_json::json!({"probe":{"available":true,"enforced":false}}),
            Some(false),
        ),
        (Value::Null, None),
    ] {
        decode_sandbox_status(&v, &mut s);
        assert_eq!(s.sandbox_enforced, e);
    }
}

#[test]
fn connected_requires_explicit_core_state() {
    let mut v = serde_json::json!({"state":"connected","configured":true,"kind":"acp","authState":"unknown","protocolState":"passed","installState":"installed","admitted":true});
    assert!(super::runtime::selectable_probe(&v));
    for state in [
        "error",
        "auth_required",
        "uninstalled",
        "ready",
        "unconfigured",
    ] {
        v["state"] = state.into();
        assert!(!super::runtime::selectable_probe(&v));
    }
}

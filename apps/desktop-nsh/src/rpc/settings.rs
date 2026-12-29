//! Typed Wave 4 settings, execution engine directory, LLM providers, OAuth prompt
//! loop, model routing, Vault security, OS sandbox, Computer Use, ADR 155 mobile
//! remote access, ADR 61 updates, redacted diagnostics, Bot memory, and global search
//! data models & decoders aligned 1:1 with `crates/peer-core-rpc`.

#![forbid(unsafe_code)]

use peer_contract::responses::*;
use peer_core_rpc::OAuthPromptEvent;
use serde::{Deserialize, Serialize};
use serde_json::json;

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
    /// Only populated by controls on the active draft. Never hydrated from JSON.
    pub modified: std::collections::BTreeSet<String>,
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
    /// `None` = unset (legacy upgrade or fresh install); `Some(true)` = completed; `Some(false)` = pending.
    pub onboarding_completed: Option<bool>,
    /// Whether to synchronize external CLI subscription quotas (5h / weekly). Defaults to `true`.
    pub sync_runtime_quotas: bool,
}

impl Default for FullSettingsState {
    fn default() -> Self {
        Self {
            modified: Default::default(),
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
            onboarding_completed: None,
            sync_runtime_quotas: true,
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
    pub configured: Vec<peer_contract::wire::Instance>,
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
        "recovery_required" => {
            if zh {
                "登录状态待核对"
            } else {
                "Check sign-in"
            }
        }
        "unavailable" => {
            if zh {
                "暂时无法读取登录状态"
            } else {
                "Sign-in status unavailable"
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
    Confirming,
    CheckRequired,
    Completed,
    Cancelled,
    Failed,
}

impl OAuthSessionState {
    pub(crate) fn for_channel(&self, p: &LlmProviderRecord) -> bool {
        self.domain == "llm"
            && !self.provider_or_server_id.is_empty()
            && (self.provider_or_server_id == p.group_id
                || self.provider_or_server_id == p.id
                || p.model_entries
                    .iter()
                    .any(|entry| entry.id == self.provider_or_server_id))
    }

    pub(crate) fn pending(&self) -> bool {
        matches!(
            self.status,
            OAuthSessionPhase::AwaitingAuthorization
                | OAuthSessionPhase::SubmittingCode
                | OAuthSessionPhase::Confirming
        )
    }

    /// Only Core events or an acknowledged cancellation can consume a prompt.
    /// Never retain browser credentials in a receipt or let a late cancel win.
    pub(crate) fn settle_subscription(&mut self, error: Option<&str>, zh: bool) {
        if self.domain != "llm" || !self.pending() {
            return;
        }
        self.clear_prompt();
        self.status = match error {
            None => OAuthSessionPhase::Completed,
            Some("CANCELLED" | "model_oauth_denied" | "grok_oauth_access_denied") => {
                OAuthSessionPhase::Cancelled
            }
            Some("model_oauth_commit_unknown") => OAuthSessionPhase::CheckRequired,
            Some(_) => OAuthSessionPhase::Failed,
        };
        self.message = error.map(|code| {
            let copy = Self::safe_failure(code);
            copy.split_once(" / ")
                .map_or(copy, |(cn, en)| if zh { cn } else { en })
                .to_owned()
        });
    }

    pub(crate) fn clear_prompt(&mut self) {
        self.authorization_url.clear();
        self.user_code = None;
        self.expires_at = None;
    }

    /// Display only known public outcomes. Never surface a raw callback, URL or RPC error.
    pub(crate) fn safe_failure(code: &str) -> &'static str {
        match code {
            "OAUTH_IN_PROGRESS" => {
                "已有登录在进行，请先完成或取消。 / Finish or cancel the current sign-in first."
            }
            "model_oauth_account_changed" => {
                "登录账号与原账号不符，已停止。 / Sign-in stopped. Use the original account."
            }
            "model_oauth_account_required" | "model_oauth_binding_changed" => {
                "无法核对原账号，已停止登录。 / Sign-in stopped. The original account could not be verified."
            }
            "model_oauth_timeout" | "grok_device_code_expired" => {
                "登录已超时，请重新启动授权。 / Sign-in timed out. Start again."
            }
            "model_oauth_denied" | "grok_oauth_access_denied" | "CANCELLED" => "登录已取消。 / Sign-in cancelled.",
            "model_oauth_commit_unknown" => {
                "登录结果待核对，请刷新状态。 / Refresh to check the sign-in result."
            }
            "model_oauth_callback_unavailable" => {
                "本机登录回调暂不可用，请检查是否有其他登录在进行。 / The local sign-in callback is unavailable. Check for another active sign-in."
            }
            "MODEL_TARGET_CHANGED"
            | "model_oauth_admission_changed"
            | "model_configuration_changed"
            | "model_credential_changed"
            | "model_oauth_conflict" => {
                "渠道或登录状态已变化，请刷新后核对。 / The provider or account changed. Refresh and check again."
            }
            _ => {
                "未能完成订阅登录，请刷新状态并核对原账号。 / Refresh and check the original subscription account."
            }
        }
    }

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
    pub computer_use_policy: Option<peer_contract::params::DevicePolicy>,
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
            computer_use_policy: None,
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
pub fn decode_providers_list(rows: &[Provider]) -> Vec<LlmProviderRecord> {
    let mut order = Vec::new();
    let mut groups = std::collections::HashMap::<&str, Vec<&Provider>>::new();
    for p in rows {
        let key = p
            .group_id
            .as_deref()
            .filter(|s| !s.is_empty())
            .unwrap_or(&p.id);
        let group = groups.entry(key).or_default();
        if group.is_empty() {
            order.push(key)
        }
        group.push(p);
    }
    order
        .into_iter()
        .map(|key| {
            let rows = &groups[key];
            let head = rows[0];
            let auth_method = head.auth_method.clone().unwrap_or_else(|| "api_key".into());
            let supports_oauth = auth_method.contains("oauth");
            let oauth_flow = if auth_method.contains("grok") || auth_method.contains("device") {
                Some("device_code".into())
            } else {
                supports_oauth.then(|| "pkce".into())
            };
            let oauth_status = rows.iter().find_map(|p| match p.oauth_status.as_ref()? {
                LoginStatus::Other(_) => None,
                LoginStatus::Name(v) | LoginStatus::Info { status: v, .. } => Some(v.clone()),
            });
            let api_key_configured = rows.iter().any(|p| p.api_key_configured == Some(true));
            let api_key_masked = rows
                .iter()
                .filter_map(|p| p.api_key_masked.as_deref())
                .find(|m| !m.is_empty())
                .unwrap_or(if api_key_configured {
                    "sk-••••••••••••"
                } else {
                    ""
                })
                .to_string();
            let connected = if supports_oauth {
                oauth_status.as_deref() == Some("connected")
            } else {
                rows.iter().any(|p| {
                    p.connection_state.as_deref() == Some("ready")
                        || p.enabled.unwrap_or(api_key_configured)
                })
            };
            let mut entries = Vec::new();
            for p in rows {
                if let Some(model) = p.model.as_ref().filter(|m| !m.trim().is_empty()) {
                    entries.push(LlmChannelModelEntry {
                        id: p.id.clone(),
                        model: model.clone(),
                        label: p
                            .model_label
                            .clone()
                            .filter(|s| !s.is_empty())
                            .unwrap_or_else(|| model.clone()),
                        enabled: p.enabled.unwrap_or(true),
                        is_default: p.is_default.unwrap_or(false),
                        context_window: p.context_window,
                        supports_vision: p.supports_vision.unwrap_or(false),
                        supports_reasoning: p.supports_reasoning.unwrap_or(false),
                        reasoning_efforts: super::runtime::provider_efforts(p).to_vec(),
                        connection_state: p.connection_state.clone(),
                        last_diagnostic: p.last_diagnostic.as_ref().and_then(connection_summary),
                    });
                } else {
                    for m in p.models.iter().flatten() {
                        entries.push(LlmChannelModelEntry {
                            id: m.id.clone(),
                            model: m.model.clone().unwrap_or_else(|| m.id.clone()),
                            label: m
                                .label
                                .clone()
                                .or_else(|| m.name.clone())
                                .unwrap_or_else(|| m.id.clone()),
                            enabled: true,
                            context_window: m.context_window,
                            supports_vision: m.supports_vision.unwrap_or(false),
                            supports_reasoning: m.supports_reasoning.unwrap_or(false),
                            reasoning_efforts: m
                                .reasoning_effort_levels
                                .clone()
                                .unwrap_or_default(),
                            ..Default::default()
                        })
                    }
                }
            }
            let channel_id = head
                .channel_id
                .clone()
                .or_else(|| head.provider.clone())
                .unwrap_or_else(|| "custom".into());
            LlmProviderRecord {
                id: head.id.clone(),
                group_id: key.into(),
                name: head
                    .name
                    .clone()
                    .or_else(|| head.display_name.clone())
                    .unwrap_or_else(|| channel_id.clone()),
                channel_id,
                service_template_id: head.service_template_id.clone(),
                protocol: head
                    .wire_override
                    .clone()
                    .or_else(|| head.resolved_wire.clone())
                    .or_else(|| head.protocol.clone())
                    .or_else(|| head.provider.clone())
                    .unwrap_or_else(|| "openai_compatible".into()),
                auth_method,
                base_url: head.base_url.clone().unwrap_or_default(),
                api_key_configured,
                api_key_masked,
                is_default: rows.iter().any(|p| p.is_default == Some(true)),
                connected,
                model_count: entries
                    .len()
                    .max(head.model_count.unwrap_or_default() as usize),
                models: entries.iter().map(|m| m.model.clone()).collect(),
                model_entries: entries,
                supports_oauth,
                oauth_flow,
                oauth_status,
                last_test_summary: rows
                    .iter()
                    .find_map(|p| p.last_diagnostic.as_ref().and_then(connection_summary)),
                monthly_budget_limit: head
                    .spend_budget
                    .as_ref()
                    .and_then(|b| b.monthly_limit_usd.as_ref())
                    .map(money_to_string),
                // Channel invoice currency can differ from the local USD budget.
                budget_currency: if head
                    .spend_budget
                    .as_ref()
                    .and_then(|b| b.monthly_limit_usd.as_ref())
                    .is_some()
                {
                    "USD".to_owned()
                } else {
                    head.currency.clone().unwrap_or_else(|| "USD".into())
                },
                ..Default::default()
            }
        })
        .collect()
}

fn money_to_string(m: &peer_contract::wire::Money) -> String {
    match m {
        peer_contract::wire::Money::Other(_) => String::new(),
        peer_contract::wire::Money::Decimal(s) => s.clone(),
        peer_contract::wire::Money::Numeric(n) => n.to_string(),
    }
}

pub fn apply_channel_budget_response(target: &mut LlmProviderRecord, raw: &BudgetView) {
    target.budget_revision = raw.revision.clone();
    if let Some(config) = &raw.config {
        target.monthly_budget_limit = config.monthly_limit_usd.as_ref().map(money_to_string);
    }
    if let Some(snapshot) = &raw.local_budget {
        target.estimated_spend_usd = snapshot.estimated_spend_usd.clone();
        target.budget_percent_used = snapshot
            .percent_used
            .map(|n| n.round().clamp(0., 100.) as u8);
        target.last_calibration_note = snapshot.pricing_note.clone();
    }
}

pub fn apply_settings_json(
    target: &mut FullSettingsState,
    settings_val: Option<&UserSettings>,
    global_rules_val: Option<&peer_contract::wire::GlobalRules>,
) {
    if let Some(raw) = settings_val.cloned() {
        if let Some(text) = raw.system_instructions {
            target.system_instructions = text;
        }
        if let Some(loc) = raw.locale.filter(|s| !s.trim().is_empty()) {
            target.locale = loc;
        }
        if let Some(lang) = raw.reply_language.filter(|s| !s.trim().is_empty()) {
            target.reply_language = lang;
        }
        if let Some(app) = raw.appearance {
            let app = match app {
                AppearanceSetting::Other(_) => peer_contract::wire::Appearance {
                    mode: None,
                    glass_opacity: None,
                    body_font_size: None,
                    code_font_size: None,
                    diff_style: None,
                    chat_ambient_style: None,
                    chat_ambient_flow: None,
                },
                AppearanceSetting::Mode(mode) => peer_contract::wire::Appearance {
                    mode: Some(mode),
                    glass_opacity: None,
                    body_font_size: None,
                    code_font_size: None,
                    diff_style: None,
                    chat_ambient_style: None,
                    chat_ambient_flow: None,
                },
                AppearanceSetting::Options(options) => {
                    use peer_contract::params::AppearancePreference;
                    let text = |k: &str| match options.get(k) {
                        Some(AppearancePreference::Text(s)) => Some(s.clone()),
                        _ => None,
                    };
                    let num = |k: &str| match options.get(k) {
                        Some(AppearancePreference::Number(n)) => n.as_i64(),
                        _ => None,
                    };
                    peer_contract::wire::Appearance {
                        mode: text("mode"),
                        glass_opacity: num("glassOpacity"),
                        body_font_size: num("bodyFontSize"),
                        code_font_size: num("codeFontSize"),
                        diff_style: text("diffStyle"),
                        chat_ambient_style: text("chatAmbientStyle"),
                        chat_ambient_flow: match options.get("chatAmbientFlow") {
                            Some(AppearancePreference::Flag(b)) => Some(*b),
                            _ => None,
                        },
                    }
                }
            };
            if let Some(mode) = app.mode {
                target.appearance_mode = match mode.trim().to_ascii_lowercase().as_str() {
                    "light" => SettingsAppearanceMode::Light,
                    "dark" => SettingsAppearanceMode::Dark,
                    _ => SettingsAppearanceMode::System,
                };
            }
            if let Some(style) = app.chat_ambient_style {
                target.chat_ambient_style = crate::ui::ambient::STYLES
                    .iter()
                    .position(|s| *s == style)
                    .unwrap_or_default();
            }
            if let Some(flow) = app.chat_ambient_flow {
                target.chat_ambient_flow = flow;
            }
            if let Some(op) = app.glass_opacity {
                target.glass_opacity = op.clamp(40, 100) as u8;
            }
            if let Some(fs) = app.body_font_size {
                target.body_font_size = fs.clamp(12, 20) as i32;
            }
            if let Some(fs) = app.code_font_size {
                target.code_font_size = fs.clamp(11, 18) as i32;
            }
            if let Some(ds) = app.diff_style {
                target.diff_style = AppearanceDiffStyle::from_api_str(&ds);
            }
        }
        if let Some(git) = raw.git {
            if let Some(b) = git.default_worktree_base.or(git.default_base_branch) {
                target.default_worktree_base = b;
            }
            if let Some(p) = git.branch_prefix {
                target.git_branch_prefix = p;
            }
        }
        if let Some(keys) = raw.shortcuts {
            for binding in &mut target.shortcuts {
                if let Some(Shortcut::Key(key)) = keys.get(&binding.id) {
                    binding.accelerator = key.clone();
                }
            }
        }
        if let Some(key) = raw.emergency_stop_hotkey
            && let Some(binding) = target
                .shortcuts
                .iter_mut()
                .find(|b| b.id == "computer_use_emergency_stop")
        {
            binding.accelerator = key;
        }
        if let Some(mem) = raw.memory {
            if let Some(v) = mem
                .auto_curate
                .as_ref()
                .and_then(peer_contract::wire::LenientBool::as_bool)
                .or_else(|| {
                    mem.auto_organize
                        .as_ref()
                        .and_then(peer_contract::wire::LenientBool::as_bool)
                })
            {
                target.memory_auto_organize = v;
            }
            if let Some(v) = mem
                .learn_preferences
                .as_ref()
                .and_then(peer_contract::wire::LenientBool::as_bool)
                .or_else(|| {
                    mem.preference_learning
                        .as_ref()
                        .and_then(peer_contract::wire::LenientBool::as_bool)
                })
            {
                target.memory_preference_learning = v;
            }
            if let Some(dir) = mem.markdown_dir {
                target.memory_markdown_dir = dir;
            }
        }
        if let Some(ch) = raw
            .update_channel
            .or_else(|| raw.updates.and_then(|u| u.channel))
        {
            target.update_channel = UpdateChannelPreference::from_api_str(&ch);
        }
        if raw.onboarding_completed.is_some() {
            target.onboarding_completed = raw.onboarding_completed;
        }
        if let Some(sync_quotas) = raw.sync_runtime_quotas {
            target.sync_runtime_quotas = sync_quotas;
        }
    }
    if let Some(rules) = global_rules_val.cloned() {
        // Vault rule text must never be promoted to system instructions.
        if let Some(rev) = rules.revision {
            target.global_rules_revision = rev;
        }
    }
}

/// Decodes `runtime.instances.list` + `runtime.manifests.list` + `runtime.instances.probe` +
/// `runtime.pool.status` into [`RuntimeDirectoryState`].
pub fn decode_runtime_directory(
    instances_val: Option<&peer_contract::wire::Instances>,
    manifests_val: Option<&peer_contract::wire::ManifestCatalog>,
    probes_val: Option<&[ProbeResult]>,
    pool_val: Option<&peer_contract::runtime_manifest::RuntimePoolStatus>,
) -> RuntimeDirectoryState {
    let mut state = RuntimeDirectoryState::default();
    use super::runtime::{RuntimeDirectory, runtime_name};
    let directory = RuntimeDirectory::decode(instances_val, manifests_val);
    let probe_map: std::collections::HashMap<_, _> = probes_val
        .unwrap_or_default()
        .iter()
        .map(|p| (&p.instance_id, p))
        .collect();
    state.revision = directory.instances.revision.unwrap_or_default();
    state.default_instance_id = directory
        .instances
        .default_instance_id
        .clone()
        .unwrap_or_default();
    state.configured = directory.instances.instances.clone();
    if let Some(man_root) = manifests_val {
        let clean = |s: &str| {
            (!s.is_empty() && s.len() < 512 && !s.contains(char::is_control)).then(|| s.to_owned())
        };
        for m in &man_root.manifests {
            let id = m.id.as_str();
            if id != "peer"
                && let Some(label) = m.display_name.as_deref()
            {
                let spec = m.managed_install.as_ref().or(m.install_spec.as_ref());
                state.guides.insert(
                    id.into(),
                    InstallGuide {
                        description: m.short_description.as_deref().and_then(clean),
                        login_hint: m
                            .discovery
                            .as_ref()
                            .and_then(|d| d.login_hint.as_deref())
                            .and_then(clean),
                        executable: m
                            .discovery
                            .as_ref()
                            .and_then(|d| d.binary_names.first())
                            .map(String::as_str)
                            .and_then(clean),
                        command: spec
                            .and_then(|s| s.manual_command.as_deref())
                            .and_then(clean),
                        website: spec
                            .and_then(|s| s.website.as_deref())
                            .and_then(clean)
                            .filter(|v| {
                                reqwest::Url::parse(v).is_ok_and(|url| {
                                    url.scheme() == "https"
                                        && url.has_host()
                                        && url.username().is_empty()
                                        && url.password().is_none()
                                })
                            }),
                        hint: m
                            .discovery
                            .as_ref()
                            .and_then(|d| d.install_hint.as_deref())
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
                state.manifests.push((
                    id.into(),
                    label.into(),
                    spec.and_then(|s| s.supported) == Some(true),
                ));
            }
        }
    }
    for (item, manifest, identity) in directory.entries() {
        let kind = identity.kind.as_str();
        let instance_id = identity.instance_id.unwrap_or_else(|| kind.into());
        if state.entries.iter().any(|e| e.instance_id == instance_id) {
            continue;
        }
        let acp_product_id = item.acp_product_id.clone().or(identity.manifest_id);
        let probe = probe_map.get(&instance_id).copied();
        let display_name = runtime_name(item, manifest, kind);
        let is_builtin = kind.eq_ignore_ascii_case("peer") || item.builtin == Some(true);
        let admitted = if is_builtin {
            probe.map(|p| p.admitted).or(item.admitted).unwrap_or(true)
        } else {
            probe.is_some_and(|p| {
                p.admitted
                    && p.protocol_state.as_deref() == Some("passed")
                    && p.install_state.as_deref() == Some("installed")
                    && ((p.state.as_deref() == Some("connected")
                        && p.kind == "acp"
                        && p.configured == Some(true)
                        && p.auth_state.as_deref() == Some("unknown"))
                        || (p.state.as_deref() == Some("ready")
                            && matches!(
                                p.auth_state.as_deref(),
                                Some("authenticated" | "not_applicable" | "anonymous_allowed")
                            )))
            })
        };
        let is_default = (!state.default_instance_id.is_empty()
            && state.default_instance_id == instance_id)
            || (state.default_instance_id.is_empty() && is_builtin);
        let diagnostic = probe.and_then(|p| {
            let mut parts: Vec<&str> = Vec::new();
            for code in [
                p.stage.as_deref(),
                p.diagnostic_code.as_deref(),
                p.diagnostic.as_deref(),
                p.admission_code.as_deref(),
            ]
            .into_iter()
            .flatten()
            .chain(
                p.admission_blockers
                    .iter()
                    .flatten()
                    .map(|b| b.code.as_str()),
            ) {
                if !code.is_empty()
                    && code.len() <= 96
                    && code.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_')
                    && !parts.contains(&code)
                {
                    parts.push(code);
                }
            }
            (!parts.is_empty()).then(|| parts.join(" · "))
        });
        let mut models: Vec<String> = probe
            .into_iter()
            .flat_map(|p| p.routing_models.iter().flatten())
            .filter(|m| !crate::rpc::runtime::looks_like_uuid(&m.label))
            .map(|m| m.label.clone())
            .collect();
        if models.is_empty() {
            models = probe
                .and_then(|p| p.capabilities.as_ref())
                .map(|c| {
                    c.models
                        .iter()
                        .filter(|m| !crate::rpc::runtime::looks_like_uuid(m))
                        .cloned()
                        .collect()
                })
                .unwrap_or_default();
        }
        let probe_state = if is_builtin && admitted {
            "ready"
        } else if !state
            .configured
            .iter()
            .any(|r| r.instance_id.as_deref() == Some(instance_id.as_str()))
        {
            "unconfigured"
        } else {
            probe.and_then(|p| p.state.as_deref()).unwrap_or("unprobed")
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
        let mut raw_efforts = probe
            .and_then(|p| p.capabilities.as_ref())
            .map(|c| c.efforts.clone())
            .unwrap_or_default();
        if let Some(rows) = probe.and_then(|p| p.routing_models.as_deref()) {
            raw_efforts.extend(
                rows.iter()
                    .flat_map(|m| m.reasoning_effort_levels.iter().cloned()),
            );
        }
        state.entries.push(RuntimeDirectoryEntry {
            account_status: match probe.and_then(|p| p.auth_state.as_deref()) {
                Some("authenticated") => "authenticated",
                Some("auth_required") => "auth_required",
                _ => "unknown",
            }
            .into(),
            status_diagnostic: probe
                .and_then(|p| p.status_diagnostic.as_deref())
                .filter(|v| {
                    v.len() <= 96 && v.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
                })
                .map(str::to_owned),
            companion_version: probe.and_then(|p| p.companion_version.clone()),
            command_preview: None,
            probe_state: probe_state.into(),
            instance_id,
            kind: kind.to_owned(),
            acp_product_id,
            display_name,
            version_label: probe
                .and_then(|p| p.version.as_deref())
                .or(item.version.as_deref())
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
                .and_then(|p| p.display_path.clone())
                .or_else(|| item.binary_path.clone())
                .or_else(|| item.command.clone())
                .or_else(|| probe.and_then(|p| p.installation_path.clone())),
            resolved_path: probe.and_then(|p| p.resolved_path.clone()),
            catalog_unverified: probe
                .is_some_and(|p| p.catalog_source.as_deref() == Some("cli_reported_unverified")),
            effective_config: probe.and_then(|p| {
                Some((
                    p.effective_config_dir.clone()?,
                    p.config_dir_source.clone()?,
                ))
            }),
            config_dir: item.config_dir.clone(),
            idle_release_minutes: item.idle_release_minutes.unwrap_or_default(),
            managed_install_supported: manifest.is_some_and(|m| {
                m.managed_install
                    .as_ref()
                    .or(m.install_spec.as_ref())
                    .and_then(|s| s.supported)
                    == Some(true)
            }),
            cli_missing: !admitted
                && !is_builtin
                && probe.is_some_and(|p| {
                    p.state.as_deref() == Some("uninstalled")
                        || p.admission_code.as_deref() == Some("runtime_not_installed")
                }),
            diagnostic,
            models,
            efforts: crate::rpc::runtime::normalize_and_dedup_efforts(&raw_efforts),
        });
    }
    // Deduplicate identical engine products (e.g. duplicate `grok_build` instances)
    // keeping the most complete/configured/admitted entry (r45f Fix 14).
    let mut deduped: Vec<RuntimeDirectoryEntry> = Vec::with_capacity(state.entries.len());
    for entry in state.entries {
        let key = crate::rpc::runtime::canonical_engine_dedup_key(
            &entry.kind,
            entry.acp_product_id.as_deref(),
            Some(entry.instance_id.as_str()),
            &entry.display_name,
        );
        if let Some(existing) = deduped.iter_mut().find(|e| {
            crate::rpc::runtime::canonical_engine_dedup_key(
                &e.kind,
                e.acp_product_id.as_deref(),
                Some(e.instance_id.as_str()),
                &e.display_name,
            ) == key
        }) {
            let score = |e: &RuntimeDirectoryEntry| {
                (
                    u8::from(e.is_default),
                    u8::from(e.admitted),
                    u8::from(e.probe_state != "unconfigured"),
                    e.models.len(),
                    u8::from(!e.instance_id.starts_with("nsh-engine-")),
                )
            };
            if score(&entry) > score(existing) {
                *existing = entry;
            }
        } else {
            deduped.push(entry);
        }
    }
    state.entries = deduped;
    state.entries.sort_by_key(|e| !e.is_builtin);

    if let Some(pool) = pool_val {
        state.active_pool_processes = pool
            .slots
            .iter()
            .filter(|s| s.state == peer_contract::runtime_manifest::RuntimePoolState::Busy)
            .count();
        state.idle_pool_processes = pool.slots.len() - state.active_pool_processes;
    }
    state
}

pub fn decode_model_routing(raw: &RoutingState, existing: &ModelRoutingState) -> ModelRoutingState {
    let mut out = existing.clone();
    fn binding(dest: &RouteDestination) -> Option<RuntimeBinding> {
        Some(RuntimeBinding {
            kind: dest
                .kind
                .clone()
                .or_else(|| {
                    dest.runtime_id
                        .as_deref()
                        .and_then(|s| s.strip_prefix("local:"))
                        .map(str::to_owned)
                })
                .unwrap_or_else(|| "peer".into()),
            instance_id: dest.instance_id.clone(),
            model: Some(
                dest.model
                    .clone()
                    .or_else(|| dest.model_id.clone())
                    .or_else(|| dest.provider_id.clone())?,
            ),
            effort: dest
                .effort
                .clone()
                .or_else(|| dest.reasoning_effort.clone()),
            fast_mode: dest.fast_mode,
            acp_product_id: None,
        })
    }
    let choice = |c: &RoutingChoice| {
        c.primary_target
            .as_ref()
            .or(c.target.as_ref())
            .and_then(binding)
            .or_else(|| {
                Some(RuntimeBinding {
                    kind: "peer".into(),
                    model: Some(c.primary.clone().or_else(|| c.model_provider_id.clone())?),
                    effort: c.reasoning_effort.clone(),
                    ..Default::default()
                })
            })
    };
    let config = &raw.routing;
    if let Some(defaults) = config
        .new_bot_defaults
        .as_ref()
        .or_else(|| config.tiers.as_ref().and_then(|m| m.get("fast")))
    {
        if let Some(primary) = choice(defaults) {
            out.primary = primary;
        }
        out.fallback = defaults
            .fallback_targets
            .iter()
            .flatten()
            .find_map(binding)
            .or_else(|| {
                defaults
                    .fallbacks
                    .as_ref()?
                    .first()
                    .map(|m| RuntimeBinding {
                        kind: "peer".into(),
                        model: Some(m.clone()),
                        ..Default::default()
                    })
            });
    } else if let Some(strong) = config.tiers.as_ref().and_then(|m| m.get("strong")) {
        if let Some(primary) = choice(strong) {
            out.primary = primary;
        }
        out.fallback = strong
            .fallback_targets
            .iter()
            .flatten()
            .find_map(binding)
            .or_else(|| {
                strong.fallbacks.as_ref()?.first().map(|m| RuntimeBinding {
                    kind: "peer".into(),
                    model: Some(m.clone()),
                    ..Default::default()
                })
            });
    }
    if let Some(roles_map) = config.roles.as_ref() {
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
        .filter(|(id, _, _)| roles_map.contains_key(*id))
        .map(|(id, zh, en)| {
            let role = &roles_map[id];
            let (description_zh, description_en) = match role.tier.as_deref() {
                Some("fast") => ("快速", "Fast"),
                Some("strong") => ("高性能", "Strong"),
                Some("vision") => ("视觉", "Vision"),
                Some("economy") => ("经济", "Economy"),
                _ if role.mode.as_deref() == Some("fixed") => ("指定模型", "Fixed model"),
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
        for row in &mut out.roles {
            if let Some(c) = roles_map.get(&row.role_id)
                && let Some(target) =
                    choice(c).or_else(|| choice(config.tiers.as_ref()?.get(c.tier.as_ref()?)?))
            {
                row.binding = target;
            }
        }
    }
    out
}

pub fn decode_security_center_extras(
    target: &mut SecurityCenterState,
    rules: Option<&VaultRules>,
    hooks: Option<&HookLayers>,
    computer: Option<&PolicyResult>,
) {
    use peer_contract::vault::{VaultBotScopeView, VaultRuleDecision};
    if let Some(items) = rules.and_then(|r| r.items.as_ref()) {
        target.approval_rules = items
            .iter()
            .map(|r| {
                let (scope_label, workspace_id) = match &r.bot_scope {
                    VaultBotScopeView::Global => ("global".into(), None),
                    VaultBotScopeView::Bot { bot_id } => (bot_id.clone(), Some(bot_id.clone())),
                };
                let decision = match r.decision {
                    VaultRuleDecision::AllowAlways => "allow_always",
                    VaultRuleDecision::AskFirst => "ask_first",
                    VaultRuleDecision::Deny => "deny",
                };
                VaultApprovalRuleItem {
                    rule_id: r.id.clone(),
                    scope_label,
                    capability: r.capability.clone(),
                    decision: decision.into(),
                    workspace_id,
                    created_at: r.created_at.clone(),
                    revision: r.revision,
                }
            })
            .collect();
    }
    if let Some(hooks) = hooks {
        target.sandbox_hooks = hooks
            .layers
            .iter()
            .flat_map(|l| l.rules.iter().map(|r| r.id.clone()))
            .collect();
    }
    if let Some(cu) = computer.filter(|v| v.ok) {
        if let Some(rev) = cu.revision {
            target.computer_use_revision = rev;
        }
        if let Some(policy) = &cu.policy {
            target.computer_use_enabled = policy.enabled;
            target.computer_use_policy = Some(policy.clone());
        }
        target.active_hotkey = cu.emergency_stop_hotkey.clone();
    }
}

pub fn decode_remote_access_state(
    status: Option<&RemoteStatus>,
    devices: Option<&DeviceList>,
) -> RemoteAccessState {
    let mut out = RemoteAccessState::default();
    if let Some(st) = status {
        out.enabled = st.enabled;
        out.listening = st.lan_listener.is_some() || st.direct_listener.is_some();
        out.revision = st.revision.unwrap_or_default();
        out.host_id = st.host_id.clone().unwrap_or_default();
        out.lan_discovery_enabled = st.lan_discovery_enabled.unwrap_or_default();
        out.relay_url = st.relay_url.clone().unwrap_or_default();
        out.relay_enabled = !out.relay_url.trim().is_empty();
        out.routes_ready = st.relay_routes_ready.unwrap_or_default();
        out.cleanup_pending = st.relay_cleanup_pending.unwrap_or_default();
    }
    if let Some(dv) = devices {
        out.devices = dv
            .devices
            .iter()
            .map(|d| RemotePairedDevice {
                device_id: d.device_id.clone(),
                name: d.device_name.clone(),
                platform: "移动设备".into(),
                last_seen: d
                    .last_active_at_ms
                    .map(|_| "最近活跃".to_owned())
                    .unwrap_or_else(|| "暂无活动".to_owned()),
                transport: d.channel.clone().unwrap_or_default(),
            })
            .collect();
    }
    out
}

pub fn decode_sandbox_status(raw: &SandboxReport, target: &mut SecurityCenterState) {
    target.sandbox_platform = raw.platform.clone();
    target.sandbox_backend = raw.scope.clone();
    target.sandbox_enforced = raw.probe.as_ref().and_then(|p| match &p.availability {
        Availability::State(s) if s == "enforced" => Some(true),
        Availability::State(s) if matches!(s.as_str(), "degraded" | "unavailable") => Some(false),
        Availability::Partial { .. } | Availability::Unavailable { .. } => Some(false),
        _ => None,
    });
    target.sandbox_summary.clear();
    if target.sandbox_enforced.is_none() {
        target.sandbox_backend.clear();
        return;
    }
    if let Some(probe) = &raw.probe {
        target.sandbox_summary = match &probe.availability {
            Availability::Other(_) => "unavailable".into(),
            Availability::State(state) => state.clone(),
            Availability::Partial {
                partial_or_unavailable: v,
            } => v.reason.clone(),
            Availability::Unavailable { unavailable: v } => v.reason.clone(),
        };
    }
}

fn connection_summary(value: &peer_contract::responses::WorkerSegmentArg) -> Option<String> {
    use peer_contract::responses::WorkerSegmentArg as Json;
    match value {
        Json::Text(text) => Some(text.chars().take(320).collect()),
        Json::Object(fields) => ["sanitizedDetail", "errorCategory", "status", "result"]
            .iter()
            .find_map(|key| fields.get(*key).and_then(connection_summary)),
        _ => None,
    }
}

#[cfg(test)]
mod git_projection_tests {
    use super::*;

    #[test]
    fn explicit_empty_git_preferences_project_empty_while_absent_keeps_defaults() {
        let mut absent = FullSettingsState::default();
        let raw_absent: UserSettings = serde_json::from_value(serde_json::json!({
            "git": {}
        }))
        .unwrap();
        apply_settings_json(&mut absent, Some(&raw_absent), None);
        assert_eq!(absent.default_worktree_base, "main");
        assert_eq!(absent.git_branch_prefix, "peer/");

        let mut explicit_empty = FullSettingsState::default();
        let raw_empty: UserSettings = serde_json::from_value(serde_json::json!({
            "git": {
                "defaultWorktreeBase": "",
                "branchPrefix": ""
            }
        }))
        .unwrap();
        apply_settings_json(&mut explicit_empty, Some(&raw_empty), None);
        assert_eq!(explicit_empty.default_worktree_base, "");
        assert_eq!(explicit_empty.git_branch_prefix, "");

        let mut alias = FullSettingsState::default();
        let raw_alias: UserSettings = serde_json::from_value(serde_json::json!({
            "git": {
                "defaultBaseBranch": "develop",
                "branchPrefix": "feat/"
            }
        }))
        .unwrap();
        apply_settings_json(&mut alias, Some(&raw_alias), None);
        assert_eq!(alias.default_worktree_base, "develop");
        assert_eq!(alias.git_branch_prefix, "feat/");
    }
}

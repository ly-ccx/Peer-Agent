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
    Routing,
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
        Self::Routing,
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
            Self::Routing => "routing",
            Self::Usage => "usage",
            Self::Rules => "rules",
            Self::Remote => "remote",
            Self::Updates => "updates",
        }
    }

    pub const fn group_index(self) -> usize {
        match self {
            Self::General | Self::Appearance | Self::Instructions | Self::Shortcuts => 0,
            Self::Runtimes | Self::Providers | Self::Routing | Self::Usage => 1,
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
            (Self::Routing, true) => "模型分工",
            (Self::Routing, false) => "Model Routing",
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
        "routing" => (SettingsSection::Routing, false),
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
    pub glass_opacity: i32,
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
    pub entries: Vec<RuntimeDirectoryEntry>,
    pub default_instance_id: String,
    pub active_pool_processes: usize,
    pub idle_pool_processes: usize,
    pub last_install_status: Option<String>,
}

/// Configured LLM provider entry for Settings -> `providers`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct LlmProviderRecord {
    pub id: String,
    pub group_id: String,
    pub name: String,
    pub channel_id: String,
    pub protocol: String,
    pub auth_method: String,
    pub base_url: String,
    pub api_key_masked: String,
    pub is_default: bool,
    pub connected: bool,
    pub model_count: usize,
    pub models: Vec<String>,
    pub supports_oauth: bool,
    pub oauth_flow: Option<String>,
    pub last_test_summary: Option<String>,
    pub monthly_budget_limit: Option<String>,
    pub budget_currency: String,
    pub budget_revision: String,
    pub billing_portal_url: Option<String>,
    pub last_calibration_note: Option<String>,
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
    pub emergency_stop_hotkey: String,
    pub emergency_stop_triggered: bool,
    pub sandbox_platform: String,
    pub sandbox_backend: String,
    pub sandbox_enforced: bool,
    pub sandbox_summary: String,
    pub sandbox_hooks: Vec<String>,
    pub approval_rules: Vec<VaultApprovalRuleItem>,
    pub templates: Vec<VaultTemplateRecord>,
}

impl Default for SecurityCenterState {
    fn default() -> Self {
        let (platform, backend, summary) = if cfg!(target_os = "macos") {
            (
                "macOS".to_owned(),
                "Seatbelt (sandbox-exec baseline)".to_owned(),
                "已启用本机受限 Seatbelt 沙箱基线，命令执行限制在授权工作区内。".to_owned(),
            )
        } else if cfg!(target_os = "windows") {
            (
                "Windows".to_owned(),
                "Restricted Job / Token".to_owned(),
                "已启用受限进程令牌与工作区路径隔离基线。".to_owned(),
            )
        } else {
            (
                "Linux".to_owned(),
                "Namespace / Seccomp baseline".to_owned(),
                "已启用本机受限命名空间与工作区路径隔离基线。".to_owned(),
            )
        };
        Self {
            computer_use_enabled: false,
            emergency_stop_hotkey: "CmdOrCtrl+Shift+.".to_owned(),
            emergency_stop_triggered: false,
            sandbox_platform: platform,
            sandbox_backend: backend,
            sandbox_enforced: true,
            sandbox_summary: summary,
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
    pub last_exported_diagnostics: Option<String>,
}

impl Default for UpdateCenterState {
    fn default() -> Self {
        Self {
            current_version: env!("CARGO_PKG_VERSION").to_owned(),
            channel: UpdateChannelPreference::Auto,
            phase: "up_to_date".to_owned(),
            latest_version: None,
            release_notes: "v0.2.0-rc.1 纯 Rust 原生桌面预览：11 分区全幅设置中心、实时猫猫工坊、四层统一用量与 ADR 155 零信任移动端配对。".to_owned(),
            last_checked_label: None,
            last_exported_diagnostics: None,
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
    pub candidate_id: String,
    pub topic: String,
    pub summary: String,
    pub confidence_label: String,
}

/// Per-Bot memory governance state.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct BotMemoryState {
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

/// Decodes `classic.llm.providers.list` response JSON into typed [`LlmProviderRecord`]s.
pub fn decode_providers_list(raw: &Value) -> Vec<LlmProviderRecord> {
    let arr = raw
        .as_array()
        .or_else(|| raw.get("items").and_then(Value::as_array))
        .or_else(|| raw.get("providers").and_then(Value::as_array));
    let Some(items) = arr else {
        return Vec::new();
    };
    items
        .iter()
        .filter_map(|v| {
            let id = v.get("id").and_then(Value::as_str)?.to_owned();
            let name = v
                .get("name")
                .or_else(|| v.get("displayName"))
                .and_then(Value::as_str)
                .unwrap_or(&id)
                .to_owned();
            let channel_id = v
                .get("channelId")
                .and_then(Value::as_str)
                .unwrap_or("custom")
                .to_owned();
            let auth_method = v
                .get("authMethod")
                .and_then(Value::as_str)
                .unwrap_or("api_key")
                .to_owned();
            let models: Vec<String> = v
                .get("models")
                .and_then(Value::as_array)
                .map(|m| {
                    m.iter()
                        .filter_map(|item| {
                            item.as_str()
                                .or_else(|| item.get("id").and_then(Value::as_str))
                                .map(str::to_owned)
                        })
                        .collect()
                })
                .unwrap_or_default();
            let supports_oauth = auth_method.contains("oauth");
            let oauth_flow = if auth_method.contains("grok") || auth_method.contains("device") {
                Some("device_code".to_owned())
            } else if supports_oauth {
                Some("pkce".to_owned())
            } else {
                None
            };
            Some(LlmProviderRecord {
                id: id.clone(),
                group_id: v
                    .get("groupId")
                    .and_then(Value::as_str)
                    .unwrap_or(&id)
                    .to_owned(),
                name,
                channel_id,
                protocol: v
                    .get("protocol")
                    .or_else(|| v.get("kind"))
                    .and_then(Value::as_str)
                    .unwrap_or("openai_compatible")
                    .to_owned(),
                auth_method,
                base_url: v
                    .get("baseUrl")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned(),
                api_key_masked: if v.get("hasApiKey").and_then(Value::as_bool).unwrap_or(false) {
                    "sk-••••••••••••".to_owned()
                } else {
                    String::new()
                },
                is_default: v.get("isDefault").and_then(Value::as_bool).unwrap_or(false),
                connected: v
                    .get("enabled")
                    .or_else(|| v.get("connected"))
                    .and_then(Value::as_bool)
                    .unwrap_or(true),
                model_count: models
                    .len()
                    .max(v.get("modelCount").and_then(Value::as_u64).unwrap_or(0) as usize),
                models,
                supports_oauth,
                oauth_flow,
                last_test_summary: None,
                monthly_budget_limit: None,
                budget_currency: "USD".to_owned(),
                budget_revision: String::new(),
                billing_portal_url: None,
                last_calibration_note: None,
            })
        })
        .collect()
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
            .unwrap_or(out.enabled);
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
    }
    if let Some(dv) = devices
        && let Some(arr) = dv.get("devices").and_then(Value::as_array)
    {
        out.devices = arr
            .iter()
            .filter_map(|d| {
                let device_id = d.get("deviceId").and_then(Value::as_str)?.to_owned();
                Some(RemotePairedDevice {
                    device_id,
                    name: d
                        .get("name")
                        .or_else(|| d.get("deviceName"))
                        .and_then(Value::as_str)
                        .unwrap_or("Mobile Device")
                        .to_owned(),
                    platform: d
                        .get("platform")
                        .and_then(Value::as_str)
                        .unwrap_or("iOS")
                        .to_owned(),
                    last_seen: d
                        .get("lastSeenAt")
                        .and_then(Value::as_str)
                        .unwrap_or("刚刚")
                        .to_owned(),
                    transport: d
                        .get("transport")
                        .and_then(Value::as_str)
                        .unwrap_or("LAN")
                        .to_owned(),
                })
            })
            .collect();
    }
    out
}

/// Decodes `sandbox.status` response JSON into platform sandbox fields.
pub fn decode_sandbox_status(raw: &Value, target: &mut SecurityCenterState) {
    if let Some(backend) = raw
        .get("backend")
        .or_else(|| raw.get("engine"))
        .and_then(Value::as_str)
    {
        target.sandbox_backend = backend.to_owned();
    }
    if let Some(enforced) = raw
        .get("enforced")
        .or_else(|| raw.get("available"))
        .and_then(Value::as_bool)
    {
        target.sandbox_enforced = enforced;
    }
    if let Some(summary) = raw
        .get("summary")
        .or_else(|| raw.get("reason"))
        .and_then(Value::as_str)
    {
        target.sandbox_summary = summary.to_owned();
    }
}

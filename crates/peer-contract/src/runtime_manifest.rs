//! Host-neutral Manifest and instance-management wire contracts.
use crate::runtime_harness::RuntimeProbeResult;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RuntimeCategory {
    Builtin,
    NativeCli,
    Acp,
    CustomAcp,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RuntimeTransport {
    PeerNative,
    CodexAppServer,
    ClaudeStreamJson,
    AcpStdio,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RuntimeManifest {
    pub manifest_version: u32,
    pub id: String,
    pub display_name: String,
    pub short_description: String,
    pub icon: String,
    pub category: RuntimeCategory,
    pub transport: RuntimeTransport,
    pub discovery: RuntimeDiscoverySpec,
    pub auth_modes: Vec<RuntimeAuthModeSpec>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auth_actions: Option<RuntimeAuthActions>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub acp_policy: Option<RuntimeAcpPolicy>,
    pub permission_mapping: RuntimePermissionProjection,
    pub capabilities: RuntimeDeclaredCapabilities,
    pub settings_schema: Vec<RuntimeSettingFieldSpec>,
    /// Host-projected one-click install summary. Absent on the embedded catalog
    /// so the cross-platform digest stays stable; directory responses fill it in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub managed_install: Option<ManagedInstallSummary>,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ManagedInstallKind {
    Binary,
    Npm,
    Uvx,
}

/// What the desktop needs to explain a managed install. Download URLs stay in Core.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ManagedInstallSummary {
    pub supported: bool,
    pub kind: ManagedInstallKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub website: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub login_hint: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub manual_command: Option<String>,
}

/// Transport negotiation alone does not attest that actions require a callback.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RuntimeAcpPolicy {
    pub verified_version: String,
    pub environment: std::collections::BTreeMap<String, String>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RuntimeDiscoverySpec {
    pub binary_names: Vec<String>,
    pub static_dirs_unix: Vec<String>,
    pub static_dirs_win: Vec<String>,
    pub version_args: Vec<String>,
    pub default_acp_args: Vec<String>,
    /// ACP arguments for one resolved executable. Empty maps stay off the wire
    /// so older catalogs and the cross-platform digest keep their shape.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub binary_acp_args: std::collections::BTreeMap<String, Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version_regex: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub min_version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub install_hint: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub login_hint: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub windows_npm_entry: Option<String>,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RuntimeAuthMode {
    BuiltinProvider,
    Byos,
    PeerGateway,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RuntimeAuthModeSpec {
    pub id: RuntimeAuthMode,
    pub label: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub config_dir_env: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub default_config_dir: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gateway_protocol: Option<String>,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RuntimePermissionLevel {
    Readonly,
    Ask,
    AutoWorkspace,
    FullAccess,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct RuntimeLegacyPermissionMapping {
    pub approve_edits: RuntimePermissionLevel,
    pub workspace_write: RuntimePermissionLevel,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct RuntimePermissionProjection {
    pub readonly: String,
    pub ask: String,
    pub auto_workspace: String,
    pub full_access: String,
    pub legacy: RuntimeLegacyPermissionMapping,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RuntimeDeclaredCapabilities {
    pub direct_chat: bool,
    pub worker_episode: bool,
    pub persistent_thread: bool,
    pub mid_turn_cancel: bool,
    pub approval_bridge: bool,
    pub model_catalog: bool,
    pub usage_accounting: bool,
    pub mcp_injection: bool,
    #[serde(default)]
    pub managed_cli_control: bool,
    pub native_browser: bool,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum RuntimeSettingKey {
    BinaryPath,
    ConfigDir,
    LaunchArgs,
    IdleReleaseMinutes,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum RuntimeSettingType {
    Path,
    String,
    StringArray,
    Number,
    Boolean,
    Select,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RuntimeSettingSection {
    Overview,
    Permissions,
    Diagnostics,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(untagged)]
pub enum RuntimeSettingDefault {
    String(String),
    StringArray(Vec<String>),
    Number(serde_json::Number),
    Boolean(bool),
    Other(crate::responses::WorkerSegmentArg),
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RuntimeSettingFieldSpec {
    pub key: RuntimeSettingKey,
    #[serde(rename = "type")]
    pub field_type: RuntimeSettingType,
    pub section: RuntimeSettingSection,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub env_var: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub default: Option<RuntimeSettingDefault>,
    pub hot_reload: bool,
    pub sensitive: bool,
}

pub const RUNTIME_INSTANCE_SCHEMA_VERSION: u32 = 1;
pub const BUILTIN_RUNTIME_INSTANCE_ID: &str = "peer-builtin";
pub const IDLE_RELEASE_MINUTES: u32 = 5;

const fn default_idle_release() -> u32 {
    IDLE_RELEASE_MINUTES
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RuntimeInstanceSettings {
    pub instance_id: String,
    pub manifest_id: String,
    pub display_name: String,
    pub enabled: bool,
    pub auth_mode: RuntimeAuthMode,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub binary_path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub config_dir: Option<String>,
    #[serde(default)]
    pub launch_args: Vec<String>,
    #[serde(default = "default_idle_release")]
    pub idle_release_minutes: u32,
}

// Serde flatten and deny_unknown_fields cannot be used together. Keep the
// ownership fields in the same closed wire shape as the settings.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(from = "RuntimeInstanceConfigWire", into = "RuntimeInstanceConfigWire")]
pub struct RuntimeInstanceConfig {
    pub settings: RuntimeInstanceSettings,
    pub builtin: bool,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct RuntimeInstanceConfigWire {
    instance_id: String,
    manifest_id: String,
    display_name: String,
    enabled: bool,
    auth_mode: RuntimeAuthMode,
    #[serde(skip_serializing_if = "Option::is_none")]
    binary_path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    config_dir: Option<String>,
    #[serde(default)]
    launch_args: Vec<String>,
    #[serde(default = "default_idle_release")]
    idle_release_minutes: u32,
    builtin: bool,
    created_at: String,
    updated_at: String,
}

impl From<RuntimeInstanceConfigWire> for RuntimeInstanceConfig {
    fn from(wire: RuntimeInstanceConfigWire) -> Self {
        Self {
            settings: RuntimeInstanceSettings {
                instance_id: wire.instance_id,
                manifest_id: wire.manifest_id,
                display_name: wire.display_name,
                enabled: wire.enabled,
                auth_mode: wire.auth_mode,
                binary_path: wire.binary_path,
                config_dir: wire.config_dir,
                launch_args: wire.launch_args,
                idle_release_minutes: wire.idle_release_minutes,
            },
            builtin: wire.builtin,
            created_at: wire.created_at,
            updated_at: wire.updated_at,
        }
    }
}

impl From<RuntimeInstanceConfig> for RuntimeInstanceConfigWire {
    fn from(config: RuntimeInstanceConfig) -> Self {
        let settings = config.settings;
        Self {
            instance_id: settings.instance_id,
            manifest_id: settings.manifest_id,
            display_name: settings.display_name,
            enabled: settings.enabled,
            auth_mode: settings.auth_mode,
            binary_path: settings.binary_path,
            config_dir: settings.config_dir,
            launch_args: settings.launch_args,
            idle_release_minutes: settings.idle_release_minutes,
            builtin: config.builtin,
            created_at: config.created_at,
            updated_at: config.updated_at,
        }
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RuntimeInstanceStoreSnapshot {
    pub schema_version: u32,
    pub revision: u64,
    pub default_instance_id: String,
    pub instances: Vec<RuntimeInstanceConfig>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub dismissed_manifests: Vec<String>,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RuntimeInstanceUpsertInput {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expected_revision: Option<u64>,
    pub instance: RuntimeInstanceSettings,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RuntimeInstanceUpsertResult {
    pub revision: u64,
    pub default_instance_id: String,
    pub instance: RuntimeInstanceConfig,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RuntimeInstanceMutationInput {
    pub instance_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expected_revision: Option<u64>,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RuntimeInstanceMutationResult {
    pub revision: u64,
    pub default_instance_id: String,
    pub default_changed: bool,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields, untagged)]
pub enum RuntimeInstancesProbeInput {
    Instance {
        #[serde(rename = "instanceId")]
        instance_id: String,
    },
    All {
        all: bool,
    },
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RuntimeInstanceProbeResult {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failure_stage: Option<String>,
    #[serde(default)]
    pub stage_elapsed_ms: std::collections::BTreeMap<String, u64>,
    #[serde(default)]
    pub stage_exit_codes: std::collections::BTreeMap<String, u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub companion_version: Option<String>,
    #[serde(default)]
    pub configured: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status_diagnostic: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub raw_model_count: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub visible_model_count: Option<usize>,
    #[serde(flatten)]
    pub observed: RuntimeProbeResult,
    pub manifest_id: String,
    pub transport: RuntimeTransport,
    pub installation_path: Option<String>,
    #[serde(default)]
    pub display_path: Option<String>,
    #[serde(default)]
    pub resolved_path: Option<String>,
    #[serde(default)]
    pub effective_config_dir: Option<String>,
    #[serde(default)]
    pub config_dir_source: Option<String>,
    #[serde(default)]
    pub install_state: String,
    #[serde(default)]
    pub protocol_state: String,
    #[serde(default)]
    pub auth_state: String,
    #[serde(default)]
    pub catalog_source: String,
    #[serde(default)]
    pub state: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub elapsed_ms: Option<u64>,
    pub admitted: bool,
    pub admission_code: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub routing_models: Vec<crate::model_routing::RoutingRuntimeModel>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RuntimeInstancesProbeResult {
    pub revision: u64,
    pub probes: Vec<RuntimeInstanceProbeResult>,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RuntimePoolState {
    Busy,
    Idle,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RuntimePoolSlot {
    pub instance_id: String,
    pub manifest_id: String,
    pub state: RuntimePoolState,
    pub pid: u32,
    pub idle_since_ms: Option<u64>,
    pub expires_at_ms: Option<u64>,
    pub active_turns: u8,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RuntimePoolStatus {
    pub slots: Vec<RuntimePoolSlot>,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields, untagged)]
pub enum RuntimePoolReleaseInput {
    Instance {
        #[serde(rename = "instanceId")]
        instance_id: String,
    },
    All {
        all: bool,
    },
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RuntimePoolReleaseResult {
    pub released_count: usize,
    pub skipped_busy_count: usize,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InstallProgress {
    pub operation_id: String,
    pub manifest_id: String,
    pub phase: InstallPhase,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub downloaded_bytes: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub total_bytes: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub percent: Option<u8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum InstallPhase {
    Preparing,
    Downloading,
    Verifying,
    Extracting,
    InstallingPackage,
    Done,
    Failed,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RuntimeAuthActions {
    pub login_command: Vec<String>,
    pub status_command: Vec<String>,
    pub config_dir_env: Option<String>,
    pub official_docs_url: String,
    pub interactive_hint: Option<String>,
}

impl RuntimeManifest {
    pub fn kind(&self) -> crate::runtime_harness::RuntimeKind {
        use crate::runtime_harness::RuntimeKind;
        match self.transport {
            RuntimeTransport::PeerNative => RuntimeKind::Peer,
            RuntimeTransport::CodexAppServer => RuntimeKind::Codex,
            RuntimeTransport::ClaudeStreamJson => RuntimeKind::ClaudeCode,
            RuntimeTransport::AcpStdio => RuntimeKind::Acp,
        }
    }
}

#[test]
fn polymorphic_shapes() {
    for raw in crate::lenient::SHAPES {
        assert!(
            serde_json::from_str::<RuntimeSettingDefault>(raw).is_ok(),
            "RuntimeSettingDefault {raw}"
        );
    }
}

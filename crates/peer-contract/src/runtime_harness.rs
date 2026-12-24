use serde::{Deserialize, Serialize};
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RuntimeKind {
    #[default]
    Peer,
    Codex,
    ClaudeCode,
    Acp,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApprovalBridge {
    Host,
    Callback,
    Sandbox,
    ReadOnly,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QuotaSource {
    Subscription,
    ApiLedger,
    Log,
    Combined,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RuntimeCapabilities {
    pub supports_direct_chat: bool,
    pub supports_persistent_thread: bool,
    pub supports_mid_turn_steer: bool,
    pub supports_approval_bridge: ApprovalBridge,
    pub supports_mcp_passthrough: bool,
    pub supports_browser_native: bool,
    pub supports_resume: bool,
    pub supports_cancel: bool,
    pub supports_pre_dispatch_round_limit: bool,
    pub supports_process_tree_containment: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub supports_image_input: Option<bool>,
    pub quota_source: QuotaSource,
    pub models: Vec<String>,
    pub efforts: Vec<String>,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RuntimeAdmissionDiagnostic {
    pub code: String,
    pub missing_capability: String,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RuntimeProbeResult {
    pub kind: RuntimeKind,
    pub instance_id: String,
    pub version: Option<String>,
    pub protocol: Option<String>,
    pub capabilities: Option<RuntimeCapabilities>,
    pub diagnostic: Option<String>,
    pub admission_blockers: Vec<RuntimeAdmissionDiagnostic>,
}

use serde::{Deserialize, Serialize};

/// Compact display facts for a settled tool call on a Bot reply.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BotDirectStep {
    pub tool_call_id: String,
    pub tool: String,
    pub action: BotDirectAction,
    pub status: BotDirectStatus,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result_summary: Option<String>,
    /// Opaque host claim reference from a tool that was never dispatched.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blocked_by_legacy_claim: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum BotDirectAction {
    ReadFile,
    WriteFile,
    EditFile,
    ListFiles,
    SearchFiles,
    ReadResult,
    QueryGit,
    RunCommand,
    StopCommand,
    WebFetch,
    WebSearch,
    ReadSkill,
    RunTool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum BotDirectStatus {
    Succeeded,
    Failed,
    Skipped,
}

//! Versioned matter commands; client display state never enters an RPC request.
use crate::common::RuntimeBinding;
use crate::projection::VersionOne;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Versioned<T> {
    pub version: VersionOne,
    #[serde(flatten)]
    pub command: T,
}
impl<T> Versioned<T> {
    pub fn new(command: T) -> Self {
        Self {
            version: VersionOne,
            command,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ForceClose {
    pub force: bool,
    #[serde(flatten)]
    pub command: MatterForceCloseRequest,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MatterQuery {
    pub workspace_id: String,
    pub matter_id: String,
    pub page: DetailPage,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DetailPage {
    pub activity_limit: u32,
    pub run_limit: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub after_seq: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub activity_cursor: Option<String>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DecisionAnswer {
    pub question_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub option_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
}
/// Request payload for `project.matter.read_artifact`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MatterReadArtifactRequest {
    pub workspace_id: String,
    pub matter_id: String,
    pub relative_path: String,
    pub offset: u64,
    pub max_bytes: u64,
}
/// Request payload for `project.matter.close`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MatterCloseRequest {
    pub workspace_id: String,
    pub matter_id: String,
    pub revision: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub brief_revision: Option<u64>,
    pub operation_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
}
/// Request payload for `project.matter.force_close` (preserves blockers in audit trail).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MatterForceCloseRequest {
    pub workspace_id: String,
    pub matter_id: String,
    pub revision: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub brief_revision: Option<u64>,
    pub operation_id: String,
    pub force_reason: String,
    pub reconcile_unknown: bool,
}
/// Request payload for `project.matter.handoff_runtime`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MatterHandoffRuntimeRequest {
    pub workspace_id: String,
    pub matter_id: String,
    pub operation_id: String,
    pub target_runtime: RuntimeBinding,
    pub instruction: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub preview_token: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub revision: Option<u64>,
}
/// Request payload for `project.matter.request_revision`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MatterRequestRevisionRequest {
    pub workspace_id: String,
    pub matter_id: String,
    pub expected_revision: u64,
    pub body: String,
    pub must_fix: Vec<String>,
    pub operation_id: String,
}

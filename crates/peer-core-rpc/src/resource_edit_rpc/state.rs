//! Pure ResourceEdit protocol normalization, validation, recovery, and state-machine reducer.
//!
//! Field-for-field and hash-for-hash compatible with `@peer-agent/protocol` (`resource-edit.ts`,
//! `resource-edit-execution.ts`, `resource-file-replace.ts`) and `@peer-agent/runtime-core`
//! (`resource-edit-state.ts`).

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};
use std::collections::HashSet;

pub(crate) const RESOURCE_TEXT_DRAFT_LIMIT: usize = 16;
pub(crate) const RESOURCE_EDIT_OPERATION_LIMIT: usize = 64;
pub(crate) const RESOURCE_EDIT_RETIRED_LIMIT: usize = 1024;
pub(crate) const RESOURCE_EDIT_TEXT_BYTES: usize = 1024 * 1024;
pub(crate) const RESOURCE_EDIT_EXECUTION_BYTES: usize = 32_768;
pub(crate) const RESOURCE_EDIT_POSTLUDE_BYTES: usize = 16_384;
pub(crate) const RESOURCE_EDIT_EXECUTION_TOTAL_BYTES: usize = 8 * 1024 * 1024;

pub(crate) const RESOURCE_FILE_REPLACE_CAPABILITY: &str = "local.file.replace";
pub(crate) const RESOURCE_FILE_REPLACE_PROVIDER: &str = "local.file.conditional";
pub(crate) const RESOURCE_FILE_REPLACE_TOOL: &str = "replace_file_if_version";

pub(crate) fn sha256_prefixed(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    format!("sha256:{:x}", hasher.finalize())
}

pub(crate) fn now_iso() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

pub(crate) fn parse_iso_normalized(raw: &str) -> Option<String> {
    if raw.len() > 40 {
        return None;
    }
    let dt = chrono::DateTime::parse_from_rfc3339(raw).ok()?;
    Some(
        dt.with_timezone(&chrono::Utc)
            .to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
    )
}

pub(crate) fn is_token(v: &str) -> bool {
    if v.is_empty() || v.len() > 256 || v.contains("..") {
        return false;
    }
    let bytes = v.as_bytes();
    if !bytes[0].is_ascii_alphanumeric() {
        return false;
    }
    bytes
        .iter()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b':' | b'-'))
}

pub(crate) fn is_digest(v: &str) -> bool {
    let Some(hex) = v.strip_prefix("sha256:") else {
        return false;
    };
    hex.len() == 64 && hex.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

pub(crate) fn is_metadata_text(v: &str, max_chars: usize) -> bool {
    !v.trim().is_empty() && v.chars().count() <= max_chars && !v.chars().any(|c| (c as u32) <= 0x1f)
}

pub(crate) fn valid_resource_edit_text(v: &str) -> bool {
    v.len() <= RESOURCE_EDIT_TEXT_BYTES && !v.contains('\0')
}

pub(crate) fn is_abs_path_syntax(path: &str) -> bool {
    if path.starts_with('/') || path.starts_with("\\\\") {
        return true;
    }
    let b = path.as_bytes();
    b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && (b[2] == b'/' || b[2] == b'\\')
}

fn check_allowed_keys(obj: &Map<String, Value>, allowed: &[&str]) -> bool {
    obj.keys().all(|k| allowed.contains(&k.as_str()))
}

// ---------------------------------------------------------------------------
// Core Protocol Structs (exact field order matches JS JSON.stringify!)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Recipient {
    pub(crate) workspace_id: String,
    pub(crate) conversation_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct DocTaskRef {
    pub(crate) session_id: String,
    pub(crate) plan_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ObservedVersion {
    pub(crate) resource_id: String,
    pub(crate) content_version: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct NormalizedDocReference {
    pub(crate) workspace_id: String,
    pub(crate) path: String,
    pub(crate) kind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) relative_to: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) task: Option<DocTaskRef>,
    pub(crate) expected_observation: ObservedVersion,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ResourceEditTarget {
    pub(crate) recipient: Recipient,
    pub(crate) reference: NormalizedDocReference,
    pub(crate) base: ObservedVersion,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ResourceTextDraft {
    pub(crate) id: String,
    pub(crate) target: ResourceEditTarget,
    pub(crate) base_text: String,
    pub(crate) text: String,
    pub(crate) revision: u64,
    pub(crate) created_at: String,
    pub(crate) updated_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct DraftMetadata {
    pub(crate) id: String,
    pub(crate) target: ResourceEditTarget,
    pub(crate) revision: u64,
    pub(crate) created_at: String,
    pub(crate) updated_at: String,
    pub(crate) base_blob: String,
    pub(crate) text_blob: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ResourceEditViewHandle {
    pub(crate) view_id: String,
    pub(crate) window_id: String,
    pub(crate) generation: u64,
    pub(crate) draft_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ResourceEditWriter {
    pub(crate) view_id: String,
    pub(crate) window_id: String,
    pub(crate) generation: Value, // u64 (>0) or token string
    pub(crate) token: String,
    pub(crate) lease: u64,
}

impl ResourceEditWriter {
    pub(crate) fn same_identity(&self, other: &Self) -> bool {
        self.view_id == other.view_id
            && self.window_id == other.window_id
            && self.generation == other.generation
            && self.token == other.token
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ResourceEditReceipt {
    pub(crate) outcome: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) tool_call_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) evidence_ref: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) observed_version: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ResourceEditOperation {
    pub(crate) draft_id: String,
    pub(crate) draft_revision: u64,
    pub(crate) target: ResourceEditTarget,
    pub(crate) provider_id: String,
    pub(crate) proposed_version: String,
    pub(crate) request_id: String,
    pub(crate) payload_hash: String,
    pub(crate) phase: String,
    pub(crate) created_at: String,
    pub(crate) updated_at: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) host_epoch: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) receipt: Option<ResourceEditReceipt>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ResourceTextSnapshot {
    pub(crate) id: String,
    pub(crate) target: ResourceEditTarget,
    pub(crate) version: String,
    pub(crate) created_at: String,
    pub(crate) purpose: String,
    pub(crate) availability: String,
    pub(crate) evidence_ref: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) tool_call_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) operation_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) artifact_ref: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ResourceWindowIdentity {
    pub(crate) view_id: String,
    pub(crate) window_id: String,
    pub(crate) generation: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ResourceEditSource {
    Document {
        reference: NormalizedDocReference,
        observed: ObservedVersion,
    },
    Native {
        identity: ResourceWindowIdentity,
        path: Option<String>,
        observed: ObservedVersion,
    },
}

impl ResourceEditSource {
    pub(crate) fn observed(&self) -> &ObservedVersion {
        match self {
            Self::Document { observed, .. } | Self::Native { observed, .. } => observed,
        }
    }

    pub(crate) fn to_json(&self) -> Value {
        match self {
            Self::Document {
                reference,
                observed,
            } => serde_json::json!({
                "kind": "document",
                "reference": reference,
                "observed": observed,
            }),
            Self::Native {
                identity,
                path,
                observed,
            } => {
                let mut obj = serde_json::json!({
                    "kind": "native",
                    "identity": identity,
                    "observed": observed,
                });
                if let Some(p) = path {
                    obj["path"] = serde_json::json!(p);
                }
                obj
            }
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PersistedManifest {
    pub(crate) schema_version: u64,
    pub(crate) workspace_id: String,
    pub(crate) revision: u64,
    pub(crate) drafts: Vec<DraftMetadata>,
    pub(crate) operations: Vec<ResourceEditOperation>,
    #[serde(default)]
    pub(crate) retired_operations: Vec<ResourceEditOperation>,
}

impl PersistedManifest {
    pub(crate) fn empty(workspace_id: &str) -> Self {
        Self {
            schema_version: 1,
            workspace_id: workspace_id.to_owned(),
            revision: 0,
            drafts: Vec::new(),
            operations: Vec::new(),
            retired_operations: Vec::new(),
        }
    }

    pub(crate) fn all_operations(&self) -> impl Iterator<Item = &ResourceEditOperation> {
        self.operations.iter().chain(self.retired_operations.iter())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct WriterBinding {
    pub(crate) draft_id: String,
    pub(crate) writer: ResourceEditWriter,
}

#[derive(Debug, Clone)]
pub(crate) struct ResourceEditState {
    pub(crate) workspace_id: String,
    pub(crate) host_epoch: String,
    pub(crate) revision: u64,
    pub(crate) drafts: Vec<ResourceTextDraft>,
    pub(crate) operations: Vec<ResourceEditOperation>,
    pub(crate) retired_operations: Vec<ResourceEditOperation>,
    pub(crate) writer_sequence: u64,
    pub(crate) writers: Vec<WriterBinding>,
}

// ---------------------------------------------------------------------------
// Execution Record & Postlude Types
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ResourceFileReplacePreview {
    pub(crate) kind: String,
    pub(crate) request_id: String,
    pub(crate) path: String,
    pub(crate) resource_id: String,
    pub(crate) expected_version: String,
    pub(crate) proposed_version: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) observed_version: Option<String>,
    pub(crate) status: String,
    pub(crate) outcome: String,
    pub(crate) effect_started: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) reason: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) permission_call_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) bytes_before: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) bytes_after: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) diff_preview: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) diff_preview_truncated: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) additions: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) deletions: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) preview_only: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ExecutionCallFact {
    pub(crate) tool_call_id: String,
    pub(crate) capability_id: String,
    pub(crate) tool_name: String,
    pub(crate) arguments_digest: String,
    pub(crate) occurred_at: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) permission_call_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ExecutionGrantFact {
    pub(crate) grant_id: String,
    pub(crate) tool_call_id: String,
    pub(crate) granted: bool,
    pub(crate) duration: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) scope: Option<Value>, // string or null
    pub(crate) decided_at: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) policy_revision: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ExecutionEvidenceFact {
    pub(crate) evidence_id: String,
    pub(crate) tool_call_id: String,
    pub(crate) summary: String,
    pub(crate) locale: String,
    pub(crate) returned_to_cloud: bool,
    pub(crate) data_level: String,
    pub(crate) redactions: Vec<String>,
    pub(crate) artifact_refs: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ExecutionResultFact {
    pub(crate) tool_call_id: String,
    pub(crate) status: String,
    pub(crate) completed_at: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) observation: Option<ResourceFileReplacePreview>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) blocked_reason: Option<String>,
    pub(crate) evidence: ExecutionEvidenceFact,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ResourceEditExecutionRecord {
    pub(crate) schema_version: u64,
    pub(crate) workspace_id: String,
    pub(crate) request_id: String,
    pub(crate) payload_hash: String,
    pub(crate) projection_id: String,
    pub(crate) session_id: String,
    pub(crate) call: ExecutionCallFact,
    pub(crate) grant: ExecutionGrantFact,
    pub(crate) result: ExecutionResultFact,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ResourceEditPostlude {
    pub(crate) schema_version: u64,
    pub(crate) request_id: String,
    pub(crate) payload_hash: String,
    pub(crate) completed_at: String,
    pub(crate) status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) reason: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) hook_final_decision: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) hooks: Option<Vec<Value>>,
}

// ---------------------------------------------------------------------------
// Canonical Payload Hash Serialization (matches JS JSON.stringify key order)
// ---------------------------------------------------------------------------

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct OperationPayloadForHash<'a> {
    draft_id: &'a str,
    draft_revision: u64,
    target: &'a ResourceEditTarget,
    provider_id: &'a str,
    proposed_version: &'a str,
}

pub(crate) fn operation_payload_json(
    draft_id: &str,
    draft_revision: u64,
    target: &ResourceEditTarget,
    provider_id: &str,
    proposed_version: &str,
) -> String {
    let payload = OperationPayloadForHash {
        draft_id,
        draft_revision,
        target,
        provider_id,
        proposed_version,
    };
    serde_json::to_string(&payload).unwrap_or_default()
}

pub(crate) fn operation_payload_hash(op: &ResourceEditOperation) -> String {
    let json = operation_payload_json(
        &op.draft_id,
        op.draft_revision,
        &op.target,
        &op.provider_id,
        &op.proposed_version,
    );
    sha256_prefixed(json.as_bytes())
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ReplaceArgPayload<'a> {
    request_id: &'a str,
    target: &'a ResourceEditTarget,
    content: &'a str,
    proposed_version: &'a str,
}

pub(crate) fn replace_argument_payload_json(
    request_id: &str,
    target: &ResourceEditTarget,
    content: &str,
    proposed_version: &str,
) -> String {
    let payload = ReplaceArgPayload {
        request_id,
        target,
        content,
        proposed_version,
    };
    serde_json::to_string(&payload).unwrap_or_default()
}

// ---------------------------------------------------------------------------
// Normalizers (strict key & invariant checks matching @peer-agent/protocol)
// ---------------------------------------------------------------------------

fn normalize_doc_reference_raw(
    raw: &Value,
    allow_relative_to: bool,
) -> Option<NormalizedDocReference> {
    let obj = raw.as_object()?;
    if !check_allowed_keys(
        obj,
        &[
            "workspaceId",
            "path",
            "relativeTo",
            "task",
            "kind",
            "expectedObservation",
            "revision",
        ],
    ) {
        return None;
    }
    if obj.get("revision").is_some_and(|v| !v.is_null()) {
        return None;
    }
    let workspace_id = obj.get("workspaceId")?.as_str()?;
    let path = obj.get("path")?.as_str()?;
    if !is_token(workspace_id) || !is_metadata_text(path, 8192) {
        return None;
    }
    if let Some(kind_v) = obj.get("kind") {
        let kind_s = kind_v.as_str()?;
        if kind_s != "file" {
            return None;
        }
    }
    let relative_to = match obj.get("relativeTo") {
        None => None,
        Some(v) => {
            if !allow_relative_to {
                return None;
            }
            let s = v.as_str()?;
            if !is_metadata_text(s, 8192) {
                return None;
            }
            Some(s.to_owned())
        }
    };
    let task = match obj.get("task") {
        None => None,
        Some(v) => {
            let tobj = v.as_object()?;
            if !check_allowed_keys(tobj, &["sessionId", "planId"]) {
                return None;
            }
            let session_id = tobj.get("sessionId")?.as_str()?;
            let plan_id = tobj.get("planId")?.as_str()?;
            if !is_token(session_id) || !is_token(plan_id) {
                return None;
            }
            Some(DocTaskRef {
                session_id: session_id.to_owned(),
                plan_id: plan_id.to_owned(),
            })
        }
    };
    let expected_observation = match obj.get("expectedObservation") {
        None => ObservedVersion {
            resource_id: String::new(),
            content_version: String::new(),
        },
        Some(v) => {
            let eobj = v.as_object()?;
            if !check_allowed_keys(eobj, &["resourceId", "contentVersion"]) {
                return None;
            }
            let resource_id = eobj.get("resourceId")?.as_str()?;
            if !is_digest(resource_id) {
                return None;
            }
            let content_version = match eobj.get("contentVersion") {
                None => String::new(),
                Some(cv) => {
                    let s = cv.as_str()?;
                    if !is_digest(s) {
                        return None;
                    }
                    s.to_owned()
                }
            };
            ObservedVersion {
                resource_id: resource_id.to_owned(),
                content_version,
            }
        }
    };
    Some(NormalizedDocReference {
        workspace_id: workspace_id.to_owned(),
        path: path.to_owned(),
        kind: "file".into(),
        relative_to,
        task,
        expected_observation,
    })
}

pub(crate) fn normalize_target(raw: &Value) -> Option<ResourceEditTarget> {
    let obj = raw.as_object()?;
    if !check_allowed_keys(obj, &["recipient", "reference", "base"]) {
        return None;
    }
    let rec_obj = obj.get("recipient")?.as_object()?;
    if !check_allowed_keys(rec_obj, &["workspaceId", "conversationId"]) {
        return None;
    }
    let workspace_id = rec_obj.get("workspaceId")?.as_str()?;
    let conversation_id = rec_obj.get("conversationId")?.as_str()?;
    if !is_token(workspace_id) || !is_token(conversation_id) {
        return None;
    }
    let base_obj = obj.get("base")?.as_object()?;
    if !check_allowed_keys(base_obj, &["resourceId", "contentVersion"]) {
        return None;
    }
    let resource_id = base_obj.get("resourceId")?.as_str()?;
    let content_version = base_obj.get("contentVersion")?.as_str()?;
    if !is_digest(resource_id) || !is_digest(content_version) {
        return None;
    }
    let mut reference = normalize_doc_reference_raw(obj.get("reference")?, false)?;
    if reference.workspace_id != workspace_id || !is_abs_path_syntax(&reference.path) {
        return None;
    }
    if !reference.expected_observation.resource_id.is_empty() {
        if reference.expected_observation.resource_id != resource_id {
            return None;
        }
        if !reference.expected_observation.content_version.is_empty()
            && reference.expected_observation.content_version != content_version
        {
            return None;
        }
    }
    let base = ObservedVersion {
        resource_id: resource_id.to_owned(),
        content_version: content_version.to_owned(),
    };
    reference.expected_observation = base.clone();
    Some(ResourceEditTarget {
        recipient: Recipient {
            workspace_id: workspace_id.to_owned(),
            conversation_id: conversation_id.to_owned(),
        },
        reference,
        base,
    })
}

pub(crate) fn normalize_source(raw: &Value) -> Option<ResourceEditSource> {
    let obj = raw.as_object()?;
    let obs_obj = obj.get("observed")?.as_object()?;
    if !check_allowed_keys(obs_obj, &["resourceId", "contentVersion"]) {
        return None;
    }
    let resource_id = obs_obj.get("resourceId")?.as_str()?;
    let content_version = obs_obj.get("contentVersion")?.as_str()?;
    if !is_digest(resource_id) || !is_digest(content_version) {
        return None;
    }
    let observed = ObservedVersion {
        resource_id: resource_id.to_owned(),
        content_version: content_version.to_owned(),
    };
    let kind = obj.get("kind")?.as_str()?;
    if kind == "document" {
        if !check_allowed_keys(obj, &["kind", "reference", "observed"]) {
            return None;
        }
        let mut reference = normalize_doc_reference_raw(obj.get("reference")?, true)?;
        if !reference.expected_observation.resource_id.is_empty() {
            if reference.expected_observation.resource_id != observed.resource_id {
                return None;
            }
            if !reference.expected_observation.content_version.is_empty()
                && reference.expected_observation.content_version != observed.content_version
            {
                return None;
            }
        }
        reference.expected_observation = observed.clone();
        return Some(ResourceEditSource::Document {
            reference,
            observed,
        });
    }
    if kind != "native" || !check_allowed_keys(obj, &["kind", "identity", "path", "observed"]) {
        return None;
    }
    let id_obj = obj.get("identity")?.as_object()?;
    if !check_allowed_keys(id_obj, &["viewId", "windowId", "generation"]) {
        return None;
    }
    let view_id = id_obj.get("viewId")?.as_str()?;
    let window_id = id_obj.get("windowId")?.as_str()?;
    let generation = id_obj.get("generation")?.as_u64()?;
    if !is_token(view_id) || !is_token(window_id) || generation < 1 {
        return None;
    }
    let path = match obj.get("path") {
        None => None,
        Some(v) => {
            let s = v.as_str()?;
            if !is_metadata_text(s, 8192) || !is_abs_path_syntax(s) {
                return None;
            }
            Some(s.to_owned())
        }
    };
    Some(ResourceEditSource::Native {
        identity: ResourceWindowIdentity {
            view_id: view_id.to_owned(),
            window_id: window_id.to_owned(),
            generation,
        },
        path,
        observed,
    })
}

pub(crate) fn normalize_handle(raw: &Value) -> Option<ResourceEditViewHandle> {
    let obj = raw.as_object()?;
    if !check_allowed_keys(obj, &["viewId", "windowId", "generation", "draftId"]) {
        return None;
    }
    let view_id = obj.get("viewId")?.as_str()?;
    let window_id = obj.get("windowId")?.as_str()?;
    let draft_id = obj.get("draftId")?.as_str()?;
    let generation = obj.get("generation")?.as_u64()?;
    if !is_token(view_id) || !is_token(window_id) || !is_token(draft_id) || generation < 1 {
        return None;
    }
    Some(ResourceEditViewHandle {
        view_id: view_id.to_owned(),
        window_id: window_id.to_owned(),
        generation,
        draft_id: draft_id.to_owned(),
    })
}

pub(crate) fn normalize_writer(raw: &Value) -> Option<ResourceEditWriter> {
    let obj = raw.as_object()?;
    if !check_allowed_keys(obj, &["viewId", "windowId", "generation", "token", "lease"]) {
        return None;
    }
    let view_id = obj.get("viewId")?.as_str()?;
    let window_id = obj.get("windowId")?.as_str()?;
    let token = obj.get("token")?.as_str()?;
    let lease = obj.get("lease")?.as_u64()?;
    let generation = obj.get("generation")?;
    let gen_ok =
        generation.as_str().is_some_and(is_token) || generation.as_u64().is_some_and(|n| n > 0);
    if !is_token(view_id) || !is_token(window_id) || !is_token(token) || lease < 1 || !gen_ok {
        return None;
    }
    Some(ResourceEditWriter {
        view_id: view_id.to_owned(),
        window_id: window_id.to_owned(),
        generation: generation.clone(),
        token: token.to_owned(),
        lease,
    })
}

pub(crate) fn normalize_receipt(raw: &Value) -> Option<ResourceEditReceipt> {
    let obj = raw.as_object()?;
    if !check_allowed_keys(
        obj,
        &["outcome", "toolCallId", "evidenceRef", "observedVersion"],
    ) {
        return None;
    }
    let outcome = obj.get("outcome")?.as_str()?;
    if !matches!(
        outcome,
        "applied" | "conflict" | "denied" | "cancelled" | "failed"
    ) {
        return None;
    }
    let tool_call_id = match obj.get("toolCallId") {
        None => None,
        Some(v) => {
            let s = v.as_str()?;
            if !is_metadata_text(s, 2048) {
                return None;
            }
            Some(s.to_owned())
        }
    };
    let evidence_ref = match obj.get("evidenceRef") {
        None => None,
        Some(v) => {
            let s = v.as_str()?;
            if !is_metadata_text(s, 2048) {
                return None;
            }
            Some(s.to_owned())
        }
    };
    if tool_call_id.is_some() != evidence_ref.is_some() {
        return None;
    }
    let observed_version = match obj.get("observedVersion") {
        None => None,
        Some(v) => {
            let s = v.as_str()?;
            if !is_digest(s) {
                return None;
            }
            Some(s.to_owned())
        }
    };
    if outcome == "applied"
        && (tool_call_id.is_none() || evidence_ref.is_none() || observed_version.is_none())
    {
        return None;
    }
    Some(ResourceEditReceipt {
        outcome: outcome.to_owned(),
        tool_call_id,
        evidence_ref,
        observed_version,
    })
}

pub(crate) fn normalize_operation(raw: &Value) -> Option<ResourceEditOperation> {
    let obj = raw.as_object()?;
    if !check_allowed_keys(
        obj,
        &[
            "requestId",
            "draftId",
            "draftRevision",
            "target",
            "providerId",
            "proposedVersion",
            "payloadHash",
            "createdAt",
            "updatedAt",
            "phase",
            "hostEpoch",
            "receipt",
        ],
    ) {
        return None;
    }
    let request_id = obj.get("requestId")?.as_str()?;
    let draft_id = obj.get("draftId")?.as_str()?;
    let draft_revision = obj.get("draftRevision")?.as_u64()?;
    let provider_id = obj.get("providerId")?.as_str()?;
    let proposed_version = obj.get("proposedVersion")?.as_str()?;
    let payload_hash = obj.get("payloadHash")?.as_str()?;
    let created_at = parse_iso_normalized(obj.get("createdAt")?.as_str()?)?;
    let updated_at = parse_iso_normalized(obj.get("updatedAt")?.as_str()?)?;
    let phase = obj.get("phase")?.as_str()?;
    if !is_token(request_id)
        || !is_token(draft_id)
        || !is_token(provider_id)
        || !is_digest(proposed_version)
        || !is_digest(payload_hash)
        || !matches!(phase, "prepared" | "running" | "uncertain" | "settled")
    {
        return None;
    }
    let host_epoch = match obj.get("hostEpoch") {
        None => None,
        Some(v) => {
            let s = v.as_str()?;
            if !is_token(s) {
                return None;
            }
            Some(s.to_owned())
        }
    };
    let target = normalize_target(obj.get("target")?)?;
    let receipt = match obj.get("receipt") {
        None => None,
        Some(v) => Some(normalize_receipt(v)?),
    };
    if matches!(phase, "running" | "uncertain") && host_epoch.is_none() {
        return None;
    }
    if phase == "prepared" && host_epoch.is_some() {
        return None;
    }
    if (phase == "settled") != receipt.is_some() {
        return None;
    }
    if receipt.as_ref().is_some_and(|r| {
        r.outcome == "applied" && r.observed_version.as_deref() != Some(proposed_version)
    }) {
        return None;
    }
    Some(ResourceEditOperation {
        draft_id: draft_id.to_owned(),
        draft_revision,
        target,
        provider_id: provider_id.to_owned(),
        proposed_version: proposed_version.to_owned(),
        request_id: request_id.to_owned(),
        payload_hash: payload_hash.to_owned(),
        phase: phase.to_owned(),
        created_at,
        updated_at,
        host_epoch,
        receipt,
    })
}

pub(crate) fn normalize_snapshot(raw: &Value) -> Option<ResourceTextSnapshot> {
    let obj = raw.as_object()?;
    if !check_allowed_keys(
        obj,
        &[
            "id",
            "target",
            "version",
            "createdAt",
            "purpose",
            "availability",
            "evidenceRef",
            "toolCallId",
            "operationId",
            "artifactRef",
        ],
    ) {
        return None;
    }
    let id = obj.get("id")?.as_str()?;
    let version = obj.get("version")?.as_str()?;
    let created_at = parse_iso_normalized(obj.get("createdAt")?.as_str()?)?;
    let purpose = obj.get("purpose")?.as_str()?;
    let availability = obj.get("availability")?.as_str()?;
    let evidence_ref = obj.get("evidenceRef")?.as_str()?;
    if !is_token(id)
        || !is_digest(version)
        || !matches!(purpose, "before" | "after" | "delivery")
        || !matches!(availability, "retained" | "cleaned")
        || !is_metadata_text(evidence_ref, 2048)
    {
        return None;
    }
    let tool_call_id = match obj.get("toolCallId") {
        None => None,
        Some(v) => {
            let s = v.as_str()?;
            if !is_metadata_text(s, 2048) {
                return None;
            }
            Some(s.to_owned())
        }
    };
    let operation_id = match obj.get("operationId") {
        None => None,
        Some(v) => {
            let s = v.as_str()?;
            if !is_token(s) {
                return None;
            }
            Some(s.to_owned())
        }
    };
    let artifact_ref = match obj.get("artifactRef") {
        None => None,
        Some(v) => {
            let s = v.as_str()?;
            if !is_metadata_text(s, 2048) {
                return None;
            }
            Some(s.to_owned())
        }
    };
    let target = normalize_target(obj.get("target")?)?;
    if purpose == "delivery" {
        if artifact_ref.is_none()
            || operation_id.is_some()
            || version != target.base.content_version
        {
            return None;
        }
    } else if operation_id.is_none()
        || tool_call_id.is_none()
        || artifact_ref.is_some()
        || (purpose == "before" && version != target.base.content_version)
    {
        return None;
    }
    Some(ResourceTextSnapshot {
        id: id.to_owned(),
        target,
        version: version.to_owned(),
        created_at,
        purpose: purpose.to_owned(),
        availability: availability.to_owned(),
        evidence_ref: evidence_ref.to_owned(),
        tool_call_id,
        operation_id,
        artifact_ref,
    })
}

pub(crate) fn execution_matches_operation(
    record: &ResourceEditExecutionRecord,
    op: &ResourceEditOperation,
) -> bool {
    if op.provider_id != RESOURCE_FILE_REPLACE_PROVIDER
        || op.request_id != record.request_id
        || op.target.recipient.workspace_id != record.workspace_id
        || op.payload_hash != record.payload_hash
    {
        return false;
    }
    let expected_session = op
        .target
        .reference
        .task
        .as_ref()
        .map(|t| t.session_id.as_str())
        .unwrap_or(op.target.recipient.conversation_id.as_str());
    if record.session_id != expected_session {
        return false;
    }
    if let Some(obs) = &record.result.observation
        && (obs.path != op.target.reference.path
            || obs.resource_id != op.target.base.resource_id
            || obs.expected_version != op.target.base.content_version
            || obs.proposed_version != op.proposed_version)
    {
        return false;
    }
    true
}

pub(crate) fn execution_receipt(
    record: &ResourceEditExecutionRecord,
    op: &ResourceEditOperation,
) -> Option<ResourceEditReceipt> {
    if !execution_matches_operation(record, op) {
        return None;
    }
    let outcome = record
        .result
        .observation
        .as_ref()
        .map(|o| o.outcome.as_str())
        .unwrap_or(if record.result.status == "cancelled" {
            "cancelled"
        } else {
            "denied"
        });
    if outcome == "uncertain" {
        return None;
    }
    Some(ResourceEditReceipt {
        outcome: outcome.to_owned(),
        tool_call_id: Some(record.call.tool_call_id.clone()),
        evidence_ref: Some(format!("tool-result://{}", record.call.tool_call_id)),
        observed_version: record
            .result
            .observation
            .as_ref()
            .and_then(|o| o.observed_version.clone()),
    })
}

// ---------------------------------------------------------------------------
// Manifest Recovery & Pure Reducer
// ---------------------------------------------------------------------------

pub(crate) fn validate_and_recover_manifest(
    raw: &Value,
    workspace_id: &str,
    host_epoch: &str,
) -> Option<PersistedManifest> {
    let obj = raw.as_object()?;
    if !check_allowed_keys(
        obj,
        &[
            "schemaVersion",
            "workspaceId",
            "revision",
            "drafts",
            "operations",
            "retiredOperations",
        ],
    ) {
        return None;
    }
    if obj.get("schemaVersion")?.as_u64()? != 1 || obj.get("workspaceId")?.as_str()? != workspace_id
    {
        return None;
    }
    let revision = obj.get("revision")?.as_u64()?;
    let raw_drafts = obj.get("drafts")?.as_array()?;
    let raw_ops = obj.get("operations")?.as_array()?;
    if raw_drafts.len() > RESOURCE_TEXT_DRAFT_LIMIT || raw_ops.len() > RESOURCE_EDIT_OPERATION_LIMIT
    {
        return None;
    }
    let raw_retired = match obj.get("retiredOperations") {
        None => &[][..],
        Some(v) => v.as_array()?.as_slice(),
    };
    if raw_retired.len() > RESOURCE_EDIT_RETIRED_LIMIT {
        return None;
    }

    let mut drafts = Vec::with_capacity(raw_drafts.len());
    let mut draft_ids = HashSet::new();
    let mut draft_targets = HashSet::new();
    for rd in raw_drafts {
        let dobj = rd.as_object()?;
        if !check_allowed_keys(
            dobj,
            &[
                "id",
                "target",
                "baseBlob",
                "textBlob",
                "revision",
                "createdAt",
                "updatedAt",
            ],
        ) {
            return None;
        }
        let id = dobj.get("id")?.as_str()?;
        let base_blob = dobj.get("baseBlob")?.as_str()?;
        let text_blob = dobj.get("textBlob")?.as_str()?;
        let rev = dobj.get("revision")?.as_u64()?;
        let created_at = parse_iso_normalized(dobj.get("createdAt")?.as_str()?)?;
        let updated_at = parse_iso_normalized(dobj.get("updatedAt")?.as_str()?)?;
        if !is_token(id) || !is_digest(base_blob) || !is_digest(text_blob) {
            return None;
        }
        let target = normalize_target(dobj.get("target")?)?;
        if target.recipient.workspace_id != workspace_id || target.base.content_version != base_blob
        {
            return None;
        }
        let target_key = serde_json::to_string(&target).ok()?;
        if !draft_ids.insert(id.to_owned()) || !draft_targets.insert(target_key) {
            return None;
        }
        drafts.push(DraftMetadata {
            id: id.to_owned(),
            target,
            revision: rev,
            created_at,
            updated_at,
            base_blob: base_blob.to_owned(),
            text_blob: text_blob.to_owned(),
        });
    }

    let mut operations = Vec::with_capacity(raw_ops.len());
    let mut retired_operations = Vec::with_capacity(raw_retired.len());
    let mut req_ids = HashSet::new();
    for ro in raw_ops {
        let mut op = normalize_operation(ro)?;
        if op.target.recipient.workspace_id != workspace_id
            || operation_payload_hash(&op) != op.payload_hash
            || !req_ids.insert(op.request_id.clone())
        {
            return None;
        }
        if op.phase == "running" && op.host_epoch.as_deref() != Some(host_epoch) {
            op.phase = "uncertain".into();
        }
        operations.push(op);
    }
    for ro in raw_retired {
        let op = normalize_operation(ro)?;
        if op.phase != "settled"
            || op.target.recipient.workspace_id != workspace_id
            || operation_payload_hash(&op) != op.payload_hash
            || !req_ids.insert(op.request_id.clone())
        {
            return None;
        }
        retired_operations.push(op);
    }

    // Cross-validate drafts & operations consistency.
    let all: Vec<&ResourceEditOperation> =
        operations.iter().chain(retired_operations.iter()).collect();
    for op in &all {
        if let Some(d) = drafts.iter().find(|d| d.id == op.draft_id)
            && (d.target != op.target || op.draft_revision > d.revision)
        {
            return None;
        }
        if all
            .iter()
            .any(|other| other.draft_id == op.draft_id && other.target != op.target)
        {
            return None;
        }
    }

    Some(PersistedManifest {
        schema_version: 1,
        workspace_id: workspace_id.to_owned(),
        revision,
        drafts,
        operations,
        retired_operations,
    })
}

pub(crate) enum ReduceEvent {
    Open {
        id: String,
        target: ResourceEditTarget,
        base_text: String,
    },
    Acquire {
        draft_id: String,
        view_id: String,
        window_id: String,
        generation: Value,
        token: String,
        takeover: bool,
    },
    Edit {
        draft_id: String,
        revision: u64,
        writer: ResourceEditWriter,
        text: String,
    },
    Discard {
        draft_id: String,
        revision: u64,
        writer: ResourceEditWriter,
    },
    Reserve {
        request_id: String,
        draft_id: String,
        revision: u64,
        writer: ResourceEditWriter,
        provider_id: String,
        proposed_version: String,
    },
    Archive {
        request_id: String,
    },
    Start {
        request_id: String,
        payload_hash: String,
    },
    Withdraw {
        request_id: String,
        payload_hash: String,
    },
    Uncertain {
        request_id: String,
        payload_hash: String,
    },
    Settle {
        request_id: String,
        receipt: ResourceEditReceipt,
    },
}

pub(crate) struct ReduceOutcome {
    pub(crate) state: ResourceEditState,
    pub(crate) persist: bool,
    pub(crate) draft: Option<ResourceTextDraft>,
    pub(crate) writer: Option<ResourceEditWriter>,
    pub(crate) operation: Option<ResourceEditOperation>,
    pub(crate) execute: Option<bool>,
}

pub(crate) fn reduce_resource_edit(
    mut state: ResourceEditState,
    event: ReduceEvent,
) -> Result<ReduceOutcome, &'static str> {
    let timestamp = now_iso();
    let finish = |mut next: ResourceEditState,
                  persist: bool,
                  draft: Option<ResourceTextDraft>,
                  writer: Option<ResourceEditWriter>,
                  operation: Option<ResourceEditOperation>,
                  execute: Option<bool>|
     -> Result<ReduceOutcome, &'static str> {
        if persist {
            next.revision = next
                .revision
                .checked_add(1)
                .ok_or("RESOURCE_EDIT_REVISION_LIMIT")?;
        }
        Ok(ReduceOutcome {
            state: next,
            persist,
            draft,
            writer,
            operation,
            execute,
        })
    };

    match event {
        ReduceEvent::Open {
            id,
            target,
            base_text,
        } => {
            if !is_token(&id)
                || target.recipient.workspace_id != state.workspace_id
                || !valid_resource_edit_text(&base_text)
                || sha256_prefixed(base_text.as_bytes()) != target.base.content_version
            {
                return Err("INVALID_RESOURCE_EDIT_DRAFT");
            }
            if let Some(with_id) = state.drafts.iter().find(|d| d.id == id) {
                if with_id.target != target {
                    return Err("RESOURCE_EDIT_ID_CONFLICT");
                }
            } else if state
                .operations
                .iter()
                .chain(state.retired_operations.iter())
                .any(|op| op.draft_id == id)
            {
                return Err("RESOURCE_EDIT_ID_CONFLICT");
            }
            if let Some(same) = state.drafts.iter().find(|d| d.target == target).cloned() {
                return finish(state, false, Some(same), None, None, None);
            }
            if state.drafts.len() >= RESOURCE_TEXT_DRAFT_LIMIT {
                return Err("RESOURCE_EDIT_DRAFT_LIMIT");
            }
            let draft = ResourceTextDraft {
                id,
                target,
                base_text: base_text.clone(),
                text: base_text,
                revision: 0,
                created_at: timestamp.clone(),
                updated_at: timestamp,
            };
            state.drafts.push(draft.clone());
            finish(state, true, Some(draft), None, None, None)
        }
        ReduceEvent::Archive { request_id } => {
            let Some(pos) = state
                .operations
                .iter()
                .position(|op| op.request_id == request_id)
            else {
                if state
                    .retired_operations
                    .iter()
                    .any(|op| op.request_id == request_id)
                {
                    return finish(state, false, None, None, None, None);
                }
                return Err("RESOURCE_EDIT_OPERATION_MISSING");
            };
            if state.operations[pos].phase != "settled" {
                return Err("RESOURCE_EDIT_OPERATION_PENDING");
            }
            if state.retired_operations.len() >= RESOURCE_EDIT_RETIRED_LIMIT {
                return Err("RESOURCE_EDIT_HISTORY_LIMIT");
            }
            let op = state.operations.remove(pos);
            state.retired_operations.push(op.clone());
            finish(state, true, None, None, Some(op), None)
        }
        ReduceEvent::Withdraw {
            request_id,
            payload_hash,
        } => {
            if let Some(op) = state
                .retired_operations
                .iter()
                .find(|op| op.request_id == request_id)
                .cloned()
            {
                if op.payload_hash != payload_hash {
                    return Err("RESOURCE_EDIT_ID_CONFLICT");
                }
                return finish(state, false, None, None, Some(op), None);
            }
            let Some(pos) = state
                .operations
                .iter()
                .position(|op| op.request_id == request_id)
            else {
                return Err("RESOURCE_EDIT_OPERATION_MISSING");
            };
            if state.operations[pos].payload_hash != payload_hash {
                return Err("RESOURCE_EDIT_ID_CONFLICT");
            }
            if state.operations[pos].phase == "settled" {
                let op = state.operations[pos].clone();
                return finish(state, false, None, None, Some(op), None);
            }
            if state.operations[pos].phase != "prepared" {
                return Err("RESOURCE_EDIT_OPERATION_PENDING");
            }
            state.operations[pos].phase = "settled".into();
            state.operations[pos].receipt = Some(ResourceEditReceipt {
                outcome: "cancelled".into(),
                tool_call_id: None,
                evidence_ref: None,
                observed_version: None,
            });
            state.operations[pos].updated_at = timestamp;
            let op = state.operations[pos].clone();
            finish(state, true, None, None, Some(op), None)
        }
        ReduceEvent::Uncertain {
            request_id,
            payload_hash,
        } => {
            if let Some(op) = state
                .retired_operations
                .iter()
                .find(|op| op.request_id == request_id)
                .cloned()
            {
                if op.payload_hash != payload_hash {
                    return Err("RESOURCE_EDIT_ID_CONFLICT");
                }
                return finish(state, false, None, None, Some(op), None);
            }
            let Some(pos) = state
                .operations
                .iter()
                .position(|op| op.request_id == request_id)
            else {
                return Err("RESOURCE_EDIT_OPERATION_MISSING");
            };
            if state.operations[pos].payload_hash != payload_hash {
                return Err("RESOURCE_EDIT_ID_CONFLICT");
            }
            if state.operations[pos].phase == "prepared" {
                return Err("RESOURCE_EDIT_NOT_STARTED");
            }
            if matches!(
                state.operations[pos].phase.as_str(),
                "settled" | "uncertain"
            ) {
                let op = state.operations[pos].clone();
                return finish(state, false, None, None, Some(op), None);
            }
            state.operations[pos].phase = "uncertain".into();
            state.operations[pos].updated_at = timestamp;
            let op = state.operations[pos].clone();
            finish(state, true, None, None, Some(op), None)
        }
        ReduceEvent::Start {
            request_id,
            payload_hash,
        } => {
            if let Some(op) = state
                .retired_operations
                .iter()
                .find(|op| op.request_id == request_id)
                .cloned()
            {
                if op.payload_hash != payload_hash {
                    return Err("RESOURCE_EDIT_ID_CONFLICT");
                }
                return finish(state, false, None, None, Some(op), Some(false));
            }
            let Some(pos) = state
                .operations
                .iter()
                .position(|op| op.request_id == request_id)
            else {
                return Err("RESOURCE_EDIT_OPERATION_MISSING");
            };
            if state.operations[pos].payload_hash != payload_hash {
                return Err("RESOURCE_EDIT_ID_CONFLICT");
            }
            let phase = state.operations[pos].phase.as_str();
            if phase == "uncertain"
                || (phase == "running"
                    && state.operations[pos].host_epoch.as_deref()
                        != Some(state.host_epoch.as_str()))
            {
                return Err("RESOURCE_EDIT_RESULT_UNCERTAIN");
            }
            if phase != "prepared" {
                let op = state.operations[pos].clone();
                return finish(state, false, None, None, Some(op), Some(false));
            }
            state.operations[pos].phase = "running".into();
            state.operations[pos].host_epoch = Some(state.host_epoch.clone());
            state.operations[pos].updated_at = timestamp;
            let op = state.operations[pos].clone();
            finish(state, true, None, None, Some(op), Some(true))
        }
        ReduceEvent::Settle {
            request_id,
            receipt,
        } => {
            if let Some(op) = state
                .retired_operations
                .iter()
                .find(|op| op.request_id == request_id)
                .cloned()
            {
                if receipt.outcome == "applied"
                    && receipt.observed_version.as_deref() != Some(op.proposed_version.as_str())
                {
                    return Err("INVALID_RESOURCE_EDIT_RECEIPT");
                }
                return if op.receipt.as_ref() == Some(&receipt) {
                    finish(state, false, None, None, Some(op), None)
                } else {
                    Err("RESOURCE_EDIT_RECEIPT_CONFLICT")
                };
            }
            let Some(pos) = state
                .operations
                .iter()
                .position(|op| op.request_id == request_id)
            else {
                return Err("RESOURCE_EDIT_OPERATION_MISSING");
            };
            if receipt.outcome == "applied"
                && receipt.observed_version.as_deref()
                    != Some(state.operations[pos].proposed_version.as_str())
            {
                return Err("INVALID_RESOURCE_EDIT_RECEIPT");
            }
            if state.operations[pos].phase == "settled" {
                return if state.operations[pos].receipt.as_ref() == Some(&receipt) {
                    let op = state.operations[pos].clone();
                    finish(state, false, None, None, Some(op), None)
                } else {
                    Err("RESOURCE_EDIT_RECEIPT_CONFLICT")
                };
            }
            if state.operations[pos].phase == "prepared" {
                return Err("RESOURCE_EDIT_NOT_STARTED");
            }
            state.operations[pos].phase = "settled".into();
            state.operations[pos].receipt = Some(receipt);
            state.operations[pos].updated_at = timestamp;
            let op = state.operations[pos].clone();
            finish(state, true, None, None, Some(op), None)
        }
        ReduceEvent::Acquire {
            draft_id,
            view_id,
            window_id,
            generation,
            token,
            takeover,
        } => {
            let Some(draft) = state.drafts.iter().find(|d| d.id == draft_id).cloned() else {
                return Err("RESOURCE_EDIT_DRAFT_MISSING");
            };
            let next_lease = state
                .writer_sequence
                .checked_add(1)
                .ok_or("INVALID_RESOURCE_EDIT_WRITER")?;
            if !is_token(&view_id) || !is_token(&window_id) || !is_token(&token) {
                return Err("INVALID_RESOURCE_EDIT_WRITER");
            }
            let candidate = ResourceEditWriter {
                view_id,
                window_id,
                generation,
                token,
                lease: next_lease,
            };
            if let Some(binding) = state.writers.iter().find(|w| w.draft_id == draft.id) {
                if binding.writer.same_identity(&candidate) {
                    let existing = binding.writer.clone();
                    return finish(state, false, Some(draft), Some(existing), None, None);
                }
                if !takeover {
                    return Err("RESOURCE_EDIT_WRITER_BUSY");
                }
            }
            state.writer_sequence = next_lease;
            state.writers.retain(|w| w.draft_id != draft.id);
            state.writers.push(WriterBinding {
                draft_id: draft.id.clone(),
                writer: candidate.clone(),
            });
            finish(state, false, Some(draft), Some(candidate), None, None)
        }
        ReduceEvent::Reserve {
            request_id,
            draft_id,
            revision,
            writer,
            provider_id,
            proposed_version,
        } => {
            let Some(draft) = state.drafts.iter().find(|d| d.id == draft_id).cloned() else {
                return Err("RESOURCE_EDIT_DRAFT_MISSING");
            };
            let binding_ok = state
                .writers
                .iter()
                .any(|w| w.draft_id == draft.id && w.writer == writer);
            if !binding_ok {
                return Err("RESOURCE_EDIT_STALE_WRITER");
            }
            if !is_token(&request_id) || !is_token(&provider_id) || !is_digest(&proposed_version) {
                return Err("INVALID_RESOURCE_EDIT_OPERATION");
            }
            if let Some(prior) = state
                .operations
                .iter()
                .chain(state.retired_operations.iter())
                .find(|op| op.request_id == request_id)
                .cloned()
            {
                return if prior.draft_id == draft.id
                    && prior.draft_revision == revision
                    && prior.provider_id == provider_id
                    && prior.proposed_version == proposed_version
                    && prior.target == draft.target
                {
                    finish(state, false, None, None, Some(prior), Some(false))
                } else {
                    Err("RESOURCE_EDIT_ID_CONFLICT")
                };
            }
            let pending_conflict = state.operations.iter().any(|op| {
                op.phase != "settled"
                    && (op.target.base.resource_id == draft.target.base.resource_id
                        || op.target.reference.path == draft.target.reference.path)
                    && (op.phase != "uncertain"
                        || op.draft_id == draft.id
                        || op.target.base.content_version == draft.target.base.content_version)
            });
            if pending_conflict {
                return Err("RESOURCE_EDIT_OPERATION_PENDING");
            }
            if draft.revision != revision {
                return Err("RESOURCE_EDIT_DRAFT_CONFLICT");
            }
            if sha256_prefixed(draft.text.as_bytes()) != proposed_version {
                return Err("RESOURCE_EDIT_PAYLOAD_CHANGED");
            }
            if state.operations.len() >= RESOURCE_EDIT_OPERATION_LIMIT {
                return Err("RESOURCE_EDIT_OPERATION_LIMIT");
            }
            let payload_str = operation_payload_json(
                &draft.id,
                draft.revision,
                &draft.target,
                &provider_id,
                &proposed_version,
            );
            let operation = ResourceEditOperation {
                draft_id: draft.id.clone(),
                draft_revision: draft.revision,
                target: draft.target.clone(),
                provider_id,
                proposed_version,
                request_id,
                payload_hash: sha256_prefixed(payload_str.as_bytes()),
                phase: "prepared".into(),
                created_at: timestamp.clone(),
                updated_at: timestamp,
                host_epoch: None,
                receipt: None,
            };
            state.operations.push(operation.clone());
            finish(state, true, None, None, Some(operation), Some(false))
        }
        ReduceEvent::Discard {
            draft_id,
            revision,
            writer,
        } => {
            let Some(pos) = state.drafts.iter().position(|d| d.id == draft_id) else {
                return Err("RESOURCE_EDIT_DRAFT_MISSING");
            };
            let binding_ok = state
                .writers
                .iter()
                .any(|w| w.draft_id == draft_id && w.writer == writer);
            if !binding_ok {
                return Err("RESOURCE_EDIT_STALE_WRITER");
            }
            if state.drafts[pos].revision != revision {
                return Err("RESOURCE_EDIT_DRAFT_CONFLICT");
            }
            if state
                .operations
                .iter()
                .any(|op| op.draft_id == draft_id && op.phase != "settled")
            {
                return Err("RESOURCE_EDIT_OPERATION_PENDING");
            }
            state.drafts.remove(pos);
            state.writers.retain(|w| w.draft_id != draft_id);
            finish(state, true, None, None, None, None)
        }
        ReduceEvent::Edit {
            draft_id,
            revision,
            writer,
            text,
        } => {
            let Some(pos) = state.drafts.iter().position(|d| d.id == draft_id) else {
                return Err("RESOURCE_EDIT_DRAFT_MISSING");
            };
            let binding_ok = state
                .writers
                .iter()
                .any(|w| w.draft_id == draft_id && w.writer == writer);
            if !binding_ok {
                return Err("RESOURCE_EDIT_STALE_WRITER");
            }
            if state.drafts[pos].revision != revision {
                return Err("RESOURCE_EDIT_DRAFT_CONFLICT");
            }
            if !valid_resource_edit_text(&text) {
                return Err("INVALID_RESOURCE_EDIT_TEXT");
            }
            if state.drafts[pos].text == text {
                let d = state.drafts[pos].clone();
                return finish(state, false, Some(d), None, None, None);
            }
            let next_rev = state.drafts[pos]
                .revision
                .checked_add(1)
                .ok_or("INVALID_RESOURCE_EDIT_TEXT")?;
            state.drafts[pos].text = text;
            state.drafts[pos].revision = next_rev;
            state.drafts[pos].updated_at = timestamp;
            let d = state.drafts[pos].clone();
            finish(state, true, Some(d), None, None, None)
        }
    }
}

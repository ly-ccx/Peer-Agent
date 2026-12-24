//! Attempt-local events. No authority, storage handles or vendor frames.
use crate::runtime_harness::RuntimeKind;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DriverEventEnvelope {
    pub attempt_id: String,
    pub turn_id: Option<String>,
    pub seq: u64,
    pub occurred_at_ms: u64,
    pub event: DriverEvent,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(
    tag = "type",
    rename_all = "snake_case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum DriverEvent {
    Started {
        native_session_id: Option<String>,
        resumed: bool,
        runtime_kind: RuntimeKind,
        manifest_id: String,
        instance_id: String,
        effective_model: Option<String>,
        effective_effort: Option<String>,
    },
    ContentDelta {
        channel: ContentChannel,
        text: String,
        item_id: Option<String>,
    },
    ToolCallRequested {
        call_id: String,
        tool_name: String,
        arguments_preview: Option<crate::RawVendorPayload>,
        approval_needed: Option<DriverApprovalPrompt>,
    },
    ToolCallCompleted {
        call_id: String,
        tool_name: String,
        outcome: ToolCallOutcome,
        result_preview: Option<String>,
        error: Option<crate::RawVendorPayload>,
        duration_ms: Option<u64>,
    },
    UsageReported {
        uncached_input_tokens: Option<u64>,
        cache_read_tokens: Option<u64>,
        cache_write_tokens: Option<u64>,
        output_tokens: Option<u64>,
        accounting_mode: UsageAccountingMode,
        context_used: Option<u64>,
        context_window: Option<u64>,
        is_final: bool,
    },
    ArtifactEmitted {
        artifact_id: String,
        kind: ArtifactKind,
        path: Option<String>,
        mime_type: Option<String>,
        sha256: Option<String>,
        bytes: Option<u64>,
    },
    Finished {
        outcome: DriverTerminalOutcome,
        stop_proof: Option<DriverStopProof>,
        summary: Option<String>,
    },
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ContentChannel {
    Text,
    Reasoning,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolCallOutcome {
    Succeeded,
    Failed,
    Denied,
    Cancelled,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UsageAccountingMode {
    InclusiveCache,
    SeparateCache,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ArtifactKind {
    File,
    Patch,
    Report,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "status",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
pub enum DriverTerminalOutcome {
    Completed,
    Cancelled,
    Failed {
        code: String,
        retryable: bool,
        effect_uncertainty: bool,
    },
    OutcomeUnknown {
        reason: String,
    },
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DriverApprovalPrompt {
    pub request_id: String,
    pub summary: String,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DriverStopProof {
    pub pid: Option<u32>,
    pub start_identity: Option<String>,
    pub exit_code: Option<i32>,
    pub stopped: bool,
}

impl UsageAccountingMode {
    pub fn uncached(
        self,
        input: Option<u64>,
        read: Option<u64>,
        write: Option<u64>,
    ) -> Option<u64> {
        crate::NormalizedTokenUsage {
            input_tokens: input,
            cache_read_tokens: read,
            cache_write_tokens: write,
            accounting_mode: match self {
                Self::InclusiveCache => crate::AccountingMode::IncludesCache,
                Self::SeparateCache => crate::AccountingMode::ExcludesCache,
            },
            ..Default::default()
        }
        .uncached_input()
    }
}

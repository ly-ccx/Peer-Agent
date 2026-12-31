//! Side-effect-free reconciliation. No content, authority, or retry payload.
use crate::worker_delivery::WorkerDeliveryTargetKind;
use serde::{Deserialize, Serialize};

/// Exact format offer in core.initialize. No change to the global version.
pub const ADMISSION_QUERY: &str = "deliveryReceipt.desktopAdmission";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum OriginalMethod {
    #[serde(rename = "project.bot.submitInput")]
    Input,
    #[serde(rename = "worker.delivery.send")]
    Worker,
    #[serde(rename = "worker.queue.action")]
    Action,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ReceiptQuery {
    pub workspace_id: String,
    pub registration_id: String,
    pub target_kind: WorkerDeliveryTargetKind,
    pub target_id: String,
    pub method: OriginalMethod,
    pub operation_id: String,
}

impl ReceiptQuery {
    pub fn valid(&self) -> bool {
        [&self.workspace_id, &self.registration_id, &self.target_id, &self.operation_id]
            .iter().all(|s| !s.is_empty() && s.trim() == s.as_str() && !s.chars().any(char::is_control))
            && (self.method != OriginalMethod::Input || self.target_kind == WorkerDeliveryTargetKind::MainChat)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "coverage", rename_all = "camelCase", deny_unknown_fields)]
pub enum QueueObservation {
    Unknown,
    Complete {
        // Decimal string avoids lossy JS numbers above 2^53.
        #[serde(rename = "stateRevision")]
        state_revision: String,
        queued: u32,
    },
}

impl QueueObservation {
    pub fn revision(&self) -> Option<i64> {
        match self {
            Self::Complete { state_revision, .. } => state_revision.parse::<i64>().ok()
                .filter(|v| *v > 0 && v.to_string() == *state_revision),
            Self::Unknown => None,
        }
    }

    pub fn valid(&self) -> bool {
        matches!(self, Self::Unknown) || self.revision().is_some()
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "stage", rename_all = "camelCase", deny_unknown_fields)]
pub enum AdmissionEvidence {
    Unconfirmed,
    // Neither a delivery confirmation nor a permission to re-submit.
    Recorded {
        #[serde(rename = "attemptId")]
        attempt_id: String,
        current: QueueObservation,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AdmissionReceipt {
    pub original: ReceiptQuery,
    pub evidence: AdmissionEvidence,
}

impl AdmissionReceipt {
    pub fn matches(&self, query: &ReceiptQuery) -> bool {
        self.original == *query && query.valid() && match &self.evidence {
            AdmissionEvidence::Unconfirmed => true,
            AdmissionEvidence::Recorded { attempt_id, current } => {
                query.method == OriginalMethod::Input && !attempt_id.is_empty()
                    && attempt_id.trim() == attempt_id
                    && !attempt_id.chars().any(char::is_control) && current.valid()
            }
        }
    }
}

/// The offered old method now names the original registration and logical
/// thread. This selects its payload format, never its execution authority.
pub const SCOPED_INPUT: &str = "deliveryReceipt.scopedInput";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScopedInputRequest {
    pub registration_id: String,
    pub conversation_id: String,
    #[serde(flatten)]
    pub input: crate::conversation::SubmitInputRequest,
}

/// Scoped response for a new direct-only input rejected before handoff.
/// Never infer this from a generic conflict, timeout, or the UI's busy flag.
pub const DIRECT_BUSY: &str = "CONVERSATION_DIRECT_BUSY";
/// A scoped refusal before admission preserves the whole editor.
pub const QUEUE_ATTACHMENT_UNAVAILABLE: &str = "QUEUE_ATTACHMENT_UNAVAILABLE";
pub const QUEUE_QUOTE_UNAVAILABLE: &str = "QUEUE_QUOTE_UNAVAILABLE";
/// Directory selection no longer matches its authoritative local record.
pub const FOLDER_UNAVAILABLE: &str = "FOLDER_REFERENCE_UNAVAILABLE";
pub const FOLDER_MAIN_ONLY: &str = "FOLDER_MAIN_CHAT_ONLY";

pub struct ScopedInput;
impl crate::RpcEndpoint for ScopedInput {
    const METHOD: &'static str = crate::registry::PROJECT_BOT_SUBMIT_INPUT;
    type Request = ScopedInputRequest;
    type Response = crate::conversation::SubmitInputResponse;
}

mod followup;
pub use followup::*;
mod queue_control;
pub use queue_control::*;

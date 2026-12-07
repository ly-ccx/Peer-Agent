//! Shared task dossier review and delivery identities (ADR 147).

use serde::{Deserialize, Serialize};

pub const MAX_MATTER_CRITERIA: usize = 8;
pub const MAX_DECISION_OPTIONS: usize = 5;

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum MatterStatus {
    Pending,
    InProgress,
    Waiting,
    Delivered,
    Cancelled,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MatterWaitInput {
    pub reason: String,
    pub wake_source: Option<String>,
    pub external_ref: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MatterWaitState {
    pub reason: String,
    pub wake_source: Option<String>,
    pub external_ref: Option<String>,
    pub since: String,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum MatterExternalLinkKind {
    Pr,
    Ci,
    Wait,
    Issue,
    Deliverable,
    Url,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MatterExternalLinkInput {
    pub kind: MatterExternalLinkKind,
    pub label: String,
    pub url: String,
    pub state: String,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MatterExternalLink {
    #[serde(flatten)]
    pub link: MatterExternalLinkInput,
    pub updated_at: String,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
pub enum MatterClosingBlocker {
    ExternalWait {
        reason: String,
    },
    ActiveRun {
        session_id: String,
        follow_up_epoch: u64,
        state: String,
    },
    PendingSettlement,
    PendingDecision {
        request_id: String,
    },
    PendingApproval,
    UnmetCriterion {
        criterion_id: String,
        text: String,
    },
    MissingAcceptance,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum MatterReviewCandidate {
    Run(MatterResultVersion),
    Other(MatterNonRunCandidate),
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MatterResultVersion {
    pub session_id: String,
    pub follow_up_epoch: u64,
    pub result_revision: String,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum MatterNonRunCandidate {
    Direct {
        #[serde(rename = "evidenceRefs")]
        evidence_refs: Vec<String>,
    },
    Waivers,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum MatterReviewStatus {
    Met,
    Open,
    Waived,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MatterCriterionReview {
    pub criterion_id: String,
    pub status: MatterReviewStatus,
    #[serde(default)]
    pub evidence_refs: Vec<String>,
    pub summary: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub waiver_receipt_ref: Option<String>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MatterReviewRequest {
    pub candidate: MatterReviewCandidate,
    pub criteria: Vec<MatterCriterionReview>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MatterOwner {
    pub matter_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub matter_number: Option<u64>,
    pub follow_up_epoch: u64,
    pub run_available: bool,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MatterPullRequestLink {
    pub review_id: String,
    pub evidence_ref: String,
}

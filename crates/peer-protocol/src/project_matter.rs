//! Shared task dossier review and delivery identities (ADR 147).

use serde::{Deserialize, Serialize};

pub const MAX_MATTER_CRITERIA: usize = 8;
pub const MAX_DECISION_OPTIONS: usize = 5;

/// The phase known to the host when a Matter execution failed.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum MatterFailureStage {
    Preflight,
    Launch,
    Execution,
    Verification,
    Cancelled,
    OutcomeUnknown,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkerCheckoutFailure {
    ParentConversationMissing,
    ParentConversationOwnerMismatch,
    ParentConversationUntrusted,
    MatterBindingMismatch,
    WorktreeRootUnmanaged,
    WorktreeGitMissing,
    WorktreeIdentityMismatch,
    ScopeMismatch,
    LeaseChanged,
}

impl WorkerCheckoutFailure {
    pub const CODE: &'static str = "runtime_checkout_unverified";

    pub fn summary(self) -> &'static str {
        match self {
            Self::ParentConversationMissing => "The dispatch conversation is unavailable.",
            Self::ParentConversationOwnerMismatch => {
                "The dispatch conversation belongs to another Bot or workspace."
            }
            Self::ParentConversationUntrusted => "The dispatch conversation was not verified.",
            Self::MatterBindingMismatch => {
                "The dispatch conversation is not bound to this Matter run."
            }
            Self::WorktreeRootUnmanaged => {
                "The execution directory is outside the managed worktree root."
            }
            Self::WorktreeGitMissing => {
                "The execution directory has no linked Git worktree marker."
            }
            Self::WorktreeIdentityMismatch => {
                "The managed worktree identity could not be verified."
            }
            Self::ScopeMismatch => "The Worker execution scope could not be verified.",
            Self::LeaseChanged => "The host execution lease expired or changed.",
        }
    }
}

/// Safe scope and category supplied by the host approval bridge.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MatterWorkerDenial {
    pub denial_reason_code: String,
    pub denied_tool: String,
}

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MatterRunFailure {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failure_stage: Option<MatterFailureStage>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failure_reason_code: Option<WorkerCheckoutFailure>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delivery_reason_code: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delivery_report_bytes: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failure_summary: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worker_denial: Option<MatterWorkerDenial>,
}

impl From<WorkerCheckoutFailure> for MatterRunFailure {
    fn from(reason: WorkerCheckoutFailure) -> Self {
        Self {
            failure_stage: Some(MatterFailureStage::Preflight),
            failure_reason_code: Some(reason),
            delivery_reason_code: None,
            delivery_report_bytes: None,
            failure_summary: Some(reason.summary().into()),
            worker_denial: None,
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum MatterFailureTransition {
    Failed,
    Blocked,
    OutcomeUnknown,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MatterRunFailureReceipt {
    pub matter_id: String,
    pub number: u64,
    pub title: String,
    pub transition: MatterFailureTransition,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failure_code: Option<String>,
    #[serde(flatten)]
    pub diagnostic: MatterRunFailure,
}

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

/// Host fact, independent of acceptance. Only committed finalizations carry a reply.
#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MatterVerificationReceipt {
    pub matter_id: String,
    pub number: u64,
    pub title: String,
    #[serde(flatten)]
    pub result: MatterResultVersion,
    pub brief_revision: u64,
    pub no_code_changes: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reply_message_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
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

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum MatterLifecycleState {
    Queued,
    Working,
    WaitingInput,
    InReview,
    Done,
    Cancelled,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum MatterReviewPhase {
    Submitting,
    Verifying,
    AwaitingReview,
    Reviewing,
    AwaitingConfirmation,
    NeedsOwnerDecision,
    RevisionRequested,
    Delivered,
    ReviewFailed,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum MatterWaitingOn {
    TargetRepository,
    ParentBot,
    Owner,
    External,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MatterArtifactPointer {
    pub kind: String,
    pub relative_path: String,
    pub sha256: String,
    pub bytes: u64,
    pub version: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_id: Option<String>,
    pub created_at: String,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MatterDiffSummary {
    pub diff_status: String,
    pub files_changed: u64,
    pub insertions: u64,
    pub deletions: u64,
    pub truncated: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub diff_path: Option<String>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MatterEventEntry {
    pub matter_id: String,
    pub seq: i64,
    pub event_id: String,
    pub kind: String,
    pub author_role: String,
    pub author_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reply_to_event_id: Option<String>,
    pub blocking: bool,
    pub body: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub payload_json: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub artifact_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub artifact_sha256: Option<String>,
    pub created_at: String,
}

/// Single authority for list and detail. Stored `status` stays the five-value
/// dossier status; this projection adds who the Matter is waiting on.
pub fn derive_matter_lifecycle(
    doc: &serde_json::Value,
    runs: &[serde_json::Value],
    open_events: &[serde_json::Value],
) -> (MatterLifecycleState, Option<MatterWaitingOn>) {
    let status = doc["status"].as_str().unwrap_or("pending");
    if status == "cancelled" {
        return (MatterLifecycleState::Cancelled, None);
    }
    if status == "delivered" {
        return (MatterLifecycleState::Done, None);
    }
    if let Some(waiting) = waiting_from_events(open_events) {
        return (MatterLifecycleState::WaitingInput, Some(waiting));
    }
    if doc["needsYou"] == true || unresolved_owner_decision(doc) {
        return (
            MatterLifecycleState::WaitingInput,
            Some(MatterWaitingOn::Owner),
        );
    }
    let latest = runs.first();
    if latest.is_some_and(|run| {
        matches!(
            run["hostStatus"].as_str(),
            Some("awaiting_approval" | "waiting_user")
        )
    }) {
        return (
            MatterLifecycleState::WaitingInput,
            Some(MatterWaitingOn::Owner),
        );
    }
    if (status != "waiting" || doc["waiting"]["source"]["kind"] == "worker_coordination")
        && doc["activeRunId"].as_str().is_none_or(str::is_empty)
        && latest.is_some_and(|run| run["hostStatus"] == "cancelled" || run["state"] == "cancelled")
    {
        return (MatterLifecycleState::Cancelled, None);
    }
    if latest.is_some_and(|run| {
        run["nextAction"] == "retry-isolation"
            || matches!(
                run["blockReason"].as_str(),
                Some("needs-target" | "worktree_root_obstructed")
            )
            || run["failureCode"] == "needs-target"
            || run["deliveryBinding"]["isolationDiagnostic"]["reasonCode"] == "needs-target"
    }) {
        return (
            MatterLifecycleState::WaitingInput,
            Some(MatterWaitingOn::TargetRepository),
        );
    }
    if status == "waiting" {
        return (
            MatterLifecycleState::WaitingInput,
            Some(waiting_from_source(doc)),
        );
    }
    if matches!(
        latest.and_then(|run| run["hostStatus"].as_str()),
        Some("result_ready" | "verifying")
    ) {
        return (MatterLifecycleState::InReview, None);
    }
    if latest.is_some_and(|run| {
        run["hostStatus"] == "waiting_agent" || run["blockReason"] == "waiting_parent_agent"
    }) {
        return (
            MatterLifecycleState::WaitingInput,
            Some(MatterWaitingOn::ParentBot),
        );
    }
    // A stopped run is not a live execution. WaitingInput without a role keeps
    // it out of Working; the desktop maps the failed host status to blocked.
    if latest.is_some_and(run_stopped) {
        return (MatterLifecycleState::WaitingInput, None);
    }
    let run_state = latest.and_then(|run| run["state"].as_str());
    if status == "in_progress"
        || matches!(run_state, Some("running" | "queued"))
        || matches!(
            latest.and_then(|run| run["hostStatus"].as_str()),
            Some("running")
        )
    {
        return (MatterLifecycleState::Working, None);
    }
    (MatterLifecycleState::Queued, None)
}

/// Non-running states for the latest run must never project as `Working`.
fn run_stopped(run: &serde_json::Value) -> bool {
    matches!(
        run["hostStatus"].as_str(),
        Some(
            "failed"
                | "verification_failed"
                | "blocked"
                | "unknown"
                | "interrupted"
                | "awaiting_outcome"
                | "paused"
                | "cancelled"
        )
    ) || matches!(
        run["state"].as_str(),
        Some(
            "failed"
                | "verification_failed"
                | "blocked"
                | "unknown"
                | "interrupted"
                | "awaiting_outcome"
                | "paused"
                | "cancelled"
        )
    )
}

fn unresolved_owner_decision(doc: &serde_json::Value) -> bool {
    let decision = &doc["needsYouDecision"];
    decision.is_object()
        && decision
            .get("resolvedAt")
            .and_then(serde_json::Value::as_str)
            .is_none()
        && !decision
            .get("resolution")
            .is_some_and(|value| !value.is_null())
}

fn waiting_from_source(doc: &serde_json::Value) -> MatterWaitingOn {
    match doc["waiting"]["source"]["kind"].as_str() {
        Some("user_decision" | "host_approval") => MatterWaitingOn::Owner,
        Some("worker_coordination") => MatterWaitingOn::ParentBot,
        _ => MatterWaitingOn::External,
    }
}

fn waiting_from_events(events: &[serde_json::Value]) -> Option<MatterWaitingOn> {
    let mut ordered: Vec<&serde_json::Value> = events.iter().collect();
    ordered.sort_by_key(|event| std::cmp::Reverse(event["seq"].as_i64().unwrap_or(0)));
    ordered.into_iter().find_map(|event| {
        if event.get("blocking").and_then(serde_json::Value::as_bool) == Some(false) {
            return None;
        }
        match event["kind"].as_str() {
            Some("needs_you") => Some(MatterWaitingOn::Owner),
            Some("question" | "revision_request") => Some(MatterWaitingOn::ParentBot),
            _ => None,
        }
    })
}

#[cfg(test)]
mod lifecycle_tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn six_states_and_waiting_on_share_one_derivation() {
        let pending = json!({"status":"pending","needsYou":false});
        assert_eq!(
            derive_matter_lifecycle(&pending, &[], &[]),
            (MatterLifecycleState::Queued, None)
        );
        assert_eq!(
            derive_matter_lifecycle(&json!({"status":"in_progress"}), &[], &[]),
            (MatterLifecycleState::Working, None)
        );
        for status in ["result_ready", "verifying"] {
            assert_eq!(
                derive_matter_lifecycle(&pending, &[json!({"hostStatus":status})], &[]),
                (MatterLifecycleState::InReview, None)
            );
        }
        assert_eq!(
            derive_matter_lifecycle(&json!({"status":"delivered"}), &[], &[]),
            (MatterLifecycleState::Done, None)
        );
        assert_eq!(
            derive_matter_lifecycle(&json!({"status":"cancelled"}), &[], &[]),
            (MatterLifecycleState::Cancelled, None)
        );
        assert_eq!(
            derive_matter_lifecycle(&json!({"status":"pending","needsYou":true}), &[], &[]),
            (
                MatterLifecycleState::WaitingInput,
                Some(MatterWaitingOn::Owner)
            )
        );
        assert_eq!(
            derive_matter_lifecycle(
                &json!({"status":"waiting","waiting":{"source":{"kind":"worker_coordination"}}}),
                &[],
                &[]
            ),
            (
                MatterLifecycleState::WaitingInput,
                Some(MatterWaitingOn::ParentBot)
            )
        );
        assert_eq!(
            derive_matter_lifecycle(
                &json!({"status":"waiting","waiting":{"source":{"kind":"external"}}}),
                &[],
                &[]
            ),
            (
                MatterLifecycleState::WaitingInput,
                Some(MatterWaitingOn::External)
            )
        );
        assert_eq!(
            derive_matter_lifecycle(
                &json!({"status":"in_progress"}),
                &[json!({"hostStatus":"running"})],
                &[json!({"kind":"question","blocking":true,"seq":2})]
            ),
            (
                MatterLifecycleState::WaitingInput,
                Some(MatterWaitingOn::ParentBot)
            )
        );
    }

    #[test]
    fn a_stopped_run_is_not_working_and_a_draft_without_runs_stays_queued() {
        let pending = json!({"status":"pending"});
        assert_eq!(
            derive_matter_lifecycle(&pending, &[], &[]),
            (MatterLifecycleState::Queued, None)
        );
        for host_status in [
            "failed",
            "verification_failed",
            "unknown",
            "interrupted",
            "awaiting_outcome",
            "paused",
        ] {
            let stopped = derive_matter_lifecycle(
                &json!({"status":"in_progress"}),
                &[json!({"hostStatus": host_status, "state": "settled"})],
                &[],
            );
            assert_ne!(stopped.0, MatterLifecycleState::Working, "{host_status}");
            assert_eq!(stopped, (MatterLifecycleState::WaitingInput, None));
        }
        for run_state in [
            "failed",
            "verification_failed",
            "unknown",
            "interrupted",
            "awaiting_outcome",
            "paused",
        ] {
            let stopped = derive_matter_lifecycle(
                &json!({"status":"in_progress"}),
                &[json!({"state": run_state})],
                &[],
            );
            assert_ne!(stopped.0, MatterLifecycleState::Working, "{run_state}");
            assert_eq!(stopped, (MatterLifecycleState::WaitingInput, None));
        }
        assert_eq!(
            derive_matter_lifecycle(&pending, &[json!({"state":"blocked"})], &[],),
            (MatterLifecycleState::WaitingInput, None)
        );
        for run in [
            json!({"state":"blocked","blockReason":"needs-target"}),
            json!({"nextAction":"retry-isolation"}),
        ] {
            assert_eq!(
                derive_matter_lifecycle(&pending, &[run], &[]),
                (
                    MatterLifecycleState::WaitingInput,
                    Some(MatterWaitingOn::TargetRepository)
                )
            );
        }
        for run in [
            json!({"state":"cancelled"}),
            json!({"hostStatus":"cancelled"}),
        ] {
            assert_eq!(
                derive_matter_lifecycle(&pending, &[run], &[]),
                (MatterLifecycleState::Cancelled, None)
            );
        }
        assert_eq!(
            derive_matter_lifecycle(&pending, &[json!({"hostStatus":"waiting_agent"})], &[]),
            (
                MatterLifecycleState::WaitingInput,
                Some(MatterWaitingOn::ParentBot)
            )
        );
        assert_eq!(
            derive_matter_lifecycle(
                &json!({"status":"in_progress"}),
                &[json!({"hostStatus":"running","state":"running"})],
                &[],
            ),
            (MatterLifecycleState::Working, None)
        );
        assert_eq!(
            derive_matter_lifecycle(
                &json!({"status":"in_progress"}),
                &[json!({"hostStatus":"failed"})],
                &[json!({"kind":"question","blocking":true,"seq":4})]
            ),
            (
                MatterLifecycleState::WaitingInput,
                Some(MatterWaitingOn::ParentBot)
            )
        );
    }
}

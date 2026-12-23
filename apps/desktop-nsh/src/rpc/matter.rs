//! Strongly typed Wave 3 Matter detail, collaboration log, parallel runs,
//! worktree handoff, waits, and closing / force-close RPC models & decoders.
//!
//! Aligned 1:1 with `crates/peer-core-rpc/src/project_matter.rs`,
//! `crates/peer-core-rpc/src/control/workbench/`, and `crates/peer-core-rpc/src/project_io.rs`.

#![forbid(unsafe_code)]

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::rpc::{
    DecisionGateCardModel, DecisionGateOption, DecisionGateStatus, FailureCardModel,
    MatterPresentationV1, QuietStepItem, QuietStepStatus, RuntimeBinding,
};
use crate::ui::i18n::Locale;

/// Blocking condition preventing a clean Matter close (`MatterClosingBlocker`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MatterClosingBlocker {
    ActiveRuns,
    PendingDecision,
    DirtyWorktree,
    MissingAcceptance,
    UnreconciledUnknown,
    Other(String),
}

impl MatterClosingBlocker {
    pub fn from_api_str(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "active_runs" | "active_run" | "unsettled_execution" => Self::ActiveRuns,
            "pending_decision" | "open_gate" | "pending_gate" => Self::PendingDecision,
            "dirty_worktree" | "uncommitted_worktree_changes" | "worktree_dirty" => {
                Self::DirtyWorktree
            }
            "missing_acceptance" | "session_acceptance_required" => Self::MissingAcceptance,
            "unreconciled_unknown" | "effect_unknown" | "unknown_stop" => Self::UnreconciledUnknown,
            _ => Self::Other(raw.trim().to_owned()),
        }
    }

    pub fn display_label(&self, locale: Locale) -> String {
        if locale.is_zh() {
            match self {
                Self::ActiveRuns => "仍有正在执行的子运行未结束".to_owned(),
                Self::PendingDecision => "存在待你拍板的决策门禁".to_owned(),
                Self::DirtyWorktree => "托管工作树尚有未提交变更".to_owned(),
                Self::MissingAcceptance => "候选交付尚未完成验收签收".to_owned(),
                Self::UnreconciledUnknown => "上次中断执行尚未完成影响核实".to_owned(),
                Self::Other(s) if s == "unmet_criterion" => "存在未完成的验收条件".into(),
                Self::Other(s) if s.contains(char::is_whitespace) && !s.contains('_') => {
                    format!("阻塞项：{s}")
                }
                Self::Other(_) => "仍有待核查的结案条件".into(),
            }
        } else {
            match self {
                Self::ActiveRuns => "Active child runs still in progress".to_owned(),
                Self::PendingDecision => "Pending decision gate awaits confirmation".to_owned(),
                Self::DirtyWorktree => "Managed worktree has uncommitted changes".to_owned(),
                Self::MissingAcceptance => "Candidate delivery has not been accepted".to_owned(),
                Self::UnreconciledUnknown => "Unreconciled stop state requires review".to_owned(),
                Self::Other(s) if s == "unmet_criterion" => {
                    "An acceptance criterion is unmet".into()
                }
                Self::Other(s) if s.contains(char::is_whitespace) && !s.contains('_') => {
                    format!("Blocker: {s}")
                }
                Self::Other(_) => "A closing condition still needs review".into(),
            }
        }
    }
}

/// Artifact metadata pointer (`spec.md`, `report.md`, `diff.json`) attached to a Matter.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MatterArtifactMeta {
    pub relative_path: String,
    pub bytes: u64,
    #[serde(default)]
    pub sha256: Option<String>,
    #[serde(default)]
    pub updated_at: Option<String>,
}

/// Aggregated diff summary attached to a Matter delivery.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MatterDiffSummary {
    pub diff_status: String,
    pub files_changed: usize,
    pub insertions: usize,
    pub deletions: usize,
    #[serde(default)]
    pub base_ref: Option<String>,
    #[serde(default)]
    pub head_sha: Option<String>,
}

/// Isolated worktree facts backing a Matter delivery & integration review.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MatterWorktreeFacts {
    #[serde(default)]
    pub worktree_id: Option<String>,
    #[serde(default)]
    pub worktree_path: Option<String>,
    #[serde(default)]
    pub branch: Option<String>,
    #[serde(default)]
    pub base_ref: Option<String>,
    #[serde(default)]
    pub base_sha: Option<String>,
    #[serde(default)]
    pub head_sha: Option<String>,
    #[serde(default)]
    pub dirty_count: usize,
    #[serde(default)]
    pub untracked_count: usize,
    #[serde(default)]
    pub ahead_commits: usize,
    #[serde(default)]
    pub conflict_files: Vec<String>,
    #[serde(default)]
    pub has_conflicts: bool,
}

impl MatterWorktreeFacts {
    pub fn total_dirty(&self) -> usize {
        self.dirty_count.saturating_add(self.untracked_count)
    }

    pub fn is_merge_ready(&self) -> bool {
        !self.has_conflicts
            && self.conflict_files.is_empty()
            && self.total_dirty() == 0
            && self.ahead_commits > 0
    }
}

/// Parallel read-only exploration or isolated write run belonging to a Matter.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MatterRunItem {
    #[serde(default)]
    pub approval_id: Option<String>,
    #[serde(default)]
    pub worker_conversation_id: Option<String>,
    #[serde(default)]
    pub plan_id: Option<String>,
    pub run_id: String,
    pub session_id: String,
    #[serde(default)]
    pub follow_up_epoch: u64,
    pub role_label: String,
    pub executor_kind: String,
    #[serde(default)]
    pub manifest_id: Option<String>,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub effort: Option<String>,
    #[serde(default)]
    pub attempt_id: Option<String>,
    #[serde(default)]
    pub result_id: Option<String>,
    pub state: String,
    #[serde(default)]
    pub host_status: Option<String>,
    #[serde(default)]
    pub is_read_only: bool,
    #[serde(default)]
    pub worktree_path: Option<String>,
    #[serde(default)]
    pub base_sha: Option<String>,
    #[serde(default)]
    pub summary: String,
    #[serde(default)]
    pub report_path: Option<String>,
    #[serde(default)]
    pub changed_files: Vec<String>,
    #[serde(default)]
    pub steps: Vec<QuietStepItem>,
    #[serde(default)]
    pub finalization_kind: Option<String>,
    #[serde(default)]
    pub failure_code: Option<String>,
    #[serde(default)]
    pub failure_message: Option<String>,
    #[serde(default)]
    pub diagnostic_id: Option<String>,
    #[serde(default)]
    pub elapsed_label: Option<String>,
}

impl MatterRunItem {
    pub(crate) fn review_key(&self, ws: &str) -> super::worker_conversation::RunKey {
        super::worker_conversation::RunKey {
            ws: ws.into(),
            session: self.session_id.clone(),
            epoch: self.follow_up_epoch,
            expected: self.worker_conversation_id.clone(),
        }
    }

    pub fn route_key(&self, ws: &str) -> String {
        json!([ws, self.session_id, self.follow_up_epoch, self.run_id]).to_string()
    }

    pub fn is_active(&self) -> bool {
        matches!(
            self.state.trim().to_ascii_lowercase().as_str(),
            "queued" | "running" | "waiting" | "stopping" | "reserved"
        ) || matches!(
            self.host_status
                .as_deref()
                .unwrap_or("")
                .trim()
                .to_ascii_lowercase()
                .as_str(),
            "running" | "verifying" | "awaiting_approval"
        )
    }

    pub fn is_failed(&self) -> bool {
        if self.is_active()
            || matches!(
                self.host_status.as_deref(),
                Some("accepted" | "completed" | "result_ready" | "cancelled")
            )
        {
            return false;
        }
        matches!(
            self.state.trim().to_ascii_lowercase().as_str(),
            "failed" | "error"
        ) || self
            .host_status
            .as_deref()
            .is_some_and(|s| matches!(s, "failed" | "verification_failed" | "blocked"))
            || self.failure_code.is_some()
    }
}

/// Paginated collaboration / decision / force-close audit event for a Matter.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MatterCollaborationEvent {
    #[serde(default)]
    pub actor: String,
    #[serde(default)]
    pub raw_body: Option<String>,
    #[serde(default)]
    pub facts: Value,
    #[serde(default)]
    pub reply_to: Option<String>,
    #[serde(default)]
    pub run_id: Option<String>,
    #[serde(default)]
    pub blocking: bool,
    #[serde(default)]
    pub must_fix: Vec<String>,
    #[serde(default)]
    pub artifact_path: Option<String>,
    pub seq: i64,
    pub activity_id: String,
    pub kind: String,
    pub actor_label: String,
    pub body: String,
    pub created_at: String,
    #[serde(default)]
    pub evidence_refs: Vec<String>,
    #[serde(default)]
    pub closing_blockers: Vec<MatterClosingBlocker>,
}

/// External wait or linked resource item (`MatterWaitLinks.tsx` 1:1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MatterWaitKind {
    Pr,
    WorkflowRun,
    Webhook,
    ProcessExit,
    #[default]
    TimerOnce,
}

impl MatterWaitKind {
    pub fn from_api_str(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "pr" | "pull_request" => Self::Pr,
            "workflow_run" | "ci" => Self::WorkflowRun,
            "webhook" => Self::Webhook,
            "process_exit" => Self::ProcessExit,
            _ => Self::TimerOnce,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MatterWaitState {
    #[default]
    Armed,
    Fired,
    Expired,
    Cancelled,
    Failed,
}

impl MatterWaitState {
    pub fn from_api_str(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "fired" | "done" => Self::Fired,
            "expired" => Self::Expired,
            "cancelled" | "canceled" => Self::Cancelled,
            "failed" | "error" => Self::Failed,
            _ => Self::Armed,
        }
    }

    pub fn display_label(self, locale: Locale) -> &'static str {
        if locale.is_zh() {
            match self {
                Self::Armed => "等待中",
                Self::Fired => "已触发",
                Self::Expired => "已过期",
                Self::Cancelled => "已取消",
                Self::Failed => "失败",
            }
        } else {
            match self {
                Self::Armed => "Waiting",
                Self::Fired => "Triggered",
                Self::Expired => "Expired",
                Self::Cancelled => "Cancelled",
                Self::Failed => "Failed",
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MatterWaitLinkItem {
    pub wait_id: String,
    pub kind: MatterWaitKind,
    pub label: String,
    pub state: MatterWaitState,
    #[serde(default)]
    pub url: Option<String>,
    #[serde(default)]
    pub deadline_at: Option<String>,
}

impl MatterWaitLinkItem {
    /// Strict GitHub PR / Actions URL allowlist matching `MatterWaitLinks.tsx:14-19`.
    pub fn safe_external_url(&self) -> Option<&str> {
        let url = self.url.as_deref()?;
        if !matches!(self.kind, MatterWaitKind::Pr | MatterWaitKind::WorkflowRun) {
            return None;
        }
        let rest = url.strip_prefix("https://github.com/")?;
        let mut parts = rest.split('/');
        let owner = parts.next()?;
        let repo = parts.next()?;
        if owner.is_empty()
            || repo.is_empty()
            || matches!(owner, "." | "..")
            || matches!(repo, "." | "..")
            || !owner
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-'))
            || !repo
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-'))
        {
            return None;
        }
        let tail: Vec<&str> = parts.collect();
        match self.kind {
            MatterWaitKind::Pr => {
                if tail.len() == 2
                    && tail[0] == "pull"
                    && !tail[1].is_empty()
                    && !tail[1].starts_with('0')
                    && tail[1].bytes().all(|b| b.is_ascii_digit())
                {
                    Some(url)
                } else {
                    None
                }
            }
            MatterWaitKind::WorkflowRun => {
                let valid_num = |s: &str| {
                    !s.is_empty() && !s.starts_with('0') && s.bytes().all(|b| b.is_ascii_digit())
                };
                let is_run = tail.len() == 3
                    && tail[0] == "actions"
                    && tail[1] == "runs"
                    && valid_num(tail[2]);
                let is_attempt = tail.len() == 5
                    && tail[0] == "actions"
                    && tail[1] == "runs"
                    && valid_num(tail[2])
                    && tail[3] == "attempts"
                    && valid_num(tail[4]);
                if is_run || is_attempt {
                    Some(url)
                } else {
                    None
                }
            }
            _ => None,
        }
    }
}

/// Candidate delivery and verification receipt attached to a Matter.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MatterDeliveryCandidate {
    #[serde(default)]
    pub review_id: Option<String>,
    pub status: String,
    pub summary: String,
    #[serde(default)]
    pub verified_count: u32,
    #[serde(default)]
    pub total_checks: u32,
    #[serde(default)]
    pub waived_count: u32,
    #[serde(default)]
    pub accepted: bool,
    #[serde(default)]
    pub integrated: bool,
    #[serde(default)]
    pub evidence_refs: Vec<String>,
    #[serde(default)]
    pub report_path: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum DecisionSubmission {
    #[default]
    Open,
    Staged,
    Submitting(String),
    Rejected,
    UnknownPending(String),
    Settled,
}

/// Complete hydrated state for one Matter in `MatterDetailView`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct MatterDetailSnapshot {
    pub decision_only: bool,
    pub other_human_gate: bool,
    pub decision_syncing: bool,
    pub submission: DecisionSubmission,
    pub created_at: String,
    pub criterion_status: Vec<String>,
    pub activity_cursor: Value,
    pub review_target: Option<(String, Value)>,
    pub run_times: std::collections::BTreeMap<String, (String, String)>,
    pub decision_source: Value,
    pub decision_answers: std::collections::BTreeMap<String, Value>,
    pub fenced_sessions: Vec<String>,
    pub cancel_settling: bool,
    pub workspace_id: String,
    pub matter_id: String,
    pub number: u32,
    pub title: String,
    pub goal: String,
    pub done_means: Vec<String>,
    pub status: String,
    pub lifecycle_state: String,
    pub revision: u64,
    pub brief_revision: u64,
    pub latest_seq: i64,
    pub presentation: Option<MatterPresentationV1>,
    pub open_gate: Option<DecisionGateCardModel>,
    pub last_answered_gate: Option<DecisionGateCardModel>,
    pub spec_artifact: Option<MatterArtifactMeta>,
    pub report_artifact: Option<MatterArtifactMeta>,
    pub spec_markdown: String,
    pub report_markdown: String,
    pub diff_summary: Option<MatterDiffSummary>,
    pub worktree_facts: Option<MatterWorktreeFacts>,
    pub delivery: Option<MatterDeliveryCandidate>,
    pub runs: Vec<MatterRunItem>,
    pub activities: Vec<MatterCollaborationEvent>,
    pub has_more_activities: bool,
    pub next_activity_seq: Option<i64>,
    pub wait_links: Vec<MatterWaitLinkItem>,
    pub close_preview_verified: bool,
    pub closing_blockers: Vec<MatterClosingBlocker>,
    pub evidence_refs: Vec<String>,
    pub failure_card: Option<FailureCardModel>,
    pub finalization_retryable: bool,
    pub can_reopen: bool,
    pub cancel_reason: Option<String>,
    pub forced_close_blockers: Vec<MatterClosingBlocker>,
}

impl MatterDetailSnapshot {
    pub fn display_heading(&self) -> String {
        let clean = peer_state_kernel::strip_title_status_suffix(&self.title);
        if self.number > 0 && !clean.starts_with(&format!("#{} ", self.number)) {
            format!("#{} {clean}", self.number)
        } else {
            clean
        }
    }

    pub fn is_terminal(&self) -> bool {
        matches!(
            self.status.as_str(),
            "delivered" | "cancelled" | "done" | "closed"
        ) || matches!(self.lifecycle_state.as_str(), "done" | "cancelled")
    }

    pub fn active_runs(&self) -> Vec<&MatterRunItem> {
        if self.is_terminal() {
            return Vec::new();
        }
        self.runs.iter().filter(|r| r.is_active()).collect()
    }
}

/// Request payload for `project.matter.get`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MatterGetRequest {
    pub workspace_id: String,
    pub matter_id: String,
    pub after_seq: Option<i64>,
    pub activity_limit: u32,
    pub run_limit: u32,
}

impl MatterGetRequest {
    pub fn to_params(&self) -> Value {
        let mut page = serde_json::Map::new();
        page.insert("activityLimit".to_owned(), json!(self.activity_limit));
        page.insert("runLimit".to_owned(), json!(self.run_limit));
        if let Some(seq) = self.after_seq {
            page.insert("afterSeq".to_owned(), json!(seq));
        }
        json!({
            "workspaceId": self.workspace_id,
            "matterId": self.matter_id,
            "version": 1,
            "page": Value::Object(page),
        })
    }
}

/// Request payload for `project.matter.read_artifact`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MatterReadArtifactRequest {
    pub workspace_id: String,
    pub matter_id: String,
    pub relative_path: String,
    pub offset: u64,
    pub max_bytes: u64,
}

impl MatterReadArtifactRequest {
    pub fn to_params(&self) -> Value {
        json!({
            "workspaceId": self.workspace_id,
            "matterId": self.matter_id,
            "relativePath": self.relative_path,
            "offset": self.offset,
            "maxBytes": self.max_bytes,
            "version": 1,
        })
    }
}

/// Decoded response from `project.matter.close_preview`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct MatterClosePreviewResponse {
    pub ok: bool,
    pub revision: u64,
    pub brief_revision: Option<u64>,
    pub closing_blockers: Vec<MatterClosingBlocker>,
    pub code: Option<String>,
}

/// Request payload for `project.matter.close`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MatterCloseRequest {
    pub workspace_id: String,
    pub matter_id: String,
    pub revision: u64,
    pub brief_revision: Option<u64>,
    pub operation_id: String,
    pub summary: Option<String>,
}

/// Request payload for `project.matter.force_close` (preserves blockers in audit trail).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MatterForceCloseRequest {
    pub workspace_id: String,
    pub matter_id: String,
    pub revision: u64,
    pub brief_revision: Option<u64>,
    pub operation_id: String,
    pub force_reason: String,
    pub reconcile_unknown: bool,
}

/// Request payload for `project.matter.handoff_runtime`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MatterHandoffRuntimeRequest {
    pub workspace_id: String,
    pub matter_id: String,
    pub operation_id: String,
    pub target_runtime: RuntimeBinding,
    pub instruction: String,
    pub revision: Option<u64>,
}

/// Request payload for `project.worktree.handoff_resolve`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MatterWorktreeHandoffRequest {
    pub workspace_id: String,
    pub matter_id: String,
    pub operation_id: String,
    /// Action such as `"merge"`, `"resolve_conflicts"`, `"discard"`, `"commit_dirty"`.
    pub action: String,
    pub cleanup_worktree: bool,
}

/// Request payload for `project.matter.request_revision`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MatterRequestRevisionRequest {
    pub workspace_id: String,
    pub matter_id: String,
    pub expected_revision: u64,
    pub body: String,
    pub must_fix: Vec<String>,
    pub operation_id: String,
}

/// Tolerant decoder for `project.matter.close_preview`.
pub fn decode_close_preview(raw: &Value) -> MatterClosePreviewResponse {
    let ok = raw.get("ok").and_then(Value::as_bool).unwrap_or(false);
    let revision = raw.get("revision").and_then(Value::as_u64).unwrap_or(1);
    let brief_revision = raw.get("briefRevision").and_then(Value::as_u64);
    let blockers = decode_blockers_array(raw.get("closingBlockers"));
    let code = raw.get("code").and_then(Value::as_str).map(str::to_owned);
    MatterClosePreviewResponse {
        ok,
        revision,
        brief_revision,
        closing_blockers: blockers,
        code,
    }
}

fn decode_blockers_array(val: Option<&Value>) -> Vec<MatterClosingBlocker> {
    val.and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|item| {
                    item.as_str()
                        .or_else(|| item.get("code").and_then(Value::as_str))
                        .or_else(|| item.get("kind").and_then(Value::as_str))
                        .map(MatterClosingBlocker::from_api_str)
                })
                .collect()
        })
        .unwrap_or_default()
}

pub(crate) fn decode_gate(val: &Value, matter_id: &str) -> Option<DecisionGateCardModel> {
    let obj = val.as_object()?;
    let gate_id = obj
        .get("gateId")
        .or_else(|| obj.get("requestId"))
        .and_then(Value::as_str)?
        .to_owned();
    let question = val["questions"][0].as_object().unwrap_or(obj);
    let question_id = question
        .get("questionId")
        .and_then(Value::as_str)
        .unwrap_or("q-1")
        .to_owned();
    let prompt = question
        .get("prompt")
        .or_else(|| obj.get("question"))
        .or_else(|| obj.get("title"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    let legacy = val["gateId"].is_null() && val["requestId"].is_string();
    if gate_id.is_empty() || !val["linkedCoordinationRequestId"].is_null() {
        return None;
    }
    let status = match val["status"].as_str() {
        Some("cancelled" | "canceled") => DecisionGateStatus::Cancelled,
        Some("expired") => DecisionGateStatus::Expired,
        Some("answered" | "resolved") => DecisionGateStatus::Answered,
        _ if legacy && val["answerReceiptId"].is_string() => DecisionGateStatus::Answered,
        _ if !val["settledAt"].is_null() => DecisionGateStatus::Unknown,
        Some("open") => DecisionGateStatus::Open,
        None if legacy && val["status"].is_null() => DecisionGateStatus::Open,
        _ => DecisionGateStatus::Unknown,
    };
    let options: Vec<DecisionGateOption> = question
        .get("options")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|o| {
                    let id = o.get("id").and_then(Value::as_str)?.to_owned();
                    let label = o
                        .get("label")
                        .or_else(|| o.get("title"))
                        .and_then(Value::as_str)
                        .unwrap_or(&id)
                        .to_owned();
                    let recommended = o
                        .get("recommended")
                        .and_then(Value::as_bool)
                        .unwrap_or(false);
                    Some(DecisionGateOption {
                        id,
                        label,
                        recommended,
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    let answer = val["answers"]
        .as_array()
        .and_then(|a| a.iter().find(|a| a["questionId"] == question_id));
    let summary = answer
        .and_then(|a| {
            a["text"].as_str().or_else(|| {
                options
                    .iter()
                    .find(|o| a["optionId"] == o.id)
                    .map(|o| o.label.as_str())
            })
        })
        .map(str::to_owned);
    let summary = val["ownerReplySummary"]
        .as_str()
        .map(str::to_owned)
        .or(summary)
        .or_else(|| val["answerText"].as_str().map(str::to_owned))
        .or_else(|| {
            options
                .iter()
                .find(|o| val["answerOptionId"] == o.id)
                .map(|o| o.label.clone())
        });
    Some(DecisionGateCardModel {
        selected_option_id: None,
        rejected: false,
        binding: String::new(),
        number: 0,
        created_at: val["createdAt"].as_str().unwrap_or_default().into(),
        source_turn: val["turnId"]
            .as_str()
            .or(val["sourceTurnId"].as_str())
            .map(str::to_owned),
        gate_id,
        matter_id: matter_id.to_owned(),
        question_id,
        prompt,
        context_md: obj
            .get("contextMd")
            .or_else(|| obj.get("context"))
            .and_then(Value::as_str)
            .map(str::to_owned),
        options,
        allow_free_text: question
            .get("allowFreeText")
            .and_then(Value::as_bool)
            .unwrap_or(true),
        status,
        answered_summary: obj
            .get("answeredSummary")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .or(summary),
        answered_time: obj
            .get("answeredAt")
            .and_then(Value::as_str)
            .map(str::to_owned),
    })
}

/// Tolerant decoder for `project.matter.get` response payloads.
pub fn decode_matter_detail(workspace_id: &str, raw: &Value) -> Option<MatterDetailSnapshot> {
    let m = raw.get("matter").unwrap_or(raw);
    let matter_id = m
        .get("matterId")
        .or_else(|| m.get("id"))
        .and_then(Value::as_str)?
        .to_owned();
    let number = m.get("number").and_then(Value::as_u64).unwrap_or(0) as u32;
    let title = m
        .get("title")
        .and_then(Value::as_str)
        .unwrap_or(&matter_id)
        .to_owned();
    let goal = m
        .get("goal")
        .or_else(|| m.get("brief").and_then(|b| b.get("goal")))
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    let criteria = m.get("doneMeans").unwrap_or(&m["brief"]["doneMeans"]);
    let (done_means, criterion_status) = criteria
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or(std::slice::from_ref(criteria))
        .iter()
        .filter_map(|v| {
            let text = v.as_str().or_else(|| v["text"].as_str())?;
            Some((
                text.to_owned(),
                v["status"].as_str().unwrap_or("open").to_owned(),
            ))
        })
        .unzip();
    let status = m
        .get("status")
        .and_then(Value::as_str)
        .unwrap_or("active")
        .to_owned();
    let lifecycle_state = m
        .get("lifecycleState")
        .and_then(Value::as_str)
        .unwrap_or(&status)
        .to_owned();
    let revision = m.get("revision").and_then(Value::as_u64).unwrap_or(1);
    let brief_revision = m.get("briefRevision").and_then(Value::as_u64).unwrap_or(1);
    let latest_seq = m.get("latestSeq").and_then(Value::as_i64).unwrap_or(0);

    let presentation = m
        .get("presentation")
        .or_else(|| raw.get("presentation"))
        .and_then(|v| serde_json::from_value::<MatterPresentationV1>(v.clone()).ok());

    let open_gate = m
        .get("openGate")
        .filter(|v| v.is_object())
        .or_else(|| m.get("needsYouDecision"))
        .and_then(|v| decode_gate(v, &matter_id))
        .filter(|g| g.status == DecisionGateStatus::Open);

    let last_answered_gate = m
        .get("lastGate")
        .filter(|v| v.is_object())
        .or_else(|| m.get("lastDecisionReceipt"))
        .or_else(|| m.get("needsYouDecision"))
        .and_then(|v| decode_gate(v, &matter_id))
        .filter(|g| g.status == DecisionGateStatus::Answered);

    let spec_artifact = m
        .get("specArtifact")
        .and_then(|v| serde_json::from_value::<MatterArtifactMeta>(v.clone()).ok());
    let report_artifact = m
        .get("latestReportArtifact")
        .and_then(|v| serde_json::from_value::<MatterArtifactMeta>(v.clone()).ok());
    let diff_summary = m
        .get("diffSummary")
        .and_then(|v| serde_json::from_value::<MatterDiffSummary>(v.clone()).ok());
    let worktree_facts = m
        .get("worktreeFacts")
        .and_then(|v| serde_json::from_value::<MatterWorktreeFacts>(v.clone()).ok());

    let mut run_times = std::collections::BTreeMap::new();
    let runs: Vec<MatterRunItem> = raw
        .get("runs")
        .or_else(|| m.get("runs"))
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|r| {
                    let run_id = r
                        .get("runId")
                        .or_else(|| r.get("id"))
                        .or_else(|| r.get("sessionId"))
                        .and_then(Value::as_str)?
                        .to_owned();
                    let session_id = r
                        .get("sessionId")
                        .and_then(Value::as_str)
                        .unwrap_or(&run_id)
                        .to_owned();
                    let role_label = r
                        .get("roleLabel")
                        .or_else(|| r.get("role"))
                        .or_else(|| r.get("title"))
                        .and_then(Value::as_str)
                        .unwrap_or("执行现场")
                        .to_owned();
                    let role_label = match role_label.as_str() {
                        "user" | "host" | "worker" | "agent" | "parent_bot" | "main_bot" => {
                            timeline::actor(&role_label, true).into()
                        }
                        name if name.is_empty() || name.contains('_') => "执行助手".into(),
                        _ => role_label,
                    };
                    let identity = &r["runtimeIdentity"];
                    let executor_kind = identity_field(
                        &[
                            &identity["manifestId"],
                            &identity["runRuntimeKind"],
                            &r["engine"],
                            &r["executorKind"],
                            &r["runtimeKind"],
                            &r["runtime"]["kind"],
                        ],
                        false,
                    )
                    .unwrap_or_default();
                    let steps = {
                        r["steps"]
                            .as_array()
                            .into_iter()
                            .flatten()
                            .chain(r["workerEvents"].as_array().into_iter().flatten())
                            .enumerate()
                            .map(|(idx, s)| QuietStepItem {
                                trace: Default::default(),
                                id: s
                                    .get("id")
                                    .and_then(Value::as_str)
                                    .map(str::to_owned)
                                    .unwrap_or_else(|| format!("step-{idx}")),
                                tool_name: s
                                    .get("toolName")
                                    .or_else(|| s.get("title"))
                                    .or_else(|| s.get("kind"))
                                    .and_then(Value::as_str)
                                    .unwrap_or("步骤")
                                    .to_owned(),
                                args_summary: s
                                    .get("argsSummary")
                                    .and_then(Value::as_str)
                                    .unwrap_or("")
                                    .to_owned(),
                                result_summary: s
                                    .get("resultSummary")
                                    .or_else(|| s.get("summary"))
                                    .or_else(|| s.get("text"))
                                    .and_then(Value::as_str)
                                    .unwrap_or("")
                                    .to_owned(),
                                status: QuietStepStatus::from_status(
                                    s["status"].as_str().unwrap_or_default(),
                                ),
                                duration_ms: s.get("durationMs").and_then(Value::as_u64),
                            })
                            .collect()
                    };
                    let stamp = |keys: &[&str]| {
                        keys.iter()
                            .find_map(|key| r[*key].as_str())
                            .unwrap_or_default()
                            .to_owned()
                    };
                    run_times.insert(
                        run_id.clone(),
                        (
                            stamp(&["startedAt", "createdAt"]),
                            stamp(&[
                                "finishedAt",
                                "settledAt",
                                "endedAt",
                                "completedAt",
                                "updatedAt",
                            ]),
                        ),
                    );
                    Some(MatterRunItem {
                        approval_id: r["approvalId"].as_str().map(str::to_owned),
                        worker_conversation_id: r["workerConversationId"]
                            .as_str()
                            .filter(|s| !s.is_empty())
                            .map(str::to_owned),
                        plan_id: r["planId"].as_str().map(str::to_owned),
                        run_id,
                        session_id,
                        follow_up_epoch: r
                            .get("followUpEpoch")
                            .or_else(|| r.get("epoch"))
                            .and_then(Value::as_u64)
                            .unwrap_or(0),
                        role_label,
                        executor_kind,
                        manifest_id: identity_field(
                            &[&identity["manifestId"], &r["manifestId"]],
                            false,
                        ),
                        model: identity_field(&[&identity["model"], &r["model"]], false),
                        effort: identity_field(
                            &[
                                &identity["effort"],
                                &identity["reasoningEffort"],
                                &r["effort"],
                                &r["reasoningEffort"],
                            ],
                            true,
                        ),
                        attempt_id: r["attemptId"].as_str().map(str::to_owned),
                        result_id: r["resultId"]
                            .as_str()
                            .filter(|s| !s.is_empty())
                            .map(str::to_owned),
                        state: r
                            .get("state")
                            .and_then(Value::as_str)
                            .unwrap_or("done")
                            .to_owned(),
                        host_status: r
                            .get("hostStatus")
                            .and_then(Value::as_str)
                            .map(str::to_owned),
                        is_read_only: r
                            .get("readOnly")
                            .or_else(|| r.get("isReadOnly"))
                            .and_then(Value::as_bool)
                            .unwrap_or(matches!(
                                r["executionMode"].as_str(),
                                Some("read_only" | "read_only_review" | "read_only_research")
                            )),
                        worktree_path: r
                            .get("worktreePath")
                            .or_else(|| r["deliveryBinding"].get("worktreePath"))
                            .or_else(|| r.get("git").and_then(|g| g.get("worktreePath")))
                            .and_then(Value::as_str)
                            .map(str::to_owned),
                        base_sha: r
                            .get("baseSha")
                            .or_else(|| r["deliveryBinding"].get("baselineCommit"))
                            .or_else(|| r["deliveryBinding"].get("baseCommit"))
                            .or_else(|| r["git"].get("baseSha"))
                            .or_else(|| r.get("git").and_then(|g| g.get("baseCommit")))
                            .and_then(Value::as_str)
                            .map(str::to_owned),
                        summary: r
                            .get("summary")
                            .or_else(|| r["finalizationState"].get("summary"))
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_owned(),
                        report_path: r
                            .get("reportPath")
                            .and_then(Value::as_str)
                            .map(str::to_owned),
                        changed_files: r
                            .get("changedFiles")
                            .and_then(Value::as_array)
                            .map(|cf| {
                                cf.iter()
                                    .filter_map(Value::as_str)
                                    .map(str::to_owned)
                                    .collect()
                            })
                            .unwrap_or_default(),
                        steps,
                        finalization_kind: r
                            .get("finalizationState")
                            .and_then(|fs| fs.get("kind"))
                            .and_then(Value::as_str)
                            .map(str::to_owned),
                        failure_code: if r["hostStatus"] == "awaiting_outcome" {
                            Some("execution_outcome_unknown".into())
                        } else {
                            ["failureReasonCode", "failureCode", "blockReason"]
                                .into_iter()
                                .find_map(|key| {
                                    r[key].as_str().filter(|code| !code.trim().is_empty())
                                })
                                .map(str::to_owned)
                        },
                        failure_message: r
                            .get("failureMessage")
                            .and_then(Value::as_str)
                            .map(str::to_owned),
                        diagnostic_id: r
                            .get("diagnosticId")
                            .and_then(Value::as_str)
                            .map(str::to_owned),
                        elapsed_label: r
                            .get("elapsedLabel")
                            .and_then(Value::as_str)
                            .map(str::to_owned),
                    })
                })
                .collect()
        })
        .unwrap_or_default();

    let activities = decode_matter_events(raw);
    // Core deliberately strips settled legacy requests from the live document.
    // Only an explicitly linked answer receipt in the admitted history can restore it.
    let last_answered_gate = last_answered_gate.or_else(|| {
        activities
            .iter()
            .rev()
            .filter(|e| {
                e.kind == "decision_answered"
                    && e.facts["requestId"].is_string()
                    && e.facts["answerReceiptId"].is_string()
            })
            .find_map(|e| {
                decode_gate(&e.facts, &matter_id)
                    .filter(|g| g.status == DecisionGateStatus::Answered)
            })
    });
    let next_activity_seq = raw.get("nextActivitySeq").and_then(Value::as_i64);
    let activity_cursor = raw["activityPage"]["nextCursor"].clone();
    let has_more_activities = !activity_cursor.is_null();

    let wait_links = m
        .get("waitLinks")
        .or_else(|| raw.get("waitLinks"))
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|w| {
                    let wait_id = w
                        .get("waitId")
                        .or_else(|| w.get("id"))
                        .and_then(Value::as_str)?
                        .to_owned();
                    let kind = w
                        .get("kind")
                        .and_then(Value::as_str)
                        .map(MatterWaitKind::from_api_str)
                        .unwrap_or_default();
                    let state = w
                        .get("state")
                        .and_then(Value::as_str)
                        .map(MatterWaitState::from_api_str)
                        .unwrap_or_default();
                    let label = w
                        .get("label")
                        .and_then(Value::as_str)
                        .unwrap_or(&wait_id)
                        .to_owned();
                    Some(MatterWaitLinkItem {
                        wait_id,
                        kind,
                        label,
                        state,
                        url: w.get("url").and_then(Value::as_str).map(str::to_owned),
                        deadline_at: w
                            .get("deadlineAt")
                            .and_then(Value::as_str)
                            .map(str::to_owned),
                    })
                })
                .collect()
        })
        .unwrap_or_default();

    let closing_blockers = decode_blockers_array(
        raw.get("closingBlockers")
            .or_else(|| m.get("closingBlockers")),
    );

    let forced_close_blockers = activities
        .iter()
        .rev()
        .find(|ev| ev.kind == "matter_force_closed")
        .map(|ev| ev.closing_blockers.clone())
        .unwrap_or_default();

    let evidence_refs = m
        .get("evidenceRefs")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default();

    let failure_card = runs.first().and_then(|run| {
        let f = &raw["currentFailure"];
        if f["runId"] != run.run_id
            || f["sessionId"] != run.session_id
            || f["followUpEpoch"] != run.follow_up_epoch
            || run.is_active()
            || matches!(
                run.host_status.as_deref(),
                Some("accepted" | "result_ready" | "completed")
            )
        {
            return None;
        }
        Some(FailureCardModel {
            cause_code: f["code"].as_str()?.into(),
            diagnostic_id: f["diagnosticId"].as_str().unwrap_or_default().into(),
            ..Default::default()
        })
    });
    Some(MatterDetailSnapshot {
        created_at: m["createdAt"].as_str().unwrap_or_default().into(),
        criterion_status,
        activity_cursor,
        decision_only: false,
        other_human_gate: m["otherHumanGate"] == true,
        decision_syncing: false,
        submission: Default::default(),
        review_target: None,
        run_times,
        decision_source: m
            .get("openGate")
            .filter(|v| v.is_object())
            .or_else(|| m.get("needsYouDecision"))
            .cloned()
            .unwrap_or_default(),
        decision_answers: Default::default(),
        fenced_sessions: m["fencedSessions"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(str::to_owned)
            .collect(),
        cancel_settling: m["cancelSettling"] == true,
        workspace_id: workspace_id.to_owned(),
        matter_id,
        number,
        title,
        goal,
        done_means,
        status,
        lifecycle_state,
        revision,
        brief_revision,
        latest_seq,
        presentation,
        open_gate,
        last_answered_gate,
        spec_artifact,
        report_artifact,
        spec_markdown: m
            .get("specBody")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned(),
        report_markdown: String::new(),
        diff_summary,
        worktree_facts,
        delivery: m
            .get("delivery")
            .and_then(|d| serde_json::from_value(d.clone()).ok()),
        runs,
        activities,
        has_more_activities,
        next_activity_seq,
        wait_links,
        close_preview_verified: false,
        closing_blockers,
        evidence_refs,
        failure_card,
        finalization_retryable: false,
        can_reopen: m["actions"]["reopen"] == true,
        cancel_reason: m
            .get("cancelReason")
            .and_then(Value::as_str)
            .map(str::to_owned),
        forced_close_blockers,
    })
}

mod timeline;
pub use timeline::decode_matter_events;
pub(crate) use timeline::merge as merge_matter_events;

pub(crate) fn identity_field(fields: &[&Value], effort: bool) -> Option<String> {
    fields
        .iter()
        .filter_map(|v| v.as_str())
        .map(str::trim)
        .find(|v| {
            !v.is_empty()
                && !matches!(
                    v.to_ascii_lowercase().as_str(),
                    "unknown" | "null" | "n/a" | "-"
                )
                && (effort || !v.eq_ignore_ascii_case("default"))
        })
        .map(str::to_owned)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wait_link_url_allowlist_accepts_github_pr_and_runs_only() {
        let valid_pr = MatterWaitLinkItem {
            wait_id: "w-1".to_owned(),
            kind: MatterWaitKind::Pr,
            label: "PR #771".to_owned(),
            state: MatterWaitState::Armed,
            url: Some("https://github.com/ly-ccx/Peer-Agent/pull/771".to_owned()),
            deadline_at: None,
        };
        assert_eq!(
            valid_pr.safe_external_url(),
            Some("https://github.com/ly-ccx/Peer-Agent/pull/771")
        );

        let evil_pr = MatterWaitLinkItem {
            url: Some("javascript:alert(1)".to_owned()),
            ..valid_pr.clone()
        };
        assert_eq!(evil_pr.safe_external_url(), None);

        let traversal_pr = MatterWaitLinkItem {
            url: Some("https://github.com/../evil/pull/1".to_owned()),
            ..valid_pr
        };
        assert_eq!(traversal_pr.safe_external_url(), None);

        let valid_run = MatterWaitLinkItem {
            wait_id: "w-2".to_owned(),
            kind: MatterWaitKind::WorkflowRun,
            label: "CI".to_owned(),
            state: MatterWaitState::Fired,
            url: Some("https://github.com/ly-ccx/Peer-Agent/actions/runs/123456".to_owned()),
            deadline_at: None,
        };
        assert!(valid_run.safe_external_url().is_some());
    }

    #[test]
    fn decode_matter_detail_preserves_forced_close_blockers() {
        let raw = json!({
            "ok": true,
            "matter": {
                "matterId": "m-42",
                "number": 42,
                "title": "Test Matter",
                "status": "cancelled",
                "lifecycleState": "cancelled",
                "revision": 4,
                "briefRevision": 2,
                "cancelReason": "Manual force close"
            },
            "activities": [
                {
                    "seq": 9,
                    "activityId": "act-9",
                    "kind": "matter_force_closed",
                    "actorKind": "owner",
                    "body": "Manual force close",
                    "createdAt": "2026-12-20T10:00:00Z",
                    "payload": {
                        "closingBlockers": ["dirty_worktree", "missing_acceptance"]
                    }
                }
            ]
        });
        let detail = decode_matter_detail("ws-1", &raw).expect("decoded");
        assert_eq!(detail.number, 42);
        assert_eq!(
            detail.forced_close_blockers,
            vec![
                MatterClosingBlocker::DirtyWorktree,
                MatterClosingBlocker::MissingAcceptance
            ]
        );
    }
    #[test]
    fn failure_requires_matching_core_head() {
        let mut raw = json!({"matter":{"matterId":"m"},"runs":[{"runId":"r","sessionId":"s","followUpEpoch":1,"hostStatus":"failed","state":"settled","failureCode":"git_path_not_found","runtimeIdentity":{"manifestId":"peer","model":"actual","effort":"high"}}]});
        let read = |v: &Value| decode_matter_detail("w", v).unwrap();
        assert!(read(&raw).failure_card.is_none());
        raw["currentFailure"] =
            json!({"runId":"r","sessionId":"s","followUpEpoch":1,"code":"git_path_not_found"});
        let d = read(&raw);
        assert_eq!(d.runs[0].model.as_deref(), Some("actual"));
        assert_eq!(d.runs[0].effort.as_deref(), Some("high"));
        let f = d.failure_card.unwrap();
        assert!(f.turn_id.is_empty() && !f.retryable && f.diagnostic_id.is_empty());
        raw["currentFailure"]["followUpEpoch"] = json!(0);
        assert!(read(&raw).failure_card.is_none());
        raw["currentFailure"]["followUpEpoch"] = json!(1);
        for state in ["running", "completed"] {
            raw["runs"]
                .as_array_mut()
                .unwrap()
                .insert(0, json!({"runId":"new","state":state}));
            assert!(read(&raw).failure_card.is_none());
        }
    }
}

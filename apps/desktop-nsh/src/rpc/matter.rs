//! Strongly typed Wave 3 Matter detail, collaboration log, parallel runs,
//! worktree handoff, waits, and closing / force-close RPC models & decoders.
//!
//! Aligned 1:1 with `crates/peer-core-rpc/src/project_matter.rs`,
//! `crates/peer-core-rpc/src/control/workbench/`, and `crates/peer-core-rpc/src/project_io.rs`.

#![forbid(unsafe_code)]

use peer_contract::responses::{
    Blocker, EventDetail, GateAnswer, GateView, MatterPreview, MatterView,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

use crate::rpc::{
    DecisionGateCardModel, DecisionGateOption, DecisionGateStatus, FailureCardModel,
    MatterPresentationV1, QuietStepItem,
};
use crate::ui::i18n::Locale;

pub use peer_contract::matter::*;
pub use peer_contract::responses::{MatterArtifactMeta, MatterDiffSummary, MatterWorktreeFacts};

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

// A settled row stores the specific outcome in host_status. Compact
// summaries may already expose it in status instead.
fn stop_outcome(state: &str, host: Option<&str>) -> Option<&'static str> {
    match (state, host) {
        ("cancelled" | "canceled", _) => Some("cancelled"),
        ("interrupted", _) => Some("interrupted"),
        (_, Some("cancelled" | "canceled")) => Some("cancelled"),
        (_, Some("interrupted")) => Some("interrupted"),
        _ => None,
    }
}

impl MatterRunItem {
    pub(crate) fn stop_outcome(&self) -> Option<&'static str> {
        stop_outcome(&self.state, self.host_status.as_deref())
    }

    pub(crate) fn review_key(&self, ws: &str) -> super::worker_conversation::RunKey {
        super::worker_conversation::RunKey {
            ws: ws.into(),
            session: self.session_id.clone(),
            epoch: self.follow_up_epoch,
            expected: self.worker_conversation_id.clone(),
        }
    }

    pub fn route_key(&self, ws: &str) -> String {
        worker_route_key(ws, &self.session_id, self.follow_up_epoch, &self.run_id)
    }

    pub fn is_stopping(&self) -> bool {
        self.state == "stopping" || self.host_status.as_deref() == Some("stopping")
    }

    pub fn is_active(&self) -> bool {
        // Share the terminal veto with the sidebar and Core, while still
        // requiring positive activity before exposing a destructive action.
        if !peer_state_kernel::is_live_run_state(Some(&self.state), self.host_status.as_deref()) {
            return false;
        }
        matches!(
            self.state.trim().to_ascii_lowercase().as_str(),
            "queued" | "running" | "waiting" | "stopping" | "reserved" | "active"
        ) || matches!(
            self.host_status
                .as_deref()
                .unwrap_or("")
                .trim()
                .to_ascii_lowercase()
                .as_str(),
            "running" | "verifying" | "awaiting_approval" | "stopping"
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
    pub facts: EventDetail,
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

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReviewTargetSession {
    #[serde(default)]
    pub session_id: String,
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub summary: String,
    #[serde(default)]
    pub review_revision: i64,
    #[serde(default)]
    pub result_id: Option<String>,
    #[serde(default)]
    pub follow_up_epoch: u64,
}

pub fn worker_route_key(ws: &str, session_id: &str, follow_up_epoch: u64, run_id: &str) -> String {
    serde_json::json!([ws, session_id, follow_up_epoch, run_id]).to_string()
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
    pub activity_cursor: Option<String>,
    pub review_target: Option<(String, ReviewTargetSession)>,
    pub run_times: BTreeMap<String, (String, String)>,
    pub decision_source: GateView,
    pub decision_answers: BTreeMap<String, GateAnswer>,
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
    pub worker_runs: Vec<peer_contract::responses::WorkerThreadSummary>,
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

    /// Resolve the exact Worker the user saw. A follow-up can reuse both the
    /// session and the run id, so a queued stop must also match its epoch.
    pub(crate) fn stoppable_session(&self, route: &str) -> Option<String> {
        if self.is_terminal() {
            return None;
        }
        let run = self
            .runs
            .iter()
            .find(|r| r.route_key(&self.workspace_id) == route)?;
        (run.is_active() && !run.is_stopping() && !run.session_id.is_empty())
            .then(|| run.session_id.clone())
    }

    pub fn active_runs(&self) -> Vec<&MatterRunItem> {
        if self.is_terminal() {
            return Vec::new();
        }
        self.runs.iter().filter(|r| r.is_active()).collect()
    }

    /// Returns authoritative `worker_runs` from Core, or synthesizes cleaned summaries
    /// from `runs` for sparse legacy/test fixtures (Item #735).
    pub fn effective_worker_runs(&self) -> Vec<peer_contract::responses::WorkerThreadSummary> {
        if !self.worker_runs.is_empty() {
            let mut summaries = self.worker_runs.clone();
            for worker in &mut summaries {
                if let Some(outcome) = stop_outcome(&worker.status, worker.host_status.as_deref()) {
                    worker.status = outcome.to_owned();
                    worker.is_active = false;
                }
            }
            return summaries;
        }
        let terminal = self.is_terminal();
        let sibling_count = self.runs.len().max(1);
        let mut out: Vec<peer_contract::responses::WorkerThreadSummary> = self
            .runs
            .iter()
            .map(|r| {
                let status = match r.stop_outcome().or(r.host_status.as_deref()) {
                    Some(
                        hs @ ("cancelled"
                        | "interrupted"
                        | "awaiting_approval"
                        | "waiting_agent"
                        | "verifying"
                        | "result_ready"
                        | "verification_failed"
                        | "awaiting_outcome"
                        | "stopping"),
                    ) => hs.to_owned(),
                    _ => r.state.clone(),
                };
                let runtime_id = r
                    .manifest_id
                    .as_deref()
                    .filter(|s| !s.is_empty())
                    .or_else(|| (!r.executor_kind.is_empty()).then_some(r.executor_kind.as_str()))
                    .unwrap_or("peer")
                    .to_owned();
                let title =
                    peer_state_kernel::derive_worker_title(&peer_state_kernel::WorkerTitleInput {
                        explicit_worker_title: (!r.role_label.trim().is_empty())
                            .then_some(r.role_label.as_str()),
                        matter_title: Some(&self.title),
                        summary: (!r.summary.trim().is_empty()).then_some(r.summary.as_str()),
                        sibling_run_count: sibling_count,
                        engine_label: Some(&runtime_id),
                        ..Default::default()
                    });
                let is_active = !terminal && r.is_active();
                peer_contract::responses::WorkerThreadSummary {
                    run_id: r.run_id.clone(),
                    session_id: r.session_id.clone(),
                    follow_up_epoch: r.follow_up_epoch,
                    worker_conversation_id: r.worker_conversation_id.clone(),
                    title,
                    status,
                    host_status: r.host_status.clone(),
                    runtime_id,
                    model_id: r.model.clone(),
                    reasoning_effort: r.effort.clone(),
                    started_at: self
                        .run_times
                        .get(&r.run_id)
                        .map(|(s, _)| s.clone())
                        .filter(|s| !s.is_empty()),
                    ended_at: self
                        .run_times
                        .get(&r.run_id)
                        .map(|(_, e)| e.clone())
                        .filter(|s| !s.is_empty()),
                    duration_ms: None,
                    is_active,
                    is_read_only: r.is_read_only,
                }
            })
            .collect();
        out.sort_by(|a, b| {
            b.is_active
                .cmp(&a.is_active)
                .then_with(|| b.started_at.cmp(&a.started_at))
                .then_with(|| b.follow_up_epoch.cmp(&a.follow_up_epoch))
                .then_with(|| b.run_id.cmp(&a.run_id))
        });
        out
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

/// Decoded response from `project.matter.close_preview`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct MatterClosePreviewResponse {
    pub ok: bool,
    pub revision: u64,
    pub brief_revision: Option<u64>,
    pub closing_blockers: Vec<MatterClosingBlocker>,
    pub code: Option<String>,
}

/// Request payload for `project.worktree.handoff_resolve`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MatterWorktreeHandoffRequest {
    pub workspace_id: String,
    pub matter_id: String,
    pub operation_id: String,
    pub action: String,
    pub cleanup_worktree: bool,
}

pub fn decode_close_preview(raw: MatterPreview) -> MatterClosePreviewResponse {
    MatterClosePreviewResponse {
        ok: raw.ok,
        revision: raw.revision.unwrap_or(1),
        brief_revision: raw.brief_revision,
        closing_blockers: blockers(raw.closing_blockers),
        code: raw.code,
    }
}

fn blockers(values: Option<Vec<Blocker>>) -> Vec<MatterClosingBlocker> {
    values
        .into_iter()
        .flatten()
        .filter_map(|v| match v {
            Blocker::Other(_) => Some("unknown".into()),
            Blocker::Code(s) => Some(s),
            Blocker::Detail { kind, code, .. } => code.or(kind),
        })
        .map(|code| MatterClosingBlocker::from_api_str(&code))
        .collect()
}

pub(crate) fn decode_gate(obj: &GateView, matter_id: &str) -> Option<DecisionGateCardModel> {
    let gate_id = obj
        .gate_id
        .clone()
        .or_else(|| obj.request_id.clone())
        .filter(|s| !s.is_empty())?;
    if obj.linked_coordination_request_id.is_some() {
        return None;
    }
    let legacy = obj.gate_id.is_none() && obj.request_id.is_some();
    let q0 = obj.questions.as_deref().and_then(|q| q.first());
    let question_id = q0
        .and_then(|q| q.question_id.clone())
        .or_else(|| obj.question_id.clone())
        .unwrap_or_else(|| "q-1".into());
    let prompt = q0
        .and_then(|q| {
            q.prompt
                .clone()
                .or_else(|| q.question.clone())
                .or_else(|| q.title.clone())
        })
        .or_else(|| obj.prompt.clone())
        .or_else(|| obj.question.clone())
        .or_else(|| obj.title.clone())
        .unwrap_or_default();
    let status = match obj.status.as_deref() {
        Some("cancelled" | "canceled") => DecisionGateStatus::Cancelled,
        Some("expired") => DecisionGateStatus::Expired,
        Some("answered" | "resolved") => DecisionGateStatus::Answered,
        _ if legacy && obj.answer_receipt_id.is_some() => DecisionGateStatus::Answered,
        _ if obj.settled_at.is_some() => DecisionGateStatus::Unknown,
        Some("open") => DecisionGateStatus::Open,
        None if legacy && obj.status.is_none() => DecisionGateStatus::Open,
        _ => DecisionGateStatus::Unknown,
    };
    let options: Vec<DecisionGateOption> = q0
        .and_then(|q| q.options.as_deref())
        .or(obj.options.as_deref())
        .unwrap_or_default()
        .iter()
        .map(|o| DecisionGateOption {
            label: o
                .label
                .clone()
                .or_else(|| o.title.clone())
                .unwrap_or_else(|| o.id.clone()),
            id: o.id.clone(),
            recommended: o.recommended.unwrap_or(false),
        })
        .collect();
    let answer = obj
        .answers
        .as_deref()
        .unwrap_or_default()
        .iter()
        .find(|a| a.question_id.as_deref() == Some(question_id.as_str()));
    let summary = answer
        .and_then(|a| {
            a.text.clone().or_else(|| {
                let opt = a.option_id.as_deref()?;
                options
                    .iter()
                    .find(|o| o.id == opt)
                    .map(|o| o.label.clone())
            })
        })
        .or_else(|| obj.owner_reply_summary.clone())
        .or_else(|| obj.answer_text.clone())
        .or_else(|| {
            let opt = obj.answer_option_id.as_deref()?;
            options
                .iter()
                .find(|o| o.id == opt)
                .map(|o| o.label.clone())
        });
    Some(DecisionGateCardModel {
        selected_option_id: None,
        rejected: false,
        binding: String::new(),
        number: 0,
        created_at: obj.created_at.clone().unwrap_or_default(),
        source_turn: obj.turn_id.clone().or_else(|| obj.source_turn_id.clone()),
        gate_id,
        matter_id: matter_id.into(),
        question_id,
        prompt,
        context_md: q0
            .and_then(|q| q.context_md.clone().or_else(|| q.context.clone()))
            .or_else(|| obj.context_md.clone())
            .or_else(|| obj.context.clone()),
        options,
        allow_free_text: q0
            .and_then(|q| q.allow_free_text)
            .or(obj.allow_free_text)
            .unwrap_or(true),
        answered_summary: obj.answered_summary.clone().or(summary),
        answered_time: if matches!(
            status,
            DecisionGateStatus::Open
                | DecisionGateStatus::Pending
                | DecisionGateStatus::UnknownPending
                | DecisionGateStatus::Staged
        ) {
            obj.answered_at.clone()
        } else {
            obj.answered_at
                .clone()
                .or_else(|| obj.settled_at.clone())
                .or_else(|| obj.updated_at.clone())
        },
        status,
    })
}

pub(crate) fn identity_field(fields: &[Option<&str>], effort: bool) -> Option<String> {
    fields
        .iter()
        .copied()
        .flatten()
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

pub fn decode_matter_detail(workspace_id: &str, raw: MatterView) -> Option<MatterDetailSnapshot> {
    let activities = timeline::decode_view_events(&raw);
    let m = raw.matter?;
    let matter_id = m.matter_id;
    let number = m.number.unwrap_or_default() as u32;
    let title = m.title.unwrap_or_else(|| matter_id.clone());
    let goal = m
        .goal
        .or_else(|| m.brief.as_ref()?.goal.clone())
        .unwrap_or_default();
    let (done_means, criterion_status) = match m.done_means.or_else(|| m.brief?.done_means) {
        Some(peer_contract::responses::AcceptanceCriteria::Text(t)) => {
            (vec![t], vec!["open".into()])
        }
        Some(peer_contract::responses::AcceptanceCriteria::Items(rows)) => {
            let st = vec!["open".into(); rows.len()];
            (rows, st)
        }
        Some(peer_contract::responses::AcceptanceCriteria::Criteria(rows)) => rows
            .into_iter()
            .map(|c| (c.text, c.status.unwrap_or_else(|| "open".into())))
            .unzip(),
        Some(peer_contract::responses::AcceptanceCriteria::Other(_)) | None => (vec![], vec![]),
    };
    let status = m.status.unwrap_or_else(|| "unknown".into());
    let lifecycle_state = m.lifecycle_state.unwrap_or_else(|| status.clone());
    let revision = m.revision.unwrap_or(1);
    let brief_revision = m.brief_revision.unwrap_or(1);
    let latest_seq = m.latest_seq.unwrap_or_default();
    let presentation = m.presentation.or(raw.presentation).as_ref().map(Into::into);
    let decision_source = m
        .open_gate
        .clone()
        .or_else(|| m.needs_you_decision.clone())
        .unwrap_or_default();
    let open_gate = m
        .open_gate
        .as_ref()
        .or(m.needs_you_decision.as_ref())
        .and_then(|g| decode_gate(g, &matter_id))
        .filter(|g| g.status == DecisionGateStatus::Open);
    let last_answered_gate = m
        .last_gate
        .as_ref()
        .or(m.last_decision_receipt.as_ref())
        .or(m.needs_you_decision.as_ref())
        .and_then(|g| decode_gate(g, &matter_id))
        .filter(|g| g.status == DecisionGateStatus::Answered)
        .or_else(|| {
            activities
                .iter()
                .rev()
                .filter(|e| {
                    e.kind == "decision_answered"
                        && e.facts.request_id.is_some()
                        && e.facts.answer_receipt_id.is_some()
                })
                .find_map(|e| {
                    let g = GateView {
                        gate_id: e.facts.gate_id.clone(),
                        request_id: e.facts.request_id.clone(),
                        question: e.facts.question.clone(),
                        answer_receipt_id: e.facts.answer_receipt_id.clone(),
                        linked_coordination_request_id: e
                            .facts
                            .linked_coordination_request_id
                            .clone(),
                        status: e.facts.status.clone(),
                        owner_reply_summary: e.facts.owner_reply_summary.clone(),
                        answered_summary: e
                            .facts
                            .answered_summary
                            .clone()
                            .or_else(|| e.facts.answer.clone()),
                        answered_at: e.facts.answered_at.clone(),
                        answer_text: e.facts.answer_text.clone(),
                        answer_option_id: e.facts.answer_option_id.clone(),
                        options: e.facts.options.clone(),
                        answers: e.facts.answers.clone(),
                        ..Default::default()
                    };
                    decode_gate(&g, &matter_id).filter(|g| g.status == DecisionGateStatus::Answered)
                })
        });
    let mut run_times = BTreeMap::new();
    let runs: Vec<MatterRunItem> = raw
        .runs
        .or(m.runs)
        .into_iter()
        .flatten()
        .filter_map(|r| {
            let run_id = r.run_id.or(r.id).or_else(|| r.session_id.clone())?;
            let session_id = r.session_id.unwrap_or_else(|| run_id.clone());
            let raw_title_candidate = r.title.as_deref().or(r.role_label.as_deref());
            let raw_role_fallback = r.role.as_deref();
            let role_label =
                peer_state_kernel::derive_worker_title(&peer_state_kernel::WorkerTitleInput {
                    explicit_worker_title: raw_title_candidate,
                    plan_title: raw_role_fallback,
                    matter_title: Some(&title),
                    summary: r.summary.as_deref(),
                    attempt_no: r.attempt_no,
                    sibling_run_count: 1,
                    engine_label: r.engine.as_deref().or(r.executor_kind.as_deref()),
                    ..Default::default()
                });
            let identity = r.runtime_identity.as_ref();
            let executor_kind = identity_field(
                &[
                    identity.and_then(|i| i.manifest_id.as_deref()),
                    identity.and_then(|i| i.run_runtime_kind.as_deref()),
                    r.engine.as_deref(),
                    r.executor_kind.as_deref(),
                    r.runtime_kind.as_deref(),
                    r.runtime.as_ref().and_then(|rt| rt.kind.as_deref()),
                ],
                false,
            )
            .unwrap_or_default();
            let mut steps: Vec<QuietStepItem> = r
                .steps
                .into_iter()
                .flatten()
                .enumerate()
                .map(|(idx, s)| QuietStepItem {
                    trace: Default::default(),
                    id: s.id.unwrap_or_else(|| format!("step-{idx}")),
                    tool_name: s
                        .tool_name
                        .or(s.title)
                        .or(s.kind)
                        .unwrap_or_else(|| "步骤".into()),
                    args_summary: s.args_summary.unwrap_or_default(),
                    result_summary: s
                        .result_summary
                        .or(s.summary)
                        .or(s.text)
                        .unwrap_or_default(),
                    duration_ms: s.duration_ms,
                    status: crate::rpc::conversation::step_status_from_str(
                        s.status.as_deref().unwrap_or_default(),
                    ),
                })
                .collect();
            for (idx, ev) in r.worker_events.into_iter().flatten().enumerate() {
                steps.push(QuietStepItem {
                    trace: Default::default(),
                    id: ev.id.unwrap_or_else(|| format!("wev-{idx}")),
                    tool_name: ev.kind.unwrap_or_else(|| "步骤".into()),
                    args_summary: String::new(),
                    result_summary: ev.summary.or(ev.body).unwrap_or_default(),
                    duration_ms: None,
                    status: crate::rpc::conversation::step_status_from_str(
                        ev.payload
                            .as_ref()
                            .and_then(|p| p.status.as_deref())
                            .unwrap_or_default(),
                    ),
                });
            }
            let started = r.started_at.or(r.created_at).unwrap_or_default();
            let ended = r
                .settled_at
                .or(r.ended_at)
                .or(r.completed_at)
                .or(r.updated_at)
                .unwrap_or_default();
            run_times.insert(run_id.clone(), (started, ended));
            let failure_code = if r.host_status.as_deref() == Some("awaiting_outcome") {
                Some("execution_outcome_unknown".into())
            } else {
                r.failure_reason_code
                    .or(r.failure_code)
                    .or(r.block_reason)
                    .filter(|c| !c.trim().is_empty())
            };
            let is_read_only = r.read_only.or(r.is_read_only).unwrap_or(matches!(
                r.execution_mode.as_deref(),
                Some("read_only" | "read_only_review" | "read_only_research")
            ));
            let binding = r.delivery_binding.as_ref();
            Some(MatterRunItem {
                approval_id: r.approval_id,
                worker_conversation_id: r.worker_conversation_id.filter(|s| !s.is_empty()),
                plan_id: r.plan_id,
                run_id,
                session_id,
                steps,
                follow_up_epoch: r.follow_up_epoch.or(r.epoch).unwrap_or_default(),
                role_label,
                executor_kind,
                manifest_id: identity_field(
                    &[
                        identity.and_then(|i| i.manifest_id.as_deref()),
                        r.manifest_id.as_deref(),
                    ],
                    false,
                ),
                model: identity_field(
                    &[
                        identity.and_then(|i| i.model.as_deref()),
                        r.model.as_deref(),
                    ],
                    false,
                ),
                effort: identity_field(
                    &[
                        identity.and_then(|i| i.effort.as_deref()),
                        r.effort.as_deref(),
                        r.reasoning_effort.as_deref(),
                    ],
                    true,
                ),
                attempt_id: r.attempt_id,
                result_id: r.result_id.filter(|s| !s.is_empty()),
                state: r.state.unwrap_or_else(|| "unknown".into()),
                host_status: r.host_status,
                is_read_only,
                worktree_path: r
                    .worktree_path
                    .or_else(|| binding.and_then(|b| b.worktree_path.clone()))
                    .or_else(|| r.git.as_ref()?.worktree_path.clone()),
                base_sha: r
                    .base_sha
                    .or_else(|| binding.and_then(|b| b.baseline_commit.clone()))
                    .or_else(|| binding.and_then(|b| b.base_commit.clone()))
                    .or_else(|| r.git.as_ref()?.base_sha.clone())
                    .or_else(|| r.git?.base_commit),
                summary: r
                    .summary
                    .or_else(|| {
                        r.finalization_state
                            .as_ref()
                            .and_then(|f| f.summary.clone())
                    })
                    .unwrap_or_default(),
                report_path: r.report_path,
                changed_files: r.changed_files.unwrap_or_default(),
                finalization_kind: r.finalization_state.and_then(|v| v.kind),
                failure_code,
                failure_message: r.failure_message,
                diagnostic_id: r.diagnostic_id,
                elapsed_label: r.elapsed_label,
            })
        })
        .collect();
    let failure_card = runs.first().and_then(|run| {
        let f = raw.current_failure.as_ref()?;
        if f.run_id.as_deref() != Some(run.run_id.as_str())
            || f.session_id.as_deref() != Some(run.session_id.as_str())
            || f.follow_up_epoch != Some(run.follow_up_epoch)
            || run.is_active()
            || matches!(
                run.host_status.as_deref(),
                Some("accepted" | "result_ready" | "completed")
            )
        {
            return None;
        }
        Some(FailureCardModel {
            cause_code: f.code.clone()?,
            diagnostic_id: f.diagnostic_id.clone().unwrap_or_default(),
            ..Default::default()
        })
    });
    let wait_links = m
        .wait_links
        .or(raw.wait_links)
        .into_iter()
        .flatten()
        .filter_map(|w| {
            let wait_id = w.wait_id.or(w.id)?;
            Some(MatterWaitLinkItem {
                label: w.label.unwrap_or_else(|| wait_id.clone()),
                wait_id,
                kind: w
                    .kind
                    .as_deref()
                    .map(MatterWaitKind::from_api_str)
                    .unwrap_or_default(),
                state: w
                    .state
                    .as_deref()
                    .map(MatterWaitState::from_api_str)
                    .unwrap_or_default(),
                url: w.url,
                deadline_at: w.deadline_at,
            })
        })
        .collect();
    let forced_close_blockers = activities
        .iter()
        .rev()
        .find(|ev| ev.kind == "matter_force_closed")
        .map(|ev| ev.closing_blockers.clone())
        .unwrap_or_default();
    let activity_cursor = raw.activity_page.and_then(|p| p.next_cursor);
    let delivery = m.delivery.map(|d| MatterDeliveryCandidate {
        review_id: d.review_id,
        status: d.status.unwrap_or_default(),
        summary: d.summary.unwrap_or_default(),
        verified_count: d.verified_count.unwrap_or_default(),
        total_checks: d.total_checks.unwrap_or_default(),
        waived_count: d.waived_count.unwrap_or_default(),
        accepted: d.accepted.unwrap_or_default(),
        integrated: d.integrated.unwrap_or_default(),
        evidence_refs: d.evidence_refs.unwrap_or_default(),
        report_path: d.report_path,
    });
    Some(MatterDetailSnapshot {
        created_at: m.created_at.unwrap_or_default(),
        criterion_status,
        has_more_activities: activity_cursor.is_some(),
        activity_cursor,
        decision_only: false,
        other_human_gate: m.other_human_gate == Some(true),
        decision_syncing: false,
        submission: DecisionSubmission::default(),
        review_target: None,
        run_times,
        decision_source,
        decision_answers: BTreeMap::new(),
        fenced_sessions: m.fenced_sessions.unwrap_or_default(),
        cancel_settling: m.cancel_settling == Some(true),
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
        spec_artifact: m.spec_artifact,
        report_artifact: m.latest_report_artifact,
        spec_markdown: m.spec_body.unwrap_or_default(),
        report_markdown: String::new(),
        diff_summary: m.diff_summary,
        worktree_facts: m.worktree_facts,
        delivery,
        runs,
        worker_runs: raw.worker_runs.or(m.worker_runs).unwrap_or_default(),
        activities,
        next_activity_seq: raw.next_activity_seq,
        wait_links,
        close_preview_verified: false,
        closing_blockers: blockers(raw.closing_blockers.or(m.closing_blockers)),
        evidence_refs: m.evidence_refs.unwrap_or_default(),
        failure_card,
        finalization_retryable: false,
        can_reopen: m.actions.and_then(|a| a.reopen) == Some(true),
        cancel_reason: m.cancel_reason,
        forced_close_blockers,
    })
}

mod timeline;
pub use timeline::decode_matter_events;
pub(crate) use timeline::merge as merge_matter_events;

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn stop_is_bound_to_the_displayed_run_and_epoch() {
        let mut d = MatterDetailSnapshot {
            workspace_id: "ws".into(),
            runs: vec![MatterRunItem {
                state: "running".into(),
                session_id: "s".into(),
                run_id: "r".into(),
                ..Default::default()
            }],
            ..Default::default()
        };
        let route = d.runs[0].route_key("ws");
        assert_eq!(d.stoppable_session(&route).as_deref(), Some("s"));
        assert_eq!(d.stoppable_session(&d.runs[0].route_key("other")), None);
        d.runs[0].follow_up_epoch = 1;
        assert_eq!(d.stoppable_session(&route), None);
        let next = d.runs[0].route_key("ws");
        d.runs[0].host_status = Some("stopping".into());
        assert_eq!(d.stoppable_session(&next), None);
        d.runs[0].host_status = Some("cancelled".into());
        assert_eq!(d.stoppable_session(&next), None);
        let mut compact = d.effective_worker_runs();
        assert_eq!(compact[0].status, "cancelled");
        compact[0].status = "stopping".into();
        compact[0].is_active = true;
        d.worker_runs = compact;
        let summary = d.effective_worker_runs();
        assert_eq!(summary[0].status, "cancelled");
        assert!(!summary[0].is_active);
        d.runs[0].host_status = None;
        d.status = "cancelled".into();
        assert_eq!(d.stoppable_session(&next), None);
    }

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
    }

    #[test]
    fn matter_detail_shows_structured_acceptance_criteria_in_order() {
        let detail = serde_json::from_value(json!({"ok":true,"matter":{"matterId":"m","doneMeans":[{"id":"a","text":"first","status":"met"},{"id":"b","text":"second","status":"open"}]}})).unwrap();
        assert_eq!(
            decode_matter_detail("w", detail).unwrap().done_means,
            ["first", "second"]
        );
    }

    #[test]
    fn failure_requires_matching_core_head() {
        let mut raw = json!({"ok":true,"matter":{"matterId":"m"},"runs":[{"runId":"r","sessionId":"s","followUpEpoch":1,"hostStatus":"failed","state":"settled","failureCode":"git_path_not_found","runtimeIdentity":{"manifestId":"peer","model":"actual","effort":"high"}}]});
        let read = |v| decode_matter_detail("w", serde_json::from_value(v).unwrap()).unwrap();
        assert!(read(raw.clone()).failure_card.is_none());
        raw["currentFailure"] =
            json!({"runId":"r","sessionId":"s","followUpEpoch":1,"code":"git_path_not_found"});
        let d = read(raw.clone());
        assert_eq!(d.runs[0].model.as_deref(), Some("actual"));
        assert_eq!(d.runs[0].effort.as_deref(), Some("high"));
        let f = d.failure_card.unwrap();
        assert!(f.turn_id.is_empty() && !f.retryable && f.diagnostic_id.is_empty());
        raw["currentFailure"]["followUpEpoch"] = json!(0);
        assert!(read(raw.clone()).failure_card.is_none());
        raw["currentFailure"]["followUpEpoch"] = json!(1);
        for state in ["running", "completed"] {
            raw["runs"]
                .as_array_mut()
                .unwrap()
                .insert(0, json!({"runId":"new","state":state}));
            assert!(read(raw.clone()).failure_card.is_none());
        }
    }
}

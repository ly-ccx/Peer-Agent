//! Delegated work-session supervisor: spawns canonical `GoalPlan`s + child conversations,
//! schedules slots/worktrees, drives worker episodes via `NativeSessionHost`, evaluates
//! host Evidence verdicts & policy/user acceptance, and emits canonical inbox events.
//!
//! Matches `packages/runtime-node/src/project-agent/session-supervisor.mjs` (ADR 80, 85, 88, 91, 103, 116).

use crate::{
    BotListSession, BotProfile, BotProfileStore, INTERACTIVE_INSPECT_CAPABILITY,
    INTERACTIVE_INSPECT_TOOL, InteractiveContentBridge, ObjectiveStore, ProjectError, ProjectInbox,
    WorkSessionInteractiveContext, WorkSessionInteractiveProvider,
    acceptance::{
        AcceptanceDecision, AcceptanceFacts, HostAuthorityFacts, compute_verification_verdict,
        decide_session_acceptance,
    },
    atomic_write, interactive_context_extension, is_interactive_results_enabled_in_settings,
    now_iso,
    scheduler::{ExecutionScheduler, SelectionOutcome},
    sha256_json,
    verifier::{delegated_access, resolve_work_session_profile_with_interactive},
    worktree::{self, Baseline, GoalWorktreeAdapter, HandoffOutcome, WorktreeHandle},
};
use peer_protocol::{
    HostSurface, WorkingPlanSnapshot,
    interactive_result::{
        INTERACTIVE_PUBLISH_CAPABILITY, INTERACTIVE_PUBLISH_TOOL, InteractiveOwner,
    },
};
use peer_runtime::{
    CancellationToken,
    conversation_host::{
        ConversationOptions, DelegatedCriterionFact, DelegatedInput, DelegatedTaskContract,
        NativeConversationRuntime,
    },
    model::NativeModel,
    native_exec::{execute_plan, recover_plan},
    providers::{CapabilityProvider, RuntimeMode},
    session_host::{EpisodeOutcome, PermissionInput},
};
use peer_store::delegation_handoff::{DelegationHandoff, split_legacy_handoff};
use peer_store::{
    ApprovalDecision, ApprovalState, ApprovalStore, ConversationStore, DirectoryLock, HostApproval,
    HostToolEvidence, NewConversation, NewProjectConversation, ToolProvenance, WorkingPlanStore,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::{HashMap, HashSet, VecDeque},
    fs::{self, File},
    io::{self, Read, Seek, SeekFrom},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, OnceLock, RwLock},
    time::{Duration, SystemTime},
};

mod approval_recovery;
pub(crate) mod autonomy;
pub(crate) mod checkpoint;
mod coordination_erasure;
mod followup;
mod isolation;
pub(crate) mod parent_coordination;
pub(crate) use followup::SessionMessageSender;
pub use followup::{MessageSessionOutcome, MessageSessionRequest};
mod external_verifier;
pub(crate) mod external_worker;
pub(crate) mod gate;
mod runtime_identity;
mod terminal;
mod verification;
mod worker_fence;
mod worktree_lifecycle;
pub use worktree_lifecycle::{DEFAULT_WORKTREE_GC_MIN_IDLE_SECS, WorktreeGcSweepReport};
pub(crate) use worktree_lifecycle::{
    WORKTREE_WRITE_RECONCILIATION, worktree_write_reconciliation_pending,
};

const LOCK_TIMEOUT: Duration = Duration::from_secs(5);
const DELEGATION_MARKER: &[u8] = b"\"delegationOrigin\"";
const LARGE_PLAN_THRESHOLD: u64 = 256 * 1024;
const LARGE_PLAN_HEAD_BYTES: usize = 32 * 1024;
const LARGE_PLAN_TAIL_BYTES: usize = 128 * 1024;

type FileStamp = (u64, Option<SystemTime>);

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PlanIndexMetaRow {
    plan_id: Option<String>,
    conversation_id: Option<String>,
    title: Option<String>,
    status: Option<String>,
    updated_at: Option<String>,
    result_accepted_at: Option<String>,
    result_accepted_by: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PhaseSummary {
    phase: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct DelegationOriginSummary {
    workspace_id: Option<String>,
    session_id: Option<String>,
    matter_id: Option<String>,
    worker_conversation_id: Option<String>,
    phase: Option<String>,
    read_only: Option<bool>,
    priority: Option<String>,
    plan_approval_id: Option<String>,
    superseded_by: Option<String>,
    anchor_message_id: Option<String>,
    anchor_message_ids: Option<Vec<String>>,
    agent_wait_message_id: Option<String>,
    cancellation: Option<PhaseSummary>,
    takeover: Option<PhaseSummary>,
    follow_up_epoch: Option<u64>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RunnerSummary {
    status: Option<String>,
    blocked_reason: Option<String>,
    waiting_on_user: Option<bool>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct AcceptanceSummary {
    accepted_at: Option<String>,
    accepted_by: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct DeliveryBindingSummary {
    worktree_path: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct DeliveryHandoffSummary {
    status: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PlanSummaryDoc {
    plan_id: Option<String>,
    conversation_id: Option<String>,
    title: Option<String>,
    status: Option<String>,
    updated_at: Option<String>,
    delegation_origin: Option<DelegationOriginSummary>,
    runner: Option<RunnerSummary>,
    result_acceptance: Option<AcceptanceSummary>,
    delivery_binding: Option<DeliveryBindingSummary>,
    delivery_handoff: Option<DeliveryHandoffSummary>,
}

/// The desktop host's recovery/watch sweeps need lifecycle facts but do not
/// need the Plan's goal, rendered report, prompt, or evidence bodies.
#[derive(Default, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase")]
struct MaintenancePlanProjection {
    plan_id: Value,
    title: Value,
    conversation_id: Value,
    status: Value,
    created_at: Value,
    updated_at: Value,
    delegation_origin: Value,
    result_acceptance: Value,
    tasks: Value,
    runner: Value,
    timing: Value,
    progress_emitted_at: Value,
    failure_log: Value,
    run_trace: Value,
    verification_report: Value,
    delivery_handoff: Value,
    delivery_binding: Value,
    worktree_cleanup: Value,
    worktree_operation: Value,
    session_execution: Value,
}

#[derive(Debug, Default)]
struct PlanIndexCache {
    index_stamp: Option<peer_store::SourceRevision>,
    index_rows: Vec<PlanIndexMetaRow>,
    /// Maps `plan_id -> (stamp, Some(summary) | None for non-delegated plans)`.
    entries: HashMap<String, (FileStamp, Option<WorkSessionSummary>)>,
}

fn file_stamp(path: &Path) -> Option<FileStamp> {
    let meta = fs::metadata(path).ok()?;
    Some((meta.len(), meta.modified().ok()))
}

fn find_bytes(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() {
        return Some(0);
    }
    let n = needle.len();
    if haystack.len() < n {
        return None;
    }
    if n == 1 {
        return haystack.iter().position(|&b| b == needle[0]);
    }
    let mut skip = [n; 256];
    for (idx, &b) in needle[..n - 1].iter().enumerate() {
        skip[usize::from(b)] = n - 1 - idx;
    }
    let last = needle[n - 1];
    let mut i = 0usize;
    let limit = haystack.len() - n;
    while i <= limit {
        let cur_last = haystack[i + n - 1];
        if cur_last == last && haystack[i..i + n - 1] == needle[..n - 1] {
            return Some(i);
        }
        i += skip[usize::from(cur_last)];
    }
    None
}

fn contains_bytes(haystack: &[u8], needle: &[u8]) -> bool {
    find_bytes(haystack, needle).is_some()
}

fn extract_top_level_field<T: for<'de> Deserialize<'de>>(buf: &[u8], key: &str) -> Option<T> {
    let pattern = format!("\n  \"{key}\":");
    let pos = find_bytes(buf, pattern.as_bytes())?;
    let val_slice = &buf[pos + pattern.len()..];
    serde_json::Deserializer::from_slice(val_slice)
        .into_iter::<T>()
        .next()?
        .ok()
}

#[allow(clippy::too_many_arguments)]
fn derive_status_fields(
    plan_status: &str,
    accepted: bool,
    superseded: bool,
    phase: Option<&str>,
    agent_wait_msg: bool,
    cancel_phase: Option<&str>,
    takeover_phase: Option<&str>,
    runner_status: Option<&str>,
    runner_blocked_reason: Option<&str>,
    runner_waiting_on_user: bool,
) -> String {
    if phase == Some("awaiting_outcome")
        && runner_blocked_reason == Some("execution_outcome_unknown")
    {
        return "awaiting_outcome".to_owned();
    }
    if plan_status == "cancelled" || cancel_phase == Some("completed") {
        return "cancelled".to_owned();
    }
    if plan_status == "failed" {
        return "failed".to_owned();
    }
    if accepted {
        return "accepted".to_owned();
    }
    if cancel_phase == Some("awaiting_outcome") || takeover_phase == Some("awaiting_outcome") {
        return "awaiting_outcome".to_owned();
    }
    if cancel_phase == Some("stopping") {
        return "stopping".to_owned();
    }
    if takeover_phase == Some("stopping") {
        return "starting".to_owned();
    }
    if superseded && plan_status != "completed" {
        return "superseded".to_owned();
    }
    if phase == Some("blocked") {
        return if runner_blocked_reason == Some(WORKTREE_WRITE_RECONCILIATION) {
            "paused"
        } else {
            "blocked"
        }
        .to_owned();
    }
    if (phase == Some("paused") || runner_status == Some("paused")) && plan_status != "completed" {
        return "paused".to_owned();
    }
    let needs_user = phase == Some("awaiting_approval")
        || plan_status == "awaiting_approval"
        || (runner_waiting_on_user && runner_status != Some("paused") && !superseded)
        || (runner_status == Some("blocked")
            && runner_blocked_reason == Some("manual_dod_confirmation_required"));
    if needs_user || runner_status == Some("waiting_user") {
        return "waiting_user".to_owned();
    }
    if runner_status == Some("budget_exhausted") {
        return "waiting_user".to_owned();
    }
    if (runner_blocked_reason == Some("waiting_parent_agent")
        || (agent_wait_msg && runner_status != Some("waiting_user")))
        && phase != Some("paused")
        && !superseded
        && runner_status != Some("paused")
    {
        return "waiting_agent".to_owned();
    }
    if phase == Some("verifying") {
        return "verifying".to_owned();
    }
    if runner_status == Some("blocked") {
        return "waiting_agent".to_owned();
    }
    if plan_status == "completed" {
        if matches!(
            runner_status,
            Some("running" | "resuming" | "compacting" | "exploring")
        ) {
            return "running".to_owned();
        }
        return "result_ready".to_owned();
    }
    if phase == Some("starting") {
        return "starting".to_owned();
    }
    if phase == Some("queued")
        || matches!(
            plan_status,
            "approved" | "accepted" | "paused" | "interrupted"
        )
    {
        return "queued".to_owned();
    }
    "running".to_owned()
}

fn derive_doc_status(doc: &PlanSummaryDoc, origin: &DelegationOriginSummary) -> String {
    let superseded = origin
        .superseded_by
        .as_deref()
        .is_some_and(|s| !s.is_empty());
    let accepted = doc
        .result_acceptance
        .as_ref()
        .and_then(|a| a.accepted_at.as_deref())
        .is_some();
    let runner = doc.runner.as_ref();
    derive_status_fields(
        doc.status.as_deref().unwrap_or(""),
        accepted,
        superseded,
        origin.phase.as_deref(),
        origin
            .agent_wait_message_id
            .as_deref()
            .is_some_and(|s| !s.is_empty()),
        origin
            .cancellation
            .as_ref()
            .and_then(|c| c.phase.as_deref()),
        origin.takeover.as_ref().and_then(|t| t.phase.as_deref()),
        runner.and_then(|r| r.status.as_deref()),
        runner.and_then(|r| r.blocked_reason.as_deref()),
        runner.and_then(|r| r.waiting_on_user) == Some(true),
    )
}

fn normalize_summary_phase(status: &str, raw_phase: Option<&str>) -> String {
    if matches!(status, "accepted" | "failed" | "cancelled" | "superseded")
        && matches!(
            raw_phase,
            None | Some("queued" | "starting" | "running" | "verifying")
        )
    {
        return status.to_owned();
    }
    raw_phase.unwrap_or("queued").to_owned()
}

fn summarize_doc(doc: &PlanSummaryDoc) -> Option<WorkSessionSummary> {
    let origin = doc.delegation_origin.as_ref()?;
    let workspace_id = origin
        .workspace_id
        .as_deref()
        .filter(|s| !s.is_empty())?
        .to_owned();
    let plan_conversation_id = doc.conversation_id.clone().unwrap_or_default();
    let session_id = origin
        .session_id
        .clone()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| plan_conversation_id.clone());
    let conversation_id = origin
        .worker_conversation_id
        .as_deref()
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .unwrap_or(plan_conversation_id);
    let acceptance = doc.result_acceptance.as_ref();
    let anchor_message_ids = origin
        .anchor_message_ids
        .as_ref()
        .filter(|a| !a.is_empty())
        .cloned()
        .unwrap_or_else(|| {
            origin
                .anchor_message_id
                .as_deref()
                .filter(|s| !s.is_empty())
                .map(|s| vec![s.to_owned()])
                .unwrap_or_default()
        });
    let status = derive_doc_status(doc, origin);
    let phase = normalize_summary_phase(&status, origin.phase.as_deref());
    Some(WorkSessionSummary {
        session_id,
        workspace_id,
        conversation_id,
        plan_id: doc.plan_id.clone().unwrap_or_default(),
        title: doc.title.clone().unwrap_or_default(),
        status,
        phase,
        read_only: origin.read_only == Some(true),
        priority: origin
            .priority
            .clone()
            .unwrap_or_else(|| "normal".to_owned()),
        updated_at: doc.updated_at.clone().unwrap_or_default(),
        accepted: acceptance.and_then(|a| a.accepted_at.as_deref()).is_some(),
        result_accepted_at: acceptance.and_then(|a| a.accepted_at.clone()),
        matter_id: origin.matter_id.clone(),
        accepted_by: acceptance.and_then(|a| a.accepted_by.clone()),
        worktree_path: doc
            .delivery_binding
            .as_ref()
            .and_then(|d| d.worktree_path.clone()),
        approval_id: origin.plan_approval_id.clone(),
        handoff_status: doc.delivery_handoff.as_ref().and_then(|h| h.status.clone()),
        anchor_message_ids,
        follow_up_epoch: origin.follow_up_epoch,
    })
}

fn read_exact_or_eof(file: &mut File, buf: &mut Vec<u8>, limit: usize) -> io::Result<()> {
    buf.clear();
    file.take(limit as u64).read_to_end(buf)?;
    Ok(())
}

fn extract_large_plan_summary(
    file: &mut File,
    file_len: u64,
    pid: &str,
    index_row: &PlanIndexMetaRow,
) -> Option<WorkSessionSummary> {
    let mut head = Vec::with_capacity(LARGE_PLAN_HEAD_BYTES.min(file_len as usize));
    file.seek(SeekFrom::Start(0)).ok()?;
    read_exact_or_eof(file, &mut head, LARGE_PLAN_HEAD_BYTES).ok()?;

    // Confirm 2-space pretty-printed root layout before skipping the middle trace body.
    if extract_top_level_field::<String>(&head, "planId").as_deref() != Some(pid) {
        return None;
    }

    let tail_len = (LARGE_PLAN_TAIL_BYTES as u64).min(file_len);
    let mut tail = Vec::with_capacity(tail_len as usize);
    file.seek(SeekFrom::Start(file_len.saturating_sub(tail_len)))
        .ok()?;
    read_exact_or_eof(file, &mut tail, tail_len as usize).ok()?;

    // If `delegationOrigin` sits outside both head and tail windows, return `None` to trigger full-file fallback.
    let origin: DelegationOriginSummary = extract_top_level_field(&tail, "delegationOrigin")
        .or_else(|| extract_top_level_field(&head, "delegationOrigin"))?;

    let runner = extract_top_level_field::<RunnerSummary>(&tail, "runner")
        .or_else(|| extract_top_level_field::<RunnerSummary>(&head, "runner"));
    let result_acceptance = extract_top_level_field::<AcceptanceSummary>(&tail, "resultAcceptance")
        .or_else(|| extract_top_level_field::<AcceptanceSummary>(&head, "resultAcceptance"))
        .or_else(|| {
            (index_row.result_accepted_at.is_some() || index_row.result_accepted_by.is_some()).then(
                || AcceptanceSummary {
                    accepted_at: index_row.result_accepted_at.clone(),
                    accepted_by: index_row.result_accepted_by.clone(),
                },
            )
        });
    let delivery_binding =
        extract_top_level_field::<DeliveryBindingSummary>(&head, "deliveryBinding").or_else(|| {
            extract_top_level_field::<DeliveryBindingSummary>(&tail, "deliveryBinding")
        });
    let delivery_handoff =
        extract_top_level_field::<DeliveryHandoffSummary>(&tail, "deliveryHandoff").or_else(|| {
            extract_top_level_field::<DeliveryHandoffSummary>(&head, "deliveryHandoff")
        });

    let doc = PlanSummaryDoc {
        plan_id: Some(pid.to_owned()),
        conversation_id: extract_top_level_field::<String>(&head, "conversationId")
            .or_else(|| extract_top_level_field::<String>(&tail, "conversationId"))
            .or_else(|| index_row.conversation_id.clone()),
        title: extract_top_level_field::<String>(&head, "title")
            .or_else(|| extract_top_level_field::<String>(&tail, "title"))
            .or_else(|| index_row.title.clone()),
        status: extract_top_level_field::<String>(&head, "status")
            .or_else(|| extract_top_level_field::<String>(&tail, "status"))
            .or_else(|| index_row.status.clone()),
        updated_at: extract_top_level_field::<String>(&tail, "updatedAt")
            .or_else(|| extract_top_level_field::<String>(&head, "updatedAt"))
            .or_else(|| index_row.updated_at.clone()),
        delegation_origin: Some(origin),
        runner,
        result_acceptance,
        delivery_binding,
        delivery_handoff,
    };
    summarize_doc(&doc)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SpawnCriterion {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    pub kind: String,
    #[serde(default)]
    pub description: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expect: Option<String>,
}

#[derive(Debug, Clone)]
pub struct SpawnSessionRequest {
    pub workspace_id: String,
    pub workspace_path: PathBuf,
    pub parent_conversation_id: String,
    pub anchor_message_ids: Vec<String>,
    pub input_id: String,
    pub surface: String,
    pub title: String,
    pub brief: String,
    pub kind: String,
    pub read_only: bool,
    pub resource_tags: Vec<String>,
    pub required_capabilities: Vec<String>,
    pub success_criteria: Vec<SpawnCriterion>,
    pub priority: String,
    pub depends_on: Vec<String>,
    pub supersedes: Option<String>,
    pub objective_id: Option<String>,
    pub isolation: String,
    pub target_repo: Option<String>,
    pub base_ref: Option<String>,
    pub runtime_spec: Option<peer_protocol::runtime_harness::WorkerRuntimeSpec>,
    pub worker_model_selection: Value,
}

/// Default per-episode turn budget for delegated worker sessions.
/// Sized to comfortably cover real multi-file inspection, editing, build/typecheck,
/// and final reporting without tripping premature `agent_loop_exhausted` failures.
pub const DEFAULT_WORKER_MAX_TURNS: Option<usize> = None;

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkSessionSummary {
    pub session_id: String,
    pub workspace_id: String,
    pub conversation_id: String,
    pub plan_id: String,
    pub title: String,
    pub status: String,
    pub phase: String,
    pub read_only: bool,
    pub priority: String,
    pub updated_at: String,
    pub accepted: bool,
    #[serde(skip)]
    pub result_accepted_at: Option<String>,
    #[serde(skip)]
    pub matter_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub accepted_by: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approval_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub handoff_status: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub anchor_message_ids: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub follow_up_epoch: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkSessionReport {
    pub summary: WorkSessionSummary,
    pub task_brief: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delivery_binding: Option<Value>,
    pub evidence_refs: Vec<String>,
    pub changed_files: Vec<String>,
    pub verdict_outcome: String,
    pub independent_verifier: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending_agent_question: Option<String>,
    pub worker_output: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub report_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub report_bytes: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub diff_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub diff_summary: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failure_code: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failure_detail: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub working_plan: Option<WorkingPlanSnapshot>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SessionControlOrigin {
    User,
    ProjectAgent,
    ProjectAgentCleanup,
    HistoryRecovery,
}

pub(crate) struct SessionDependencies<'a> {
    summaries: &'a [WorkSessionSummary],
    statuses: std::cell::OnceCell<HashMap<(&'a str, &'a str), &'a str>>,
}

impl<'a> SessionDependencies<'a> {
    pub(crate) fn new(summaries: &'a [WorkSessionSummary]) -> Self {
        Self {
            summaries,
            statuses: Default::default(),
        }
    }

    pub(crate) fn queue_reason(&self, plan: &Value, workspace: &str) -> Option<String> {
        let deps = plan["delegationOrigin"]["dependsOn"].as_array()?;
        let mut failed = false;
        for id in deps
            .iter()
            .filter_map(Value::as_str)
            .filter(|id| !id.is_empty())
        {
            let statuses = self.statuses.get_or_init(|| {
                self.summaries
                    .iter()
                    .filter(|s| !s.session_id.is_empty())
                    .map(|s| {
                        (
                            (s.workspace_id.as_str(), s.session_id.as_str()),
                            s.status.as_str(),
                        )
                    })
                    .collect()
            });
            match statuses.get(&(workspace, id)) {
                None => return Some("dependency_missing".into()),
                Some(&("failed" | "cancelled")) => failed = true,
                _ => {}
            }
        }
        failed.then(|| "dependency_failed".into())
    }
}
fn supervisor_completion_refs(rows: Vec<Value>) -> HashSet<String> {
    rows.into_iter()
        .filter(|row| row["capabilityId"] != peer_protocol::WORKING_PLAN_CAPABILITY)
        .filter_map(|row| row["evidenceRef"].as_str().map(str::to_owned))
        .collect()
}

type RosterListener = std::sync::Arc<dyn Fn(Value) + Send + Sync>;
pub struct SessionSupervisor {
    roster_listener: std::sync::OnceLock<RosterListener>,
    data_home: PathBuf,
    surface: HostSurface,
    goal_plans_dir: PathBuf,
    conversations: ConversationStore,
    approvals: ApprovalStore,
    profiles: BotProfileStore,
    inbox: ProjectInbox,
    scheduler: ExecutionScheduler,
    worktrees: GoalWorktreeAdapter,
    path_leases: Arc<crate::matter::path_lease::PathLeaseManager>,
    plan_cache: Mutex<PlanIndexCache>,
    empty_queues: Mutex<HashMap<String, (String, std::time::Instant)>>,
    transitions: Arc<Mutex<()>>,
    worker_episodes: Mutex<HashMap<String, worker_fence::Episode>>,
    cleanup_previews: Mutex<worktree::workbench::Previews>,
    parent_coordination: Option<Arc<crate::CoordinationHub>>,
    verifying_sessions: Mutex<HashMap<String, verification::ActiveVerification>>,
    interactive_bridge: RwLock<Option<Arc<dyn InteractiveContentBridge>>>,
    interactive_enabled_override: RwLock<Option<bool>>,
}

fn resolve_confined_criterion_path(
    ws_root: &Path,
    canon_root: &Path,
    rel_path: &str,
) -> Option<PathBuf> {
    if rel_path.is_empty() {
        return None;
    }
    let direct = ws_root.join(rel_path);
    if let Ok(canon) = fs::canonicalize(&direct)
        && canon.starts_with(canon_root)
    {
        return Some(canon);
    }
    // Multi-repo workspace fallback: when the bound workspace contains child repo folders
    // (e.g. `peer-dev/Peer-Agent/...`), resolve an unambiguous unique child match confined
    // strictly inside `canon_root`.
    if Path::new(rel_path).is_absolute() {
        return None;
    }
    let mut matches = Vec::new();
    let entries = fs::read_dir(ws_root).ok()?;
    for entry in entries.flatten() {
        let name = entry.file_name();
        if name.to_string_lossy().starts_with('.') {
            continue;
        }
        let child = entry.path();
        if !child.is_dir() {
            continue;
        }
        if let Ok(canon) = fs::canonicalize(child.join(rel_path))
            && canon.starts_with(canon_root)
        {
            matches.push(canon);
            if matches.len() > 1 {
                return None;
            }
        }
    }
    matches.into_iter().next()
}

/// The native worker hosts share the same frozen selection. Coordinated
/// legacy plans load their binding through the goal runner.
pub fn frozen_worker_selection(origin: &Value) -> Option<&Value> {
    if origin["coordinationBinding"].is_object() {
        return None;
    }
    let worker = &origin["modelSelection"]["worker"];
    let provider = worker["providerId"].as_str()?;
    let model = worker["modelId"].as_str()?;
    (!provider.is_empty()
        && provider != "native"
        && !model.is_empty()
        && (model != "default" || worker["modelProviderId"] != provider))
        .then_some(worker)
}

fn normalize_model_selection_slot(raw: &Value) -> Value {
    let model_id = raw["modelId"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("default");
    let provider_id = raw["providerId"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            raw["modelProviderId"]
                .as_str()
                .map(str::trim)
                .filter(|s| !s.is_empty())
        })
        .unwrap_or("native");
    let model_provider_id = raw["modelProviderId"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(provider_id);
    let family = raw["family"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| {
            if model_id.contains("claude") {
                "anthropic"
            } else if model_id.contains("gemini") {
                "google"
            } else {
                "openai"
            }
        });
    let mut slot = json!({
        "providerId": provider_id,
        "modelId": model_id,
        "modelProviderId": model_provider_id,
        "family": family,
    });
    if let Some(effort) = raw["reasoningEffort"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        slot["reasoningEffort"] = json!(effort);
    }
    if let Some(runtime) = raw["runtimeId"].as_str() {
        slot["runtimeId"] = json!(runtime);
    }
    if let Some(fast) = raw["fastMode"].as_bool() {
        slot["fastMode"] = json!(fast);
    }
    slot
}

fn canonical_model_selection_snapshot(worker_raw: &Value, resolved_at: &str) -> Value {
    let worker = normalize_model_selection_slot(worker_raw);
    let mut verifier = worker.clone();
    verifier["sameFamilyAsWorker"] = json!(true);
    json!({
        "worker": worker,
        "explorer": worker,
        "verifier": verifier,
        "source": {
            "worker": "auto",
            "explorer": "auto",
            "verifier": "auto",
        },
        "resolvedAt": resolved_at,
    })
}

fn placeholder_model_name(value: &str) -> bool {
    let trimmed = value.trim();
    trimmed.is_empty() || trimmed.eq_ignore_ascii_case("default")
}

fn is_placeholder_provider(value: &str) -> bool {
    placeholder_model_name(value) || value.eq_ignore_ascii_case("native")
}

/// A slot the dispatcher did not choose. `{ modelProviderId: "m-1" }` is explicit
/// even without a model id; `"default"` plus a native provider is not.
fn worker_slot_is_unspecified(raw: &Value) -> bool {
    if let Some(text) = raw.as_str() {
        return placeholder_model_name(text);
    }
    if !raw.is_object() {
        return true;
    }
    let model = raw["modelId"].as_str().unwrap_or("").trim();
    if !placeholder_model_name(model) {
        return false;
    }
    let provider = raw["modelProviderId"]
        .as_str()
        .map(str::trim)
        .filter(|id| !id.is_empty())
        .or_else(|| {
            raw["providerId"]
                .as_str()
                .map(str::trim)
                .filter(|id| !id.is_empty())
        });
    provider.is_none_or(is_placeholder_provider)
}

/// Peer dispatches with no override used to freeze the placeholder `"default"`.
/// Persist the same role resolution the episode loads when nothing is frozen.
fn resolved_dispatch_worker_selection(
    home: &Path,
    read_only: bool,
    peer: bool,
    profile_policy: Option<&Value>,
    explicit: &Value,
) -> Value {
    if !peer || !worker_slot_is_unspecified(explicit) {
        return explicit.clone();
    }
    peer_runtime::model_catalog::resolve_role_model(
        home,
        if read_only {
            "explorer"
        } else {
            "session_worker"
        },
        profile_policy,
        None,
        None,
        None,
        false,
    )
    .map(|selection| selection.selection)
    .unwrap_or_else(|_| explicit.clone())
}

fn plan_approval_required(policy: &str, read_only: bool) -> bool {
    match policy {
        "always" => true,
        "writes" => !read_only,
        _ => false,
    }
}

pub(crate) fn derive_session_status(plan: &Value) -> String {
    let origin = &plan["delegationOrigin"];
    let runner = &plan["runner"];
    let superseded = origin["supersededBy"]
        .as_str()
        .is_some_and(|s| !s.is_empty());
    let accepted = plan["resultAcceptance"]["acceptedAt"].as_str().is_some();
    derive_status_fields(
        plan["status"].as_str().unwrap_or(""),
        accepted,
        superseded,
        origin["phase"].as_str(),
        origin["agentWaitMessageId"]
            .as_str()
            .is_some_and(|s| !s.is_empty()),
        origin["cancellation"]["phase"].as_str(),
        origin["takeover"]["phase"].as_str(),
        runner["status"].as_str(),
        runner["blockedReason"].as_str(),
        runner["waitingOnUser"].as_bool() == Some(true),
    )
}

// Record transitions at the durable write boundary, not when a renderer polls.
fn session_execution_times(plan: &Value, previous: &Value, at: &str) -> Value {
    let origin = &plan["delegationOrigin"];
    let previous_origin = &previous["delegationOrigin"];
    let mut times = json!({});
    for key in ["startedAt", "endedAt"] {
        if let Some(value) = previous["sessionExecution"][key]
            .as_str()
            .or_else(|| plan["sessionExecution"][key].as_str())
        {
            times[key] = json!(value);
        }
    }
    if times["startedAt"].is_null()
        && previous_origin.is_object()
        && origin["phase"] == "running"
        && previous_origin["phase"] != "running"
    {
        times["startedAt"] = json!(at);
    }
    // Imported terminal plans have no observed transition to timestamp.
    if times["endedAt"].is_null()
        && previous_origin.is_object()
        && session_execution_ended(plan)
        && !session_execution_ended(previous)
    {
        times["endedAt"] = json!(at);
    }
    times
}

fn session_execution_ended(plan: &Value) -> bool {
    let origin = &plan["delegationOrigin"];
    if !origin.is_object() {
        return false;
    }
    let verifying = origin["phase"] == "verifying";
    let lifecycle = crate::session_projection::decide_lifecycle(plan, false, verifying, None, None);
    matches!(
        lifecycle.status.as_str(),
        "accepted" | "result_ready" | "failed" | "cancelled" | "superseded"
    ) || lifecycle.follow_up.reason == "verification_failed"
}

fn is_manual_criterion_approved(plan: &Value, criterion_id: &str) -> bool {
    let confirmations = plan["manualConfirmations"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    crate::acceptance::is_manual_criterion_confirmed(confirmations, criterion_id)
}

fn close_gate_passed_for_list(plan: &Value, known_refs: &HashSet<String>) -> bool {
    let Some(criteria) = plan["successCriteria"].as_array() else {
        return true;
    };
    if criteria.is_empty() {
        return true;
    }
    let results = plan["criterionResults"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    let reviews = plan["modelReviews"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    let source_rev = plan["modelReviewSourceRevision"].as_str().unwrap_or("");
    let verifier_runs = plan["runner"]["verifierRuns"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or(&[]);

    let advisory_review = crate::acceptance::independent_review_not_required(plan);
    for criterion in criteria {
        let Some(cid) = criterion["id"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        let kind = criterion["kind"].as_str().unwrap_or("");
        if kind == "model_review" {
            let review_ok = reviews
                .iter()
                .rev()
                .find(|r| r["criterionId"].as_str() == Some(cid))
                .is_some_and(|review| {
                    let evs: Vec<&str> = review["evidenceRefs"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .collect();
                    let evs_valid = !evs.is_empty() && evs.iter().all(|r| known_refs.contains(*r));
                    if review["passed"] != true || !evs_valid {
                        return false;
                    }
                    if !source_rev.is_empty() {
                        let run_id = review["verifierRunId"].as_str().unwrap_or("");
                        review["sourceRevision"].as_str() == Some(source_rev)
                            && verifier_runs.iter().any(|run| {
                                run["verifierRunId"].as_str() == Some(run_id)
                                    && run["status"].as_str() == Some("passed")
                            })
                    } else {
                        plan["delegationOrigin"]["independentVerifier"].as_str() == Some("passed")
                    }
                });
            if !review_ok
                && !advisory_review
                && !crate::acceptance::criterion_verified_by_independent_report(
                    plan, cid, known_refs,
                )
            {
                return false;
            }
            continue;
        }
        if kind == "manual" {
            // Pending manual criteria ARE the human confirmation gate; blocking human_gate
            // on unapproved manual criteria creates a Catch-22 where the user is never prompted.
            continue;
        }
        let is_auto = matches!(kind, "command" | "test" | "file-contains" | "file-exists");
        if !is_auto && is_manual_criterion_approved(plan, cid) {
            continue;
        }
        let result_ok = results
            .iter()
            .find(|r| r["criterionId"].as_str() == Some(cid))
            .is_some_and(|result| {
                if result["passed"] != true {
                    return false;
                }
                let single_ok = result["evidenceRef"]
                    .as_str()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .is_some_and(|r| known_refs.contains(r));
                let multi_ok = result["evidenceRefs"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .any(|r| known_refs.contains(r));
                single_ok || multi_ok
            });
        if result_ok {
            continue;
        }
        if matches!(kind, "command" | "test") {
            let explicitly_failed = results
                .iter()
                .any(|r| r["criterionId"].as_str() == Some(cid) && r["passed"] == false);
            if (advisory_review && !explicitly_failed)
                || crate::acceptance::criterion_verified_by_independent_report(
                    plan, cid, known_refs,
                )
            {
                continue;
            }
        }
        return false;
    }
    true
}

pub(crate) fn completed_leaf_results(tasks: &[Value], out: &mut Vec<String>) {
    for task in tasks {
        if let Some(sub) = task["subtasks"].as_array().filter(|a| !a.is_empty()) {
            completed_leaf_results(sub, out);
        } else if task["status"].as_str() == Some("completed")
            && let Some(res) = task["result"]
                .as_str()
                .map(str::trim)
                .filter(|s| !s.is_empty())
        {
            out.push(res.to_owned());
        }
    }
}

pub(crate) fn visible_worker_result(message: &Value) -> String {
    if let Some(segments) = message["segments"].as_array() {
        for seg in segments.iter().rev() {
            if seg["type"].as_str() == Some("text")
                && let Some(content) = seg["content"]
                    .as_str()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
            {
                return content.to_owned();
            }
        }
        if !segments.is_empty() {
            return String::new();
        }
    }
    message["content"]
        .as_str()
        .map(str::trim)
        .unwrap_or("")
        .to_owned()
}

fn authorizes_objective_auto_accept(raw: &str) -> bool {
    use regex::Regex;
    use std::sync::OnceLock;
    static STRIP_RE: OnceLock<Regex> = OnceLock::new();
    static DENY_RE: OnceLock<Regex> = OnceLock::new();
    static ALLOW_RE: OnceLock<Regex> = OnceLock::new();

    let strip_re = STRIP_RE.get_or_init(|| {
        Regex::new(r#"(?m)```[\s\S]*?```|`[^`]*`|^[ \t]*>.*$|“[^”]*”|「[^」]*」|"[^"\n]*""#)
            .expect("valid strip regex")
    });
    let clean = strip_re.replace_all(raw, "");
    let deny_re = DENY_RE.get_or_init(|| {
        Regex::new(r"(?i)(?:不要|别|不能|\bnot\b|don['’]?t|cannot|won['’]?t)")
            .expect("valid deny regex")
    });
    if deny_re.is_match(&clean) {
        return false;
    }
    let allow_re = ALLOW_RE.get_or_init(|| {
        Regex::new(r"(?i)(?:允许|同意|可以|开启|启用).{0,12}自动签收|automatically accept|allow.{0,12}auto.{0,5}accept").expect("valid allow regex")
    });
    allow_re.is_match(&clean)
}

struct WorkerFailure<'a> {
    preparation: Option<peer_protocol::projection::FailureFacts>,
    code: &'a str,
    detail: &'a str,
    diagnostic: Option<&'a peer_protocol::project_matter::MatterRunFailure>,
}

impl SessionSupervisor {
    pub fn set_roster_listener(&self, f: RosterListener) {
        let _ = self.roster_listener.set(f);
    }
    pub fn notify_roster(&self, receipt: &Value) {
        if receipt["changed"] == true
            && receipt["replayed"] == false
            && let Some(f) = self.roster_listener.get()
        {
            f(
                json!({"workspaceIds":[receipt["workspaceId"]],"changeKind":"subagent_roster","registrationId":receipt["registrationId"],"rosterRevision":receipt["rosterRevision"],"operationId":receipt["operationId"],"rosterReceipt":receipt}),
            )
        }
    }

    fn objective_acceptance_policy(&self, workspace_id: &str, objective_id: &str) -> &'static str {
        let Ok(Some(item)) = ObjectiveStore::new(&self.data_home).get(workspace_id, objective_id)
        else {
            return "confirm";
        };
        if item.status != "active" || item.auto_accept != Some(true) {
            return "confirm";
        }
        let Some(anchor_id) = item.auto_accept_approved_by.as_deref() else {
            return "confirm";
        };
        let parent_msgs = crate::read_full_conversation_messages(
            &self.conversations,
            &item.project_agent_conversation_id,
        )
        .unwrap_or_default();
        let authorized = parent_msgs.iter().any(|row| {
            row["id"].as_str() == Some(anchor_id)
                && row["role"].as_str() == Some("user")
                && row["kind"].as_str() == Some("user_input")
                && row["content"]
                    .as_str()
                    .is_some_and(authorizes_objective_auto_accept)
        });
        if authorized { "auto" } else { "confirm" }
    }

    /// Reads the combined user message text for one or more anchor message IDs
    /// in a parent project-agent conversation.
    fn registered_bot_parent(
        &self,
        workspace: &str,
    ) -> Result<Option<(String, String)>, ProjectError> {
        let Some(profile) = self.profiles.read_strict(workspace)? else {
            return Ok(None);
        };
        let Some(bot) = profile.registration_id.as_deref() else {
            return Ok(None);
        };
        if !profile.is_active() {
            return Err(ProjectError::code("BOT_NOT_BOUND"));
        }
        let logical = peer_store::matter::MatterStore::new(&self.data_home)
            .read(workspace, |r| {
                r.ok_or(peer_store::matter::MatterStoreError::NotFound)?
                    .registered_logical(bot)
            })
            .map_err(|_| ProjectError::code("BOT_NOT_BOUND"))?;
        Ok(Some((bot.to_owned(), logical)))
    }

    pub(crate) fn anchor_text_for_ids(
        &self,
        workspace: &str,
        parent_conv_id: &str,
        anchor_ids: &[String],
    ) -> String {
        if parent_conv_id.is_empty() || anchor_ids.is_empty() {
            return String::new();
        }
        match self.registered_bot_parent(workspace) {
            Ok(Some((bot, l))) if l == parent_conv_id => {
                let Ok(k) = peer_store::matter::v10::MatterKernelV10::open_live(&self.data_home)
                else {
                    return String::new();
                };
                let Ok(snapshot) = k.interaction_snapshot(workspace, &bot, &l, None) else {
                    return String::new();
                };
                return anchor_ids
                    .iter()
                    .filter_map(|id| snapshot.message(id).ok())
                    .filter_map(|row| crate::vnext::conversation::message(workspace, row))
                    .filter_map(|m| m["content"].as_str().map(str::to_owned))
                    .collect::<Vec<_>>()
                    .join("\n");
            }
            Err(_) => return String::new(),
            _ => {}
        }
        let Ok(msgs) = crate::read_full_conversation_messages(&self.conversations, parent_conv_id)
        else {
            return String::new();
        };
        let wanted: HashSet<&str> = anchor_ids
            .iter()
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
            .collect();
        msgs.into_iter()
            .filter(|m| m["id"].as_str().is_some_and(|id| wanted.contains(id)))
            .filter_map(|m| m["content"].as_str().map(str::to_owned))
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn resolve_plan_anchor_text(
        &self,
        plan: &Value,
        parent_anchors: Option<&mut HashMap<String, HashMap<String, String>>>,
    ) -> String {
        let origin = &plan["delegationOrigin"];
        let parent_conv_id = origin["parentConversationId"].as_str().unwrap_or("");
        if parent_conv_id.is_empty() {
            return String::new();
        }
        let mut ids: Vec<String> = origin["anchorMessageIds"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .collect();
        if ids.is_empty()
            && let Some(single) = origin["anchorMessageId"]
                .as_str()
                .map(str::trim)
                .filter(|s| !s.is_empty())
        {
            ids.push(single.to_owned());
        }
        if ids.is_empty() {
            return String::new();
        }
        let workspace = origin["workspaceId"].as_str().unwrap_or("");
        if !matches!(self.registered_bot_parent(workspace), Ok(None)) {
            return self.anchor_text_for_ids(workspace, parent_conv_id, &ids);
        }
        if let Some(cache) = parent_anchors {
            let map = cache.entry(parent_conv_id.to_owned()).or_insert_with(|| {
                crate::read_full_conversation_messages(&self.conversations, parent_conv_id)
                    .ok()
                    .map(|msgs| {
                        msgs.into_iter()
                            .filter_map(|m| {
                                Some((
                                    m["id"].as_str()?.to_owned(),
                                    m["content"].as_str()?.to_owned(),
                                ))
                            })
                            .collect()
                    })
                    .unwrap_or_default()
            });
            ids.iter()
                .filter_map(|id| map.get(id).cloned())
                .collect::<Vec<_>>()
                .join("\n")
        } else {
            self.anchor_text_for_ids(workspace, parent_conv_id, &ids)
        }
    }

    #[allow(dead_code)]
    pub(crate) fn compute_human_gate(&self, plan: &Value, summary: &WorkSessionSummary) -> bool {
        let mut parent_anchors = HashMap::new();
        self.compute_human_gate_with_cache(plan, summary, &mut parent_anchors)
    }

    pub(crate) fn compute_human_gate_with_cache(
        &self,
        plan: &Value,
        summary: &WorkSessionSummary,
        parent_anchors: &mut HashMap<String, HashMap<String, String>>,
    ) -> bool {
        if crate::matter::is_matter_owned_plan(plan) {
            return false;
        }
        if plan["status"].as_str() != Some("completed") {
            return false;
        }
        if plan["runner"]["enabled"].as_bool() == Some(true)
            && plan["runner"]["status"].as_str() != Some("completed")
        {
            return false;
        }
        let origin = &plan["delegationOrigin"];
        if origin["phase"].as_str() == Some("verifying")
            || origin["independentVerifier"].as_str() == Some("failed")
            || plan["verificationReport"]["passed"].as_bool() == Some(false)
        {
            return false;
        }
        let evidence = self.indexed_evidence_refs_for_plan(plan);
        if !close_gate_passed_for_list(plan, &evidence) {
            return false;
        }
        let ws_id = summary.workspace_id.as_str();
        let policy = if let Some(oid) = origin["objectiveId"].as_str().filter(|s| !s.is_empty()) {
            self.objective_acceptance_policy(ws_id, oid)
        } else if self
            .profiles
            .read(ws_id)
            .is_some_and(|p| p.acceptance_policy_str() == "confirm")
        {
            "confirm"
        } else {
            "auto"
        };

        let independent_verifier = origin["independentVerifier"]
            .as_str()
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let verification_below_floor = !matches!(
            independent_verifier.as_deref(),
            Some("passed" | "not_required")
        );
        let manual_pending = plan["successCriteria"]
            .as_array()
            .into_iter()
            .flatten()
            .any(|c| {
                let Some(cid) = c["id"].as_str().map(str::trim).filter(|s| !s.is_empty()) else {
                    return false;
                };
                c["kind"].as_str() == Some("manual") && !is_manual_criterion_approved(plan, cid)
            });

        let anchor_text = self.resolve_plan_anchor_text(plan, Some(parent_anchors));

        let decision = decide_session_acceptance(
            &AcceptanceFacts {
                plan,
                session_id: &summary.session_id,
                evidence_index: &evidence,
                host_authority: HostAuthorityFacts {
                    independent_verifier,
                    verifier_model: origin["verifierModel"].as_str().map(str::to_owned),
                    same_family_as_worker: origin["sameFamilyAsWorker"].as_bool(),
                },
                policy,
                reported: false,
                read_only: summary.read_only,
                changed_files: self.session_changed_files(plan),
                manual_criteria_pending: manual_pending,
                external_side_effects: false,
                irreversible: false,
                out_of_scope_write: false,
                anchor_text: &anchor_text,
                verification_below_floor,
            },
            false,
        );
        decision.mode == "confirm"
    }

    fn compute_completion_review_required(
        &self,
        plan: &Value,
        summary: &WorkSessionSummary,
    ) -> bool {
        if crate::matter::is_matter_owned_plan(plan) {
            return false;
        }
        if matches!(
            plan["delegationOrigin"]["phase"].as_str(),
            Some("paused" | "superseded" | "queued" | "awaiting_approval")
        ) || matches!(plan["status"].as_str(), Some("failed" | "cancelled"))
            || plan["runner"]["status"].as_str() != Some("blocked")
            || plan["runner"]["blockedReason"].as_str() != Some("manual_dod_confirmation_required")
        {
            return false;
        }
        let manual_ids: Vec<&str> = plan["successCriteria"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|c| c["kind"].as_str() == Some("manual"))
            .filter_map(|c| c["id"].as_str().map(str::trim).filter(|s| !s.is_empty()))
            .collect();
        if manual_ids.is_empty() {
            return false;
        }
        let child_msgs = if !summary.conversation_id.is_empty() {
            crate::read_full_conversation_messages(&self.conversations, &summary.conversation_id)
                .unwrap_or_default()
        } else {
            Vec::new()
        };
        let report_summary = child_msgs
            .iter()
            .rev()
            .find_map(|m| {
                if m["role"].as_str() == Some("assistant") && m["_compaction"].is_null() {
                    let v = visible_worker_result(m);
                    if !v.is_empty() {
                        return Some(v);
                    }
                }
                None
            })
            .unwrap_or_else(|| {
                let mut findings = Vec::new();
                if let Some(tasks) = plan["tasks"].as_array() {
                    completed_leaf_results(tasks, &mut findings);
                }
                findings.join("\n\n")
            });
        if report_summary.trim().is_empty() {
            return false;
        }
        let confirmations = plan["manualConfirmations"]
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        let non_approved: Vec<Value> = confirmations
            .iter()
            .filter(|row| row["decision"].as_str() != Some("approve"))
            .cloned()
            .collect();
        let review_token = sha256_json(&json!([
            plan["planId"],
            plan["successCriteria"],
            plan["criterionResults"],
            plan["tasks"],
            report_summary,
            non_approved,
        ]));
        let expected_conf_id = format!("completion-review:{review_token}");
        let all_criteria_approved = manual_ids.iter().all(|cid| {
            confirmations
                .iter()
                .rev()
                .find(|row| {
                    row["criterionIds"]
                        .as_array()
                        .is_some_and(|arr| arr.iter().any(|v| v.as_str() == Some(*cid)))
                })
                .and_then(|row| row["decision"].as_str())
                == Some("approve")
        });
        let token_confirmed = confirmations.iter().any(|row| {
            row["confirmationId"].as_str() == Some(expected_conf_id.as_str())
                && row["decision"].as_str() == Some("approve")
        });
        !(all_criteria_approved && token_confirmed)
    }

    fn to_bot_list_session(
        &self,
        summary: WorkSessionSummary,
        dependencies: &SessionDependencies<'_>,
        parent_anchors: &mut HashMap<String, HashMap<String, String>>,
        coord_cache: &mut HashMap<String, Option<crate::obligation::CoordinationBuckets>>,
    ) -> BotListSession {
        let mut result_confirmation_required = None;
        let mut completion_review_required = false;
        let mut queue_reason = None;
        let mut follow_up = None;
        let mut phase_label = None;
        let mut started_at = None;
        let mut ended_at = None;
        let mut resolved_status = summary.status.clone();
        let anchor_message_id = summary.anchor_message_ids.first().cloned();
        let plan_id = (!summary.plan_id.is_empty()).then(|| summary.plan_id.clone());

        let buckets = coord_cache
            .entry(summary.workspace_id.clone())
            .or_insert_with(|| {
                crate::session_projection::load_workspace_session_coordination(
                    &self.data_home,
                    &summary.workspace_id,
                )
            })
            .as_ref();

        let plan = self
            .read_settled_plan_projection(&summary)
            .or_else(|| self.read_projection_plan(&summary.plan_id).ok());
        let matter_owner = self.project_matter_owner(&summary, plan.as_deref());
        let matter_owned = matter_owner.is_some()
            || summary.matter_id.is_some()
            || plan
                .as_deref()
                .is_some_and(crate::matter::is_matter_owned_plan);
        if let Some(plan) = plan.as_ref() {
            started_at = plan["sessionExecution"]["startedAt"]
                .as_str()
                .map(str::to_owned);
            ended_at = plan["sessionExecution"]["endedAt"]
                .as_str()
                .map(str::to_owned);
            let (lc, human_gate) = crate::session_projection::compute_bot_list_session_lifecycle(
                self,
                plan,
                &summary,
                buckets,
                parent_anchors,
            );
            resolved_status = lc.status.clone();
            phase_label = (!lc.status_label.is_empty()).then_some(lc.status_label);
            follow_up = Some(lc.follow_up);
            if resolved_status == "result_ready" && !summary.accepted {
                result_confirmation_required = Some(!matter_owned && human_gate);
            } else if resolved_status == "waiting_user" {
                if summary.phase == "queued" {
                    queue_reason = dependencies.queue_reason(plan, &summary.workspace_id);
                }
                completion_review_required =
                    !matter_owned && self.compute_completion_review_required(plan, &summary);
            }
        } else if summary.status == "result_ready" && !summary.accepted {
            result_confirmation_required = Some(!matter_owned);
        }

        BotListSession {
            matter_owner,
            session_id: summary.session_id,
            title: summary.title,
            status: resolved_status,
            updated_at: Some(summary.updated_at),
            started_at,
            ended_at,
            result_confirmation_required,
            completion_review_required,
            conversation_id: (!summary.conversation_id.is_empty())
                .then_some(summary.conversation_id),
            queue_reason,
            follow_up,
            phase_label,
            anchor_message_id,
            plan_id,
        }
    }

    pub(crate) fn project_matter_owner(
        &self,
        summary: &WorkSessionSummary,
        plan: Option<&Value>,
    ) -> Option<peer_protocol::project_matter::MatterOwner> {
        let epoch = summary.follow_up_epoch.unwrap_or_default();
        crate::matter::MatterService::new(&self.data_home)
            .session_owner(&summary.workspace_id, &summary.session_id, epoch)
            .ok()
            .flatten()
            .or_else(|| {
                Some(peer_protocol::project_matter::MatterOwner {
                    matter_id: plan?["delegationOrigin"]["matterId"].as_str()?.to_owned(),
                    matter_number: None,
                    follow_up_epoch: epoch,
                    run_available: false,
                })
            })
    }

    pub fn new(data_home: impl AsRef<Path>, concurrency: Option<usize>) -> Self {
        Self::new_for_surface(data_home, HostSurface::Tui, concurrency)
    }

    pub(crate) fn data_home(&self) -> &Path {
        &self.data_home
    }

    pub fn new_for_surface(
        data_home: impl AsRef<Path>,
        surface: HostSurface,
        concurrency: Option<usize>,
    ) -> Self {
        let home = data_home.as_ref().to_path_buf();
        Self {
            surface,
            roster_listener: Default::default(),
            goal_plans_dir: home.join("goal-plans"),
            conversations: ConversationStore::new(&home),
            approvals: ApprovalStore::new(&home),
            profiles: BotProfileStore::new(&home),
            inbox: ProjectInbox::new(&home),
            scheduler: ExecutionScheduler::new(&home, concurrency),
            worktrees: GoalWorktreeAdapter::new(&home, None),
            path_leases: crate::matter::path_lease::PathLeaseManager::for_home(&home),
            data_home: home,
            plan_cache: Mutex::new(PlanIndexCache::default()),
            empty_queues: Mutex::default(),
            transitions: Arc::new(Mutex::new(())),
            worker_episodes: Mutex::default(),
            cleanup_previews: Mutex::default(),
            parent_coordination: None,
            verifying_sessions: Mutex::new(HashMap::new()),
            interactive_bridge: RwLock::new(None),
            interactive_enabled_override: RwLock::new(None),
        }
    }

    #[cfg(test)]
    pub(crate) fn path_leases(&self) -> &Arc<crate::matter::path_lease::PathLeaseManager> {
        &self.path_leases
    }

    pub(crate) fn release_path_lease(&self, run_id: &str) {
        self.path_leases.release_run(run_id);
    }

    pub(super) fn is_managed_bot_workspace(&self, workspace_id: &str, path: Option<&Path>) -> bool {
        if self
            .profiles
            .read_strict(workspace_id)
            .ok()
            .flatten()
            .is_some_and(|profile| profile.managed)
        {
            return true;
        }
        if let (Ok(home), Some(candidate)) = (
            self.data_home.canonicalize(),
            path.and_then(|p| p.canonicalize().ok()),
        ) {
            return candidate.starts_with(home.join("projects/managed"));
        }
        false
    }

    pub fn surface(&self) -> HostSurface {
        self.surface
    }

    pub fn surface_str(&self) -> &'static str {
        match self.surface {
            HostSurface::Desktop => "desktop",
            HostSurface::Tui => "tui",
        }
    }

    pub fn set_interactive_bridge(&self, bridge: Option<Arc<dyn InteractiveContentBridge>>) {
        if let Ok(mut guard) = self.interactive_bridge.write() {
            *guard = bridge;
        }
    }

    pub fn interactive_bridge(&self) -> Option<Arc<dyn InteractiveContentBridge>> {
        self.interactive_bridge.read().ok().and_then(|g| g.clone())
    }

    pub fn set_interactive_enabled_override(&self, enabled: Option<bool>) {
        if let Ok(mut guard) = self.interactive_enabled_override.write() {
            *guard = enabled;
        }
    }

    pub fn is_interactive_results_enabled(&self) -> bool {
        if let Ok(guard) = self.interactive_enabled_override.read()
            && let Some(explicit) = *guard
        {
            return explicit;
        }
        is_interactive_results_enabled_in_settings(&self.data_home)
    }

    /// True iff this host can both validate/publish interactive results for workers
    /// and inspect/evaluate them for verifiers (Desktop surface + bridge + setting on).
    pub fn is_interactive_publishing_available(&self) -> bool {
        self.surface == HostSurface::Desktop
            && self.interactive_bridge().is_some()
            && self.is_interactive_results_enabled()
    }

    pub(crate) fn check_delegation_capabilities(
        &self,
        read_only: bool,
        required: &[String],
    ) -> Result<(), ProjectError> {
        let mut needs_publish = false;
        let mut needs_inspect = false;
        for raw in required {
            let cap = raw.trim().to_ascii_lowercase();
            if cap.is_empty() {
                continue;
            }
            if crate::verifier::is_excluded_capability(&cap) {
                return Err(ProjectError::new(
                    "capability_not_available",
                    format!("Delegated worker cannot be granted excluded capability `{raw}`"),
                ));
            }
            if cap == INTERACTIVE_PUBLISH_CAPABILITY || cap == INTERACTIVE_PUBLISH_TOOL {
                needs_publish = true;
                continue;
            }
            if cap == INTERACTIVE_INSPECT_CAPABILITY || cap == INTERACTIVE_INSPECT_TOOL {
                needs_inspect = true;
                continue;
            }
            if read_only
                && crate::verifier::expand_requested_capabilities(&cap)
                    .iter()
                    .any(|id| matches!(*id, "local.file.write" | "local.file.trash"))
            {
                return Err(ProjectError::new(
                    "capability_not_available",
                    format!(
                        "Read-only delegated worker cannot be granted `{raw}`; set readOnly=false if project writes are required"
                    ),
                ));
            }
        }
        if needs_publish && !self.is_interactive_publishing_available() {
            let detail = if self.surface != HostSurface::Desktop
                || self.interactive_bridge().is_none()
            {
                format!(
                    "`{INTERACTIVE_PUBLISH_CAPABILITY}` requires the Desktop host with interactive results support (current host surface: {})",
                    self.surface_str()
                )
            } else {
                format!(
                    "`{INTERACTIVE_PUBLISH_CAPABILITY}` is disabled because `projectAgent.interactiveResults` is turned off in Settings -> General"
                )
            };
            return Err(ProjectError::new("capability_not_available", detail));
        }
        if needs_inspect && !self.is_interactive_publishing_available() {
            let detail = if self.surface != HostSurface::Desktop
                || self.interactive_bridge().is_none()
            {
                format!(
                    "`{INTERACTIVE_INSPECT_CAPABILITY}` requires the Desktop host with interactive results support (current host surface: {})",
                    self.surface_str()
                )
            } else {
                format!(
                    "`{INTERACTIVE_INSPECT_CAPABILITY}` is disabled because `projectAgent.interactiveResults` is turned off in Settings -> General"
                )
            };
            return Err(ProjectError::new("capability_not_available", detail));
        }
        Ok(())
    }

    pub fn scheduler(&self) -> &ExecutionScheduler {
        &self.scheduler
    }

    fn plan_file(&self, plan_id: &str) -> PathBuf {
        self.goal_plans_dir.join(format!("{plan_id}.json"))
    }

    fn index_file(&self) -> PathBuf {
        self.goal_plans_dir.join("index.jsonl")
    }

    pub fn read_plan(&self, plan_id: &str) -> Result<Value, ProjectError> {
        Self::load_current_plan(&self.data_home, plan_id, &self.plan_file(plan_id))
    }

    fn load_current_plan(home: &Path, plan_id: &str, path: &Path) -> Result<Value, ProjectError> {
        if plan_id.starts_with("plan-matter-") {
            return checkpoint::worker_projection(home, plan_id);
        }
        let raw = fs::read_to_string(path).map_err(|_| ProjectError::code("NOT_FOUND"))?;
        let plan: Value =
            serde_json::from_str(&raw).map_err(|_| ProjectError::code("GOAL_SOURCE_INVALID"))?;
        if !plan["delegationOrigin"]["matterId"].is_null() {
            return Err(ProjectError::code("UPGRADE_REQUIRED"));
        }
        Ok(plan)
    }

    pub fn save_plan_json(&self, plan: &Value) -> Result<(), ProjectError> {
        let _transition = self.transition_lock()?;
        self.write_plan(plan)
    }

    fn write_plan(&self, plan: &Value) -> Result<(), ProjectError> {
        if plan["delegationOrigin"]["matterId"].is_string()
            || plan["planId"]
                .as_str()
                .is_some_and(|id| id.starts_with("plan-matter-"))
        {
            return self.write_checkpoint(plan);
        }
        let plan_id = plan["planId"]
            .as_str()
            .filter(|s| !s.is_empty())
            .ok_or_else(|| ProjectError::code("INVALID_PLAN"))?;
        fs::create_dir_all(&self.goal_plans_dir)
            .map_err(|e| ProjectError::new("IO_ERROR", e.to_string()))?;
        let index_path = self.index_file();
        let _lock = DirectoryLock::acquire(&index_path, LOCK_TIMEOUT, None)?;
        // Preserve the plan publisher's I/O error contract and avoid changing
        // the plan body when the index cannot be published at this location.
        match fs::symlink_metadata(&index_path) {
            Ok(meta) if !meta.is_file() => {
                return Err(ProjectError::new(
                    "IO_ERROR",
                    format!(
                        "cannot rename to {}: expected a regular file",
                        index_path.display()
                    ),
                ));
            }
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
                return Err(ProjectError::new(
                    "IO_ERROR",
                    format!("inspect {}: {error}", index_path.display()),
                ));
            }
            _ => {}
        }
        let mut timed_plan;
        let plan = if plan["delegationOrigin"].is_object() {
            let previous = self.read_plan(plan_id).unwrap_or(Value::Null);
            let times = session_execution_times(plan, &previous, &now_iso());
            let has_times = times.as_object().is_some_and(|fields| !fields.is_empty());
            let erased = &previous["delegationOrigin"]["coordinationErasureGeneration"];
            if has_times || erased.is_string() {
                timed_plan = plan.clone();
                if has_times {
                    timed_plan["sessionExecution"] = times;
                }
                if erased.is_string() {
                    let origin = &mut timed_plan["delegationOrigin"];
                    if !origin["coordinationErasureGeneration"].is_string() {
                        origin["coordinationErasureGeneration"] = erased.clone();
                    }
                    if origin["agentWaitQuestion"].is_string() {
                        origin["agentWaitQuestion"] =
                            json!(peer_runtime::parent_coordination::erasure::ERASED_BODY);
                    }
                }
                &timed_plan
            } else {
                plan
            }
        } else {
            plan
        };
        let body = serde_json::to_string_pretty(plan)
            .map_err(|e| ProjectError::new("SERIALIZE_ERROR", e.to_string()))?;
        atomic_write(&self.plan_file(plan_id), format!("{body}\n").as_bytes())?;

        let index_row = json!({
            "planId": plan_id,
            "conversationId": plan["conversationId"],
            "title": plan["title"],
            "status": plan["status"],
            "createdAt": plan["createdAt"],
            "updatedAt": plan["updatedAt"],
        });
        peer_store::GoalStore::new(&self.data_home).publish_index_entry(&index_row, &_lock)?;
        if let Ok(mut cache) = self.plan_cache.lock() {
            cache.index_stamp = None;
            cache.entries.remove(plan_id);
        }
        Ok(())
    }

    pub(crate) fn all_delegated_summaries(&self) -> Vec<WorkSessionSummary> {
        let mut all = self.classic_summaries();
        all.retain(|s| s.matter_id.is_none());
        all.extend(self.worker_summaries());
        all
    }
    pub(crate) fn has_classic_session(
        &self,
        workspace: &str,
        matches: impl Fn(&WorkSessionSummary) -> bool,
    ) -> bool {
        self.classic_summaries()
            .iter()
            .any(|s| s.workspace_id == workspace && s.matter_id.is_none() && matches(s))
    }

    fn classic_summaries(&self) -> Vec<WorkSessionSummary> {
        let Some(cur_index_stamp) = peer_store::SourceRevision::read(&self.index_file())
            .ok()
            .filter(|s| !s.is_missing())
        else {
            if let Ok(mut cache) = self.plan_cache.lock() {
                cache.index_stamp = None;
                cache.index_rows.clear();
                cache.entries.clear();
            }
            return Vec::new();
        };

        let mut cache = match self.plan_cache.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };

        let index_changed = cache.index_stamp.as_ref() != Some(&cur_index_stamp);
        if index_changed {
            let Ok(raw_index) = peer_store::GoalStore::new(&self.data_home).index_entries() else {
                return Vec::new();
            };
            let mut seen = HashSet::new();
            let mut next_rows = Vec::new();
            for value in raw_index {
                if let Ok(row) = serde_json::from_value::<PlanIndexMetaRow>(value)
                    && let Some(pid) = row.plan_id.clone().filter(|s| !s.is_empty())
                    && seen.insert(pid)
                {
                    next_rows.push(row);
                }
            }
            cache.index_rows = next_rows;
            cache.index_stamp = Some(cur_index_stamp);
            if cache.entries.len() > cache.index_rows.len() + 256 {
                let live: HashSet<String> = cache
                    .index_rows
                    .iter()
                    .filter_map(|r| r.plan_id.clone())
                    .collect();
                cache.entries.retain(|pid, _| live.contains(pid));
            }
        }

        let rows_to_check: Vec<PlanIndexMetaRow> = if index_changed {
            cache.index_rows.clone()
        } else {
            cache
                .index_rows
                .iter()
                .filter(|row| {
                    row.plan_id
                        .as_deref()
                        .is_some_and(|pid| cache.entries.get(pid).is_none_or(|(_, v)| v.is_some()))
                })
                .cloned()
                .collect()
        };

        let mut raw_buf = Vec::new();
        for row in &rows_to_check {
            let Some(pid) = row.plan_id.as_deref().filter(|s| !s.is_empty()) else {
                continue;
            };
            let path = self.plan_file(pid);
            let Some(stamp) = file_stamp(&path) else {
                cache.entries.remove(pid);
                continue;
            };
            if cache
                .entries
                .get(pid)
                .is_some_and(|(prev_stamp, _)| *prev_stamp == stamp)
            {
                continue;
            }
            let Ok(mut file) = File::open(&path) else {
                cache.entries.remove(pid);
                continue;
            };
            if stamp.0 > LARGE_PLAN_THRESHOLD
                && let Some(summary) = extract_large_plan_summary(&mut file, stamp.0, pid, row)
            {
                cache.entries.insert(pid.to_owned(), (stamp, Some(summary)));
                continue;
            }
            if stamp.0 > LARGE_PLAN_THRESHOLD {
                let summary = crate::bot_search::read_plan_projection::<PlanSummaryDoc>(&path)
                    .ok()
                    .and_then(|doc| summarize_doc(&doc));
                cache.entries.insert(pid.to_owned(), (stamp, summary));
                continue;
            }
            if file.seek(SeekFrom::Start(0)).is_err() {
                continue;
            }
            raw_buf.clear();
            if file.read_to_end(&mut raw_buf).is_err() {
                continue;
            }
            if !contains_bytes(&raw_buf, DELEGATION_MARKER) {
                cache.entries.insert(pid.to_owned(), (stamp, None));
                continue;
            }
            let summary = serde_json::from_slice::<PlanSummaryDoc>(&raw_buf)
                .ok()
                .and_then(|doc| summarize_doc(&doc));
            cache.entries.insert(pid.to_owned(), (stamp, summary));
        }

        cache
            .index_rows
            .iter()
            .filter_map(|row| {
                let pid = row.plan_id.as_deref()?;
                cache
                    .entries
                    .get(pid)
                    .and_then(|(_, summary)| summary.clone())
            })
            .collect()
    }

    /// The projection cache is stamped by the catalog and plan directory.
    /// Canonical writes publish both by replacement. Direct command lookups
    /// continue through the supervisor's existing fresh reads.
    pub fn projected_delegated_summaries(&self) -> Arc<Vec<WorkSessionSummary>> {
        let mut all = self.projected_classic_summaries();
        let workers = self.worker_summaries();
        if !workers.is_empty() || all.iter().any(|s| s.matter_id.is_some()) {
            Arc::make_mut(&mut all).retain(|s| s.matter_id.is_none());
            Arc::make_mut(&mut all).extend(workers);
        }
        all
    }
    pub(crate) fn has_queued_worker(&self, workspace: &str) -> bool {
        if self
            .projected_classic_summaries()
            .iter()
            .any(|s| s.workspace_id == workspace && (s.status == "queued" || s.phase == "queued"))
        {
            return true;
        }
        let store = checkpoint::worker_store(&self.data_home);
        // Coalesce the pump and promotion probes, never a grant or a positive
        // scheduling decision. Any database, WAL or registration change invalidates it.
        let stamp = || {
            let profile = fs::symlink_metadata(self.profiles.profile_file(workspace)).ok()?;
            Some(format!(
                "{}:{}",
                store.observation_stamp()?,
                peer_store::file_stat_token(&profile)
            ))
        };
        let before = stamp();
        if let Some(key) = before.as_ref()
            && self.empty_queues.lock().is_ok_and(|entries| {
                entries.get(workspace).is_some_and(|(stamp, at)| {
                    stamp == key && at.elapsed() < std::time::Duration::from_millis(500)
                })
            })
        {
            return false;
        }
        if store.has_queued_worker(workspace).unwrap_or(true) {
            return true;
        }
        if let Some(key) = before
            && stamp().as_ref() == Some(&key)
            && let Ok(mut entries) = self.empty_queues.lock()
        {
            if entries.len() >= 512 {
                entries.clear()
            }
            entries.insert(workspace.into(), (key, std::time::Instant::now()));
        }
        false
    }

    pub fn workspace_presence_sessions(&self, workspace: &str) -> Vec<WorkSessionSummary> {
        let mut rows: Vec<_> = self
            .projected_classic_summaries()
            .iter()
            .filter(|s| s.workspace_id == workspace && s.matter_id.is_none())
            .cloned()
            .collect();
        rows.extend(
            checkpoint::worker_store(&self.data_home)
                .worker_presence(workspace)
                .unwrap_or_default()
                .into_iter()
                .map(|row| {
                    let phase = match row.state.as_deref() {
                        Some("settled") if row.outcome.as_deref() == Some("completed") => {
                            "completed"
                        }
                        Some("settled") => row.outcome.as_deref().unwrap_or("cancelled"),
                        Some("effect_unknown") => "awaiting_outcome",
                        Some(_) => row.phase.as_deref().unwrap_or("queued"),
                        None => &row.preparation,
                    };
                    let plan_status = match phase {
                        "blocked" | "awaiting_outcome" => "paused",
                        "approved" | "queued" => "accepted",
                        "running" => "executing",
                        "result_ready" | "accepted" => "completed",
                        p => p,
                    };
                    let runner =
                        if matches!(row.state.as_deref(), Some("settled" | "effect_unknown")) {
                            Some(plan_status)
                        } else {
                            row.runner.as_deref()
                        };
                    let accepted = row.accepted_at.is_some();
                    let phase = if accepted { "accepted" } else { phase };
                    let status = derive_status_fields(
                        plan_status,
                        accepted,
                        row.superseded,
                        Some(phase),
                        row.agent_wait,
                        None,
                        None,
                        runner,
                        row.reason.as_deref(),
                        row.waiting,
                    );
                    WorkSessionSummary {
                        phase: normalize_summary_phase(&status, Some(phase)),
                        status,
                        accepted,
                        result_accepted_at: row.accepted_at,
                        workspace_id: workspace.into(),
                        plan_id: row.plan,
                        session_id: row.session,
                        follow_up_epoch: Some(row.epoch),
                        matter_id: Some(row.matter),
                        ..Default::default()
                    }
                }),
        );
        rows
    }

    fn projected_classic_summaries(&self) -> Arc<Vec<WorkSessionSummary>> {
        type CatalogEntry = (
            PathBuf,
            Arc<Mutex<Option<(String, Arc<Vec<WorkSessionSummary>>)>>>,
        );
        static CACHE: OnceLock<Mutex<VecDeque<CatalogEntry>>> = OnceLock::new();
        let cache = CACHE.get_or_init(Mutex::default);
        let slot = {
            let mut entries = cache.lock().unwrap_or_else(|e| e.into_inner());
            let entry = entries
                .iter()
                .position(|(p, _)| p == &self.goal_plans_dir)
                .and_then(|index| entries.remove(index))
                .unwrap_or_else(|| (self.goal_plans_dir.clone(), Arc::new(Mutex::new(None))));
            let slot = Arc::clone(&entry.1);
            entries.push_front(entry);
            entries.truncate(4);
            slot
        };
        let stamp = || {
            let directory = fs::symlink_metadata(&self.goal_plans_dir).ok()?;
            let index = fs::symlink_metadata(self.index_file()).ok()?;
            if !directory.is_dir() || !index.is_file() {
                return None;
            }
            Some(format!(
                "{}:{}",
                peer_store::file_stat_token(&directory),
                format_args!(
                    "{:?}",
                    peer_store::SourceRevision::read(&self.index_file()).ok()?
                )
            ))
        };
        let mut slot = slot.lock().unwrap_or_else(|e| e.into_inner());
        let before = stamp();
        if let Some((version, summaries)) = slot.as_ref()
            && before.as_ref() == Some(version)
        {
            return Arc::clone(summaries);
        }
        let summaries = Arc::new(self.classic_summaries());
        if let Some(before) = before.filter(|v| stamp().as_ref() == Some(v))
            && summaries.len() <= 4096
        {
            *slot = Some((before, Arc::clone(&summaries)));
        }
        summaries
    }

    pub(crate) fn read_projection_plan(&self, plan_id: &str) -> Result<Arc<Value>, ProjectError> {
        self.read_cached_plan(plan_id, false)
    }

    fn read_cached_plan(
        &self,
        plan_id: &str,
        lifecycle_only: bool,
    ) -> Result<Arc<Value>, ProjectError> {
        if plan_id.starts_with("plan-matter-") {
            return checkpoint::worker_projection(&self.data_home, plan_id).map(Arc::new);
        }
        type PlanEntry = (PathBuf, String, bool, u64, Arc<Value>);
        static CACHE: OnceLock<Mutex<VecDeque<PlanEntry>>> = OnceLock::new();
        let cache = CACHE.get_or_init(Mutex::default);
        let path = self.plan_file(plan_id);
        let meta = fs::symlink_metadata(&path).map_err(|_| ProjectError::code("NOT_FOUND"))?;
        if !lifecycle_only && (!meta.is_file() || meta.len() > LARGE_PLAN_THRESHOLD) {
            return self.read_plan(plan_id).map(Arc::new);
        }
        let stamp = peer_store::file_stat_token(&meta);
        {
            let mut entries = cache.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(index) = entries.iter().position(|(p, v, lifecycle, _, _)| {
                p == &path && v == &stamp && *lifecycle == lifecycle_only
            }) {
                let entry = entries.remove(index).expect("cached plan position");
                let value = Arc::clone(&entry.4);
                entries.push_front(entry);
                return Ok(value);
            }
        }
        let value = if lifecycle_only {
            let plan = crate::bot_search::read_plan_projection::<MaintenancePlanProjection>(&path)
                .map_err(|_| ProjectError::code("GOAL_SOURCE_INVALID"))?;
            serde_json::to_value(plan).map_err(|_| ProjectError::code("GOAL_SOURCE_INVALID"))?
        } else {
            self.read_plan(plan_id)?
        };
        if !value["delegationOrigin"]["matterId"].is_null() {
            return Err(ProjectError::code("UPGRADE_REQUIRED"));
        }
        let cache_bytes = if lifecycle_only {
            // A legacy plan can also have large tasks or runner fields.
            serde_json::to_vec(&value).map_or(u64::MAX, |bytes| bytes.len() as u64)
        } else {
            meta.len()
        };
        let value = Arc::new(value);
        if cache_bytes <= LARGE_PLAN_THRESHOLD
            && fs::symlink_metadata(&path)
                .ok()
                .is_some_and(|after| peer_store::file_stat_token(&after) == stamp)
        {
            let mut entries = cache.lock().unwrap_or_else(|e| e.into_inner());
            entries.retain(|(p, _, lifecycle, _, _)| p != &path || *lifecycle != lifecycle_only);
            entries.push_front((path, stamp, lifecycle_only, cache_bytes, Arc::clone(&value)));
            let mut bytes = 0u64;
            let keep = entries
                .iter()
                .take(2048)
                .take_while(|(_, _, _, size, _)| {
                    bytes += size;
                    bytes <= 12 * 1024 * 1024
                })
                .count();
            entries.truncate(keep);
        }
        Ok(value)
    }

    fn read_settled_plan_projection(&self, summary: &WorkSessionSummary) -> Option<Arc<Value>> {
        let path = self.plan_file(&summary.plan_id);
        if summary.status != "accepted"
            || fs::symlink_metadata(&path).ok()?.len() <= LARGE_PLAN_THRESHOLD
        {
            return None;
        }
        let plan = self.read_cached_plan(&summary.plan_id, true).ok()?;
        let accepted = plan["resultAcceptance"]["acceptedAt"].as_str()?.trim();
        // Manual completion cards still need the full verification source.
        if accepted.is_empty()
            || plan["runner"]["blockedReason"] == "manual_dod_confirmation_required"
        {
            return None;
        }
        Some(plan)
    }

    pub fn list_workspace_plans(&self, workspace_id: &str) -> Vec<Value> {
        self.list_sessions(workspace_id)
            .into_iter()
            .filter_map(|s| self.read_plan(&s.plan_id).ok())
            .collect()
    }

    pub(super) fn classic_workspace_plans_matching(
        &self,
        workspace_id: &str,
        matches: impl Fn(&Value) -> bool,
    ) -> Vec<Value> {
        // Parent coordination has its own classic journal. Matter-bound
        // checkpoints are recovered by the kernel, never by this protocol.
        let mut summaries = self.classic_summaries();
        summaries.retain(|s| s.workspace_id == workspace_id && s.matter_id.is_none());
        summaries.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
        summaries
            .into_iter()
            .filter(|summary| {
                self.read_settled_plan_projection(summary)
                    .is_none_or(|plan| matches(&plan))
            })
            .filter_map(|summary| self.read_plan(&summary.plan_id).ok())
            .filter(&matches)
            .collect()
    }

    pub(crate) fn workspace_matter_plans(&self, workspace_id: &str) -> Vec<Value> {
        self.projected_delegated_summaries()
            .iter()
            .filter(|summary| summary.workspace_id == workspace_id && summary.matter_id.is_some())
            .filter_map(|summary| {
                self.read_projection_plan(&summary.plan_id)
                    .ok()
                    .map(|p| (*p).clone())
            })
            .filter(|plan| {
                plan["delegationOrigin"]["workspaceId"] == workspace_id
                    && plan["delegationOrigin"]["matterId"].is_string()
            })
            .collect()
    }

    pub(crate) fn workspace_maintenance_plans(&self, workspace_id: &str) -> Vec<Value> {
        self.list_sessions(workspace_id)
            .into_iter()
            .filter_map(|summary| {
                if summary.matter_id.is_some() {
                    return self.read_plan(&summary.plan_id).ok();
                }
                let large = fs::symlink_metadata(self.plan_file(&summary.plan_id))
                    .ok()?
                    .len()
                    > LARGE_PLAN_THRESHOLD;
                self.read_cached_plan(&summary.plan_id, large)
                    .ok()
                    .map(|plan| (*plan).clone())
            })
            .filter(|plan| plan["delegationOrigin"]["workspaceId"] == workspace_id)
            .collect()
    }

    pub(crate) fn list_delegated_plans(
        &self,
        all: &[WorkSessionSummary],
        workspace_id: Option<&str>,
    ) -> Vec<(WorkSessionSummary, Arc<Value>, bool)> {
        let mut items = Vec::new();
        for summary in all {
            if workspace_id.is_some_and(|ws| summary.workspace_id != ws) {
                continue;
            }
            if let Some(plan) = self.read_settled_plan_projection(summary) {
                items.push((summary.clone(), plan, true));
            } else if let Ok(plan) = self.read_projection_plan(&summary.plan_id) {
                items.push((summary.clone(), plan, false));
            }
        }
        items.sort_by(|a, b| b.0.updated_at.cmp(&a.0.updated_at));
        items
    }

    pub(crate) fn child_conversation_messages(&self, conversation_id: &str) -> Vec<Value> {
        if conversation_id.trim().is_empty() {
            return Vec::new();
        }
        crate::read_full_conversation_messages(&self.conversations, conversation_id)
            .unwrap_or_default()
    }

    pub(crate) fn indexed_child_messages(
        &self,
        index: Option<&peer_store::ConversationIndexSnapshot>,
        id: &str,
    ) -> Vec<Value> {
        let Some(index) = index else {
            return Vec::new();
        };
        self.conversations
            .read_indexed_full_messages(index, id)
            .ok()
            .flatten()
            .unwrap_or_default()
    }

    pub(crate) fn conversation_index(&self) -> Option<Arc<peer_store::ConversationIndexSnapshot>> {
        self.conversations.read_index_snapshot().ok()
    }

    pub(crate) fn list_retained_unknowns(&self, plan: &Value) -> Vec<Value> {
        let Ok(rstore) = peer_store::ExecutionResourceStore::open_existing(&self.data_home) else {
            return Vec::new();
        };
        let Some(host_plan) = crate::host_resource_plan_from_plan(plan) else {
            return Vec::new();
        };
        rstore.retained_unknowns(&host_plan).unwrap_or_default()
    }

    pub fn list_all_bot_sessions(&self) -> HashMap<String, Vec<BotListSession>> {
        let summaries = self.projected_delegated_summaries();
        let mut parent_anchors = HashMap::new();
        let mut coord_cache = HashMap::new();
        let dependencies = SessionDependencies::new(&summaries);
        let mut grouped: HashMap<String, Vec<BotListSession>> = HashMap::new();
        for s in summaries.iter() {
            if s.workspace_id.is_empty() {
                continue;
            }
            let ws_id = s.workspace_id.clone();
            grouped
                .entry(ws_id)
                .or_default()
                .push(self.to_bot_list_session(
                    s.clone(),
                    &dependencies,
                    &mut parent_anchors,
                    &mut coord_cache,
                ));
        }
        for sessions in grouped.values_mut() {
            sessions.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
        }
        grouped
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn summarize(&self, plan: &Value) -> WorkSessionSummary {
        let origin = &plan["delegationOrigin"];
        let anchor_message_ids = origin["anchorMessageIds"]
            .as_array()
            .filter(|a| !a.is_empty())
            .map(|a| {
                a.iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect::<Vec<_>>()
            })
            .unwrap_or_else(|| {
                origin["anchorMessageId"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .map(|s| vec![s.to_owned()])
                    .unwrap_or_default()
            });
        let status = derive_session_status(plan);
        let phase = normalize_summary_phase(&status, origin["phase"].as_str());
        let plan_conversation_id = plan["conversationId"].as_str().unwrap_or("");
        let session_id = origin["sessionId"]
            .as_str()
            .filter(|s| !s.is_empty())
            .unwrap_or(plan_conversation_id)
            .to_owned();
        let conversation_id = origin["workerConversationId"]
            .as_str()
            .filter(|s| !s.is_empty())
            .unwrap_or(plan_conversation_id)
            .to_owned();
        WorkSessionSummary {
            session_id,
            workspace_id: origin["workspaceId"].as_str().unwrap_or("").to_owned(),
            conversation_id,
            plan_id: plan["planId"].as_str().unwrap_or("").to_owned(),
            title: plan["title"].as_str().unwrap_or("").to_owned(),
            status,
            phase,
            read_only: origin["readOnly"] == true,
            priority: origin["priority"].as_str().unwrap_or("normal").to_owned(),
            updated_at: plan["updatedAt"].as_str().unwrap_or("").to_owned(),
            accepted: plan["resultAcceptance"]["acceptedAt"].as_str().is_some(),
            result_accepted_at: plan["resultAcceptance"]["acceptedAt"]
                .as_str()
                .map(str::to_owned),
            matter_id: origin["matterId"].as_str().map(str::to_owned),
            accepted_by: plan["resultAcceptance"]["acceptedBy"]
                .as_str()
                .map(str::to_owned),
            worktree_path: plan["deliveryBinding"]["worktreePath"]
                .as_str()
                .map(str::to_owned),
            approval_id: origin["planApprovalId"].as_str().map(str::to_owned),
            handoff_status: plan["deliveryHandoff"]["status"]
                .as_str()
                .map(str::to_owned),
            anchor_message_ids,
            follow_up_epoch: origin["followUpEpoch"].as_u64(),
        }
    }

    pub fn list_sessions(&self, workspace_id: &str) -> Vec<WorkSessionSummary> {
        // Recovery runs once per workspace. Projecting all workspaces here
        // would decode every historical checkpoint once per registered bot.
        let mut items = self.classic_summaries();
        items.retain(|s| s.workspace_id == workspace_id && s.matter_id.is_none());
        items.extend(
            checkpoint::worker_store(&self.data_home)
                .workspace_workers(workspace_id)
                .unwrap_or_default()
                .into_iter()
                .map(|row| self.summarize(&checkpoint::project(row))),
        );
        items.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
        items
    }

    // Delivery eligibility is read from the same canonical Plan as the
    // summary, so startup does not rescan every Plan for each candidate.
    pub(crate) fn pending_result_sessions(
        &self,
        workspace_id: &str,
        conversation_id: &str,
    ) -> Vec<WorkSessionSummary> {
        self.projected_delegated_summaries()
            .iter()
            .filter(|summary| {
                summary.workspace_id == workspace_id && summary.status == "result_ready"
            })
            .filter_map(|summary| self.read_projection_plan(&summary.plan_id).ok())
            .filter(|plan| {
                plan["status"] == "completed"
                    && plan["delegationOrigin"]["matterId"].is_null()
                    && plan["delegationOrigin"]["cancellation"]["disposition"] != "user_withdrawn"
                    && !plan["delegationOrigin"]["supersededBy"].is_string()
                    && plan["delegationOrigin"]["parentConversationId"] == conversation_id
                    && derive_session_status(plan) == "result_ready"
                    && plan["updatedAt"]
                        .as_str()
                        .is_some_and(|revision| !revision.is_empty())
            })
            .map(|plan| self.summarize(&plan))
            .collect()
    }

    pub fn list_bot_sessions(&self, workspace_id: &str) -> Vec<BotListSession> {
        let all_summaries = self.projected_delegated_summaries();
        let mut parent_anchors = HashMap::new();
        let mut coord_cache = HashMap::new();
        let dependencies = SessionDependencies::new(&all_summaries);
        let mut items: Vec<BotListSession> = all_summaries
            .iter()
            .filter(|s| s.workspace_id == workspace_id)
            .cloned()
            .map(|s| {
                self.to_bot_list_session(s, &dependencies, &mut parent_anchors, &mut coord_cache)
            })
            .collect();
        items.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
        items
    }

    pub fn find_plan_by_session(&self, workspace_id: &str, session_id: &str) -> Option<Value> {
        self.list_sessions(workspace_id)
            .into_iter()
            .filter_map(|summary| self.read_plan(&summary.plan_id).ok())
            .find(|plan| {
                Self::matches_session(
                    session_id,
                    [
                        plan["delegationOrigin"]["sessionId"].as_str(),
                        plan["delegationOrigin"]["workerConversationId"].as_str(),
                        plan["conversationId"].as_str(),
                        plan["planId"].as_str(),
                    ],
                )
            })
    }

    fn matches_session(session_id: &str, ids: [Option<&str>; 4]) -> bool {
        ids.contains(&Some(session_id))
    }

    fn find_plan_for_recovery(
        &self,
        workspace_id: &str,
        session_id: &str,
    ) -> Result<Option<Value>, ProjectError> {
        if let Some(plan) = self.find_plan_by_session(workspace_id, session_id)
            && plan["delegationOrigin"]["workspaceId"] == workspace_id
        {
            PlanSummaryDoc::deserialize(&plan)
                .map_err(|error| ProjectError::new("GOAL_SOURCE_INVALID", error.to_string()))?;
            return Ok(Some(plan));
        }
        // The list projection skips unreadable plans and depends on a derived index.
        // Only the plan files themselves can establish that a historical child is gone.
        let entries = match fs::read_dir(&self.goal_plans_dir) {
            Ok(entries) => entries,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(ProjectError::new("IO_ERROR", error.to_string())),
        };
        let mut source_error = None;
        for entry in entries {
            let entry = entry.map_err(|error| ProjectError::new("IO_ERROR", error.to_string()))?;
            let path = entry.path();
            if path.extension().is_none_or(|ext| ext != "json") {
                continue;
            }
            match Self::read_recovery_plan_candidate(&path, workspace_id, session_id) {
                Ok(Some(plan)) => return Ok(Some(plan)),
                Ok(None) => {}
                Err(error) => {
                    source_error.get_or_insert(error);
                }
            }
        }
        // An unreadable source may be the missing child's plan, even if its filename
        // differs from the session ID.
        source_error.map_or(Ok(None), Err)
    }

    fn read_recovery_plan_candidate(
        path: &Path,
        workspace_id: &str,
        session_id: &str,
    ) -> Result<Option<Value>, ProjectError> {
        let io_error =
            |error| ProjectError::new("IO_ERROR", format!("read {}: {error}", path.display()));
        let invalid = || ProjectError::new("GOAL_SOURCE_INVALID", path.display().to_string());
        let raw = match (|| {
            if !fs::symlink_metadata(path)?.is_file() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "not a plan file",
                ));
            }
            fs::read_to_string(path)
        })() {
            Ok(raw) => raw,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(io_error(error)),
        };
        let summary: PlanSummaryDoc = serde_json::from_str(&raw).map_err(|_| invalid())?;
        if summary
            .plan_id
            .as_deref()
            .is_none_or(|id| path.file_stem().is_none_or(|stem| stem != id))
        {
            return Err(invalid());
        }
        let Some(origin) = summary.delegation_origin else {
            return Ok(None);
        };
        if origin.workspace_id.as_deref() != Some(workspace_id)
            || !Self::matches_session(
                session_id,
                [
                    origin.session_id.as_deref(),
                    origin.worker_conversation_id.as_deref(),
                    summary.conversation_id.as_deref(),
                    summary.plan_id.as_deref(),
                ],
            )
        {
            return Ok(None);
        }
        serde_json::from_str(&raw).map(Some).map_err(|_| invalid())
    }

    fn emit_event(&self, workspace_id: &str, kind: &str, session_id: &str, payload: Value) {
        let at = now_iso();
        let event_id = format!("sup-{kind}-{session_id}-{}", uuid::Uuid::new_v4());
        let _ = self.inbox.append(
            workspace_id,
            &[json!({
                "eventId": event_id,
                "kind": kind,
                "workspaceId": workspace_id,
                "sessionId": session_id,
                "at": at,
                "payload": payload,
            })],
        );
    }

    /// Persist the terminal transition and its replayable inbox event together.
    /// Callers hold the transition lock until both writes have been attempted.
    fn persist_terminal_transition(
        &self,
        plan: &mut Value,
        initiated_by: &str,
    ) -> Result<(), ProjectError> {
        if let Some(session_id) = plan["delegationOrigin"]["sessionId"].as_str() {
            self.release_path_lease(session_id);
        }
        if plan["delegationOrigin"]["matterId"].is_string() {
            return self.persist_matter_terminal(plan, None);
        }
        let origin = &plan["delegationOrigin"];
        let workspace = origin["workspaceId"]
            .as_str()
            .ok_or_else(|| ProjectError::code("INVALID_PLAN"))?
            .to_owned();
        let session = origin["sessionId"]
            .as_str()
            .ok_or_else(|| ProjectError::code("INVALID_PLAN"))?
            .to_owned();
        let epoch = origin["followUpEpoch"].as_u64().unwrap_or(0);
        let status = plan["status"].as_str().unwrap_or_default();
        let revision = plan["updatedAt"].as_str().unwrap_or_default();
        let token = format!("{status}:e{epoch}:{revision}");
        let mut payload = json!({
            "planId": plan["planId"], "status": status, "followUpEpoch": epoch,
            "initiatedBy": initiated_by, "sameCauseCount": 0,
            "stopAutoRetry": origin["runtimeOutcome"] == "unknown",
        });
        if matches!(status, "failed" | "interrupted")
            && let Some(mut facts) = crate::watchdog::watch_facts_from_plan(plan)
        {
            let code = plan["failure"]["code"]
                .as_str()
                .or_else(|| plan["runner"]["interruption"]["reason"].as_str())
                .or_else(|| origin["error"].as_str())
                .unwrap_or("WORKER_FAILED");
            facts.interruption_code = code.to_owned();
            facts.interruption_reason = code.to_owned();
            if let Some(detail) = plan["failure"]["message"].as_str() {
                facts.last_error = detail.chars().take(500).collect();
            }
            let failure = crate::watchdog::describe_failure(&facts);
            let same = crate::watchdog::assess_same_cause(&facts, Some(&failure));
            payload["failureCode"] = json!(code);
            payload["failureSummary"] = json!(failure.summary);
            for key in ["deliveryReasonCode", "deliveryReportBytes"] {
                if let Some(value) = plan["failure"]["diagnostic"]
                    .get(key)
                    .filter(|v| !v.is_null())
                {
                    payload[key] = value.clone();
                }
            }
            payload["sameCauseCount"] = json!(same.count);
            payload["stopAutoRetry"] =
                json!(same.stop_auto_retry || code == "worker_runtime_aborted");
            let mut log = facts.failure_log;
            log.push(json!({
                "taskId": same.task_key, "cause": same.cause, "causeClass": same.cause_class,
                "followUpEpoch": epoch,
            }));
            let excess = log.len().saturating_sub(64);
            log.drain(..excess);
            plan["failureLog"] = json!(log);
        }
        let at = plan["updatedAt"].clone();
        let event_id = crate::watchdog::delegation_event_id(&session, "session_ended", &token);
        let event = json!({
            "eventId": event_id, "kind": "session_ended", "workspaceId": workspace,
            "sessionId": session, "at": at, "payload": payload,
        });
        plan["delegationOrigin"]["terminalEvent"] = event.clone();
        self.write_plan(plan)?;
        self.inbox.append(&workspace, &[event])?;
        Ok(())
    }

    /// Spawn a delegated work session: freezes memory snapshot, creates child conversation
    /// + canonical GoalPlan + optional isolated worktree + optional plan approval gate.
    pub fn spawn_session(
        &self,
        req: SpawnSessionRequest,
        holds_lease: bool,
    ) -> Result<WorkSessionSummary, ProjectError> {
        self.spawn_session_with_handoff(req, holds_lease, None)
    }

    pub(crate) fn spawn_session_with_handoff(
        &self,
        req: SpawnSessionRequest,
        holds_lease: bool,
        handoff: Option<DelegationHandoff>,
    ) -> Result<WorkSessionSummary, ProjectError> {
        if !holds_lease {
            return Err(ProjectError::code("LEASE_REQUIRED"));
        }
        let _transition = self.transition_lock()?;
        let mut req = req;
        if let Some((_, l)) = self.registered_bot_parent(&req.workspace_id)? {
            let profile = self
                .profiles
                .read(&req.workspace_id)
                .ok_or_else(|| ProjectError::code("BOT_NOT_BOUND"))?;
            if req.parent_conversation_id == l
                || Some(&req.parent_conversation_id) == profile.agent_conversation_id.as_ref()
            {
                req.parent_conversation_id = l;
            } else if self
                .conversations
                .read_metadata(&req.parent_conversation_id)?
                .metadata
                .is_none_or(|m| {
                    m["workspaceId"] != req.workspace_id
                        || !matches!(
                            m["role"].as_str(),
                            Some("work_session" | "group_speaker" | "routine_run" | "bus_delivery")
                        )
                })
            {
                return Err(ProjectError::code("OUT_OF_SCOPE"));
            }
        }
        self.spawn_session_impl(req, None, None, None, None, handoff)
    }

    pub(crate) fn matter_parent(
        &self,
        scope: &str,
        target: &str,
        _invoking: &str,
    ) -> Result<String, ProjectError> {
        use peer_store::matter::{MatterStore, MatterStoreError};
        let invalid = || ProjectError::code("coordination_binding_invalid");
        let bot = self
            .profiles
            .read_strict(scope)?
            .filter(|p| p.is_active())
            .and_then(|p| p.registration_id)
            .ok_or_else(invalid)?;
        MatterStore::new(&self.data_home)
            .read(scope, |read| {
                read.ok_or(MatterStoreError::NotFound)?
                    .matter_logical_parent(&bot, target)
            })
            .map_err(|_| invalid())
    }

    pub(crate) fn spawn_matter_session(
        &self,
        mut req: SpawnSessionRequest,
        binding: crate::matter::RunBinding,
        require_independent_verifier: bool,
        handoff: Option<DelegationHandoff>,
    ) -> Result<WorkSessionSummary, ProjectError> {
        let _transition = self.transition_lock()?;
        req.parent_conversation_id = self.matter_parent(
            &req.workspace_id,
            &binding.matter_id,
            &req.parent_conversation_id,
        )?;
        peer_store::matter::MatterStore::new(&self.data_home)
            .read(&req.workspace_id, |r| {
                crate::orchestration::workbench::guard_matter(
                    r.ok_or(peer_store::matter::MatterStoreError::NotFound)?,
                    &binding.matter_id,
                )
            })
            .map_err(crate::matter::MatterError::project_error)?;
        self.spawn_session_impl(
            req,
            None,
            None,
            None,
            Some((binding, require_independent_verifier)),
            handoff,
        )
    }

    fn spawn_session_impl(
        &self,
        mut req: SpawnSessionRequest,
        retry: Option<(u64, &Value)>,
        fresh_followup_attachments: Option<&[Value]>,
        dispatch: Option<parent_coordination::ParentDispatch>,
        mut matter: Option<(crate::matter::RunBinding, bool)>,
        handoff: Option<DelegationHandoff>,
    ) -> Result<WorkSessionSummary, ProjectError> {
        if req.anchor_message_ids.is_empty() {
            return Err(ProjectError::new(
                "invalid_input",
                "anchorMessageIds must contain at least one valid user message anchor",
            ));
        }
        if req.title.trim().is_empty() || req.title.chars().count() > 60 {
            return Err(ProjectError::new(
                "invalid_input",
                "title is required and must be at most 60 characters",
            ));
        }
        if req.brief.trim().is_empty()
            || req.brief.chars().count()
                > if fresh_followup_attachments.is_some() {
                    11_000
                } else {
                    4_000
                }
        {
            return Err(ProjectError::new(
                "invalid_input",
                "brief is required and must be at most 4000 characters",
            ));
        }
        if req.success_criteria.is_empty()
            || req.success_criteria.len() > peer_protocol::project_matter::MAX_MATTER_CRITERIA
        {
            return Err(ProjectError::new(
                "invalid_input",
                "successCriteria must contain between 1 and 8 items",
            ));
        }
        let previous = req
            .supersedes
            .as_deref()
            .and_then(|session| self.find_plan_by_session(&req.workspace_id, session));
        let mut runtime_handoff = None;
        if let Some(previous) = &previous {
            if external_worker::external(previous)
                && (previous["delegationOrigin"]["runtimeOutcome"] == "unknown"
                    || derive_session_status(previous) == "awaiting_outcome")
            {
                return Err(ProjectError::code("HANDOFF_BLOCKED_UNKNOWN_OUTCOME"));
            }
            if let Some(requested) = &req.runtime_spec {
                if let Some((binding, _)) = matter.as_mut()
                    && previous["delegationOrigin"]["matterId"] == binding.matter_id
                {
                    let source = previous["delegationOrigin"]["workerRuntimeSelection"]["binding"]
                        ["instanceId"]
                        .as_str()
                        .unwrap_or("peer-builtin");
                    if source != requested.instance_id {
                        // The Matter host supplies the file-backed brief. Recheck the
                        // same source plan after stop and keep the old checkout lineage.
                        self.guard_handoff_plan(previous)?;
                        let old = &previous["deliveryBinding"];
                        let old_repo = old["repoKey"].as_str();
                        if req.target_repo.as_deref() != old_repo {
                            return Err(ProjectError::code("HANDOFF_WORKTREE_SCOPE_CHANGED"));
                        }
                        let revision = crate::worktree::candidate_worktree_revision(old)
                            .filter(|revision| revision["clean"] == true)
                            .ok_or_else(|| {
                                ProjectError::code("HANDOFF_BLOCKED_WORKTREE_UNSETTLED")
                            })?;
                        binding.handoff_commit = revision["commit"].as_str().map(str::to_owned);
                    }
                } else {
                    runtime_handoff = self.prepare_session_runtime_handoff(
                        &req.workspace_id,
                        previous,
                        requested,
                    )?;
                }
            } else if let Some(binding) =
                previous["delegationOrigin"]["workerRuntimeSelection"].get("binding")
                && let Some(id) = binding["instanceId"].as_str()
            {
                req.runtime_spec = Some(peer_protocol::runtime_harness::WorkerRuntimeSpec {
                    instance_id: id.to_owned(),
                    model: binding["model"].as_str().map(str::to_owned),
                    effort: binding["effort"].as_str().map(str::to_owned),
                });
            }
        }
        if let Some(handoff) = &runtime_handoff
            && handoff.commit.is_some()
        {
            if req.target_repo.is_some() && req.target_repo != handoff.repo_key {
                return Err(ProjectError::code("HANDOFF_WORKTREE_SCOPE_CHANGED"));
            }
            req.target_repo.clone_from(&handoff.repo_key);
        }
        self.check_delegation_capabilities(req.read_only, &req.required_capabilities)?;
        let selection = self.resolve_worker_selection_for_isolation(
            &req.workspace_id,
            req.runtime_spec.as_ref(),
            req.read_only,
            req.isolation != "none",
        )?;
        let external = selection.binding.kind != peer_protocol::runtime_harness::RuntimeKind::Peer;
        let brief = if external && matter.is_some() {
            crate::matter::spec_files::specification_assignment(&req.brief)
        } else {
            std::borrow::Cow::Borrowed(req.brief.as_str())
        };
        let brief = brief.as_ref();
        let at = now_iso();

        let plan_id = format!(
            "plan-{}{}",
            if matter.is_some() { "matter-" } else { "" },
            uuid::Uuid::new_v4()
        );
        if !matches!(req.isolation.as_str(), "auto" | "none" | "worktree") {
            return Err(ProjectError::code("invalid_input"));
        }
        // Explicit baseRef wins. A stored per-repo default is used only when dispatch omits one.
        // None keeps bind()'s existing checkout HEAD inference.
        let dispatch_base = crate::git_baselines::resolve_dispatch_base(
            &self.data_home,
            &req.workspace_id,
            req.target_repo.as_deref(),
            req.base_ref.as_deref(),
        );
        let canonical_ws = req
            .workspace_path
            .canonicalize()
            .unwrap_or_else(|_| req.workspace_path.clone());
        let delivery_binding = if !self
            .workspace_binding_current(&req.workspace_id, &req.workspace_path)
        {
            let mut binding = json!({"requestedIsolation":req.isolation});
            worktree::block_binding(&mut binding, "discovery", "target_not_authorized");
            binding
        } else if let Some(commit) = matter
            .as_ref()
            .and_then(|(binding, _)| binding.handoff_commit.as_deref())
            .or_else(|| {
                runtime_handoff
                    .as_ref()
                    .and_then(|handoff| handoff.commit.as_deref())
            })
        {
            let frozen_base = matter
                .as_ref()
                .and_then(|(binding, _)| {
                    binding
                        .requested_contract
                        .as_ref()
                        .and_then(|c| c.base_ref.as_deref())
                })
                .filter(|b| !b.is_empty());
            let baseline = match frozen_base {
                Some(base) => Baseline::HandoffFrom {
                    base,
                    head: commit,
                    reference: req.base_ref.as_deref(),
                },
                None => Baseline::Handoff(commit),
            };
            self.worktrees.bind(
                &plan_id,
                &req.workspace_path,
                &req.title,
                "worktree",
                req.target_repo.as_deref(),
                baseline,
            )
        } else if let Some(commit) = matter
            .as_ref()
            .and_then(|(binding, _)| binding.review_commit.as_deref())
        {
            self.worktrees.bind(
                &plan_id,
                &req.workspace_path,
                &req.title,
                &req.isolation,
                req.target_repo.as_deref(),
                Baseline::Frozen(commit),
            )
        } else if req.isolation == "worktree" {
            self.worktrees.bind(
                &plan_id,
                &req.workspace_path,
                &req.title,
                "worktree",
                req.target_repo.as_deref(),
                Baseline::Named(dispatch_base.as_deref()),
            )
        } else if req.read_only && (req.target_repo.is_some() || req.base_ref.is_some()) {
            let mut binding = self.worktrees.bind(
                &plan_id,
                &req.workspace_path,
                &req.title,
                "none",
                req.target_repo.as_deref(),
                Baseline::Named(dispatch_base.as_deref()),
            );
            binding["requestedIsolation"] = json!(req.isolation);
            binding
        } else if req.read_only {
            worktree::in_place_binding(&req.isolation, &req.workspace_path)
        } else if req.isolation == "none" && req.target_repo.is_none() && req.base_ref.is_none() {
            worktree::in_place_binding(&req.isolation, &canonical_ws)
        } else {
            self.worktrees.bind(
                &plan_id,
                &req.workspace_path,
                &req.title,
                &req.isolation,
                req.target_repo.as_deref(),
                Baseline::Named(dispatch_base.as_deref()),
            )
        };
        if let Some((_, predecessor)) = retry {
            let prior = &predecessor["deliveryBinding"];
            if prior["executionIsolation"] == "worktree"
                && delivery_binding["isolationDiagnostic"]["stage"] == "prepare"
                && (prior["baselineCommit"] != delivery_binding["baselineCommit"]
                    || prior["targetBranch"] != delivery_binding["targetBranch"])
            {
                return Err(ProjectError::code("retry_workspace_changed"));
            }
        }
        let blocked = delivery_binding["isolationDiagnostic"].is_object();
        let lease_mode = if req.read_only {
            crate::matter::path_lease::PathLeaseMode::ReadOnly
        } else {
            crate::matter::path_lease::PathLeaseMode::Write
        };
        let in_place_lease_root = (!blocked && delivery_binding["executionIsolation"] == "none")
            .then(|| {
                delivery_binding["executionRoot"]
                    .as_str()
                    .map(PathBuf::from)
                    .unwrap_or_else(|| canonical_ws.clone())
            });
        if let Some(root) = in_place_lease_root.as_deref() {
            self.path_leases.check_conflict(
                root,
                Some(&req.workspace_path),
                lease_mode,
                req.supersedes.as_deref(),
            )?;
        }

        let conv = self.conversations.create_project_conversation(
            &NewProjectConversation {
                id: None,
                title: req.title.trim(),
                workspace_id: &req.workspace_id,
                workspace_path: req.workspace_path.to_str(),
                role: "work_session",
                parent_conversation_id: Some(&req.parent_conversation_id),
                mode: "goal",
                created_at: &at,
            },
            None,
            None,
        )?;
        let session_id = conv["id"]
            .as_str()
            .ok_or_else(|| ProjectError::code("CONVERSATION_CREATE_FAILED"))?
            .to_owned();
        let provisional_path_lease = if let Some(root) = in_place_lease_root.as_deref() {
            let matter_id = matter
                .as_ref()
                .map(|(binding, _)| binding.matter_id.as_str());
            Some(self.path_leases.acquire_provisional(
                root,
                Some(&req.workspace_path),
                lease_mode,
                matter_id,
                &session_id,
                req.supersedes.as_deref(),
            )?)
        } else {
            None
        };

        let mut memory_query = format!("{} {brief}", req.title);
        for path in req
            .success_criteria
            .iter()
            .filter_map(|criterion| criterion.path.as_deref())
            .chain(req.target_repo.as_deref())
        {
            memory_query.push(' ');
            memory_query.push_str(path);
        }
        let snapshot =
            if selection.binding.kind == peer_protocol::runtime_harness::RuntimeKind::Peer {
                crate::memory::worker::freeze(
                    &self.data_home,
                    &req.workspace_id,
                    &req.workspace_path,
                    &memory_query,
                    &plan_id,
                    &session_id,
                )?
            } else {
                None
            };
        // Append the delegated brief as the opening user message in the child conversation.
        self.conversations.append_message_idempotent(
            &session_id,
            &json!({
                "id": format!("brief-{session_id}"),
                "role": "user",
                "senderRole": "parent_bot",
                "senderKind": "task_brief",
                "content": brief,
                "attachments": fresh_followup_attachments.unwrap_or_default(),
                "createdAt": at,
            }),
            &at,
            None,
        )?;

        let profile = self.profiles.read(&req.workspace_id);
        let plan_approval_policy = profile
            .as_ref()
            .map(|p| p.plan_approval_str())
            .unwrap_or("never");
        let needs_plan_approval = plan_approval_required(plan_approval_policy, req.read_only);
        let approval_id = (needs_plan_approval && !blocked).then(|| format!("plan:{plan_id}"));

        let criteria: Vec<Value> = req
            .success_criteria
            .iter()
            .enumerate()
            .map(|(i, c)| {
                let mut row = json!({
                    "id": c.id.clone().unwrap_or_else(|| format!("c-{}", i + 1)),
                    "kind": c.kind,
                    "description": c.description,
                });
                if let Some(ref cmd) = c.command {
                    row["command"] = json!(cmd);
                }
                if let Some(ref p) = c.path {
                    row["path"] = json!(p);
                }
                if let Some(ref exp) = c.expect {
                    row["expect"] = json!(exp);
                }
                row
            })
            .collect();

        let execution_generation = uuid::Uuid::new_v4().to_string();
        let initial_phase = if blocked {
            "blocked"
        } else if needs_plan_approval {
            "awaiting_approval"
        } else {
            "queued"
        };
        let initial_status = if blocked {
            "paused"
        } else if needs_plan_approval {
            "awaiting_approval"
        } else {
            "accepted"
        };
        let explicit_worker = selection
            .model_selection
            .as_ref()
            .unwrap_or(&req.worker_model_selection);
        let resolved_worker = resolved_dispatch_worker_selection(
            &self.data_home,
            req.read_only,
            selection.binding.kind == peer_protocol::runtime_harness::RuntimeKind::Peer,
            profile.as_ref().and_then(|item| item.model_policy.as_ref()),
            explicit_worker,
        );
        let model_selection = canonical_model_selection_snapshot(&resolved_worker, &at);
        let declared_caps: Vec<String> = {
            let mut seen = HashSet::new();
            req.required_capabilities
                .iter()
                .map(|c| c.trim())
                .filter(|c| !c.is_empty())
                .filter(|c| seen.insert((*c).to_owned()))
                .map(str::to_owned)
                .collect()
        };
        let mut origin = json!({
            "workspaceId": req.workspace_id,
            "sessionId": session_id,
            "parentConversationId": req.parent_conversation_id,
            "anchorMessageId": req.anchor_message_ids[0],
            "anchorMessageIds": req.anchor_message_ids,
            "inputId": req.input_id,
            "surface": req.surface,
            "kind": req.kind,
            "readOnly": req.read_only,
            "resourceTags": crate::bot_bus::validate_tags(&req.resource_tags)?,
            "requiredCapabilities": req.required_capabilities,
            "capabilityAdmission": {
                "required": declared_caps,
                "inventoryHash": Value::Null,
                "inventoryKnown": true,
                "requirementsDeclared": !req.required_capabilities.is_empty(),
                "checkedAt": at,
            },
            "priority": req.priority,
            "dependsOn": req.depends_on,
            "isolation": req.isolation,
            "phase": initial_phase,
            "executionGeneration": execution_generation,
            "depth": 1,
            "parentCoordinationMaxRounds": self.parent_question_round_limit(&req.workspace_id),
            "modelSelection": model_selection,
            "initialAttemptId": uuid::Uuid::new_v4().to_string(),
        });
        if let Some(runtime_spec) = &req.runtime_spec {
            origin["runtimeSpec"] = json!(runtime_spec);
        }
        if req.runtime_spec.is_some()
            || profile
                .as_ref()
                .is_some_and(|p| p.runtime_binding.is_some())
        {
            origin["runtimeOverride"] = json!(selection.binding);
        }
        origin["workerRuntimeSelection"] = json!(selection);
        if let Some(handoff) = handoff {
            origin["directHandoff"] = json!(handoff);
        }
        if let Some(handoff) = &runtime_handoff {
            origin["contextHandoffPack"] = json!(handoff.pack);
        }
        if let Some((binding, require_verifier)) = &matter {
            binding.apply(&mut origin);
            if *require_verifier {
                origin["requireIndependentVerifier"] = true.into();
            }
        }
        if let Some(dispatch) = dispatch.as_ref() {
            if !blocked {
                origin["phase"] = json!("coordination_dispatch_pending");
            }
            origin["parentDispatch"] = json!(dispatch);
            origin["parentConversationId"] = json!(dispatch.binding.parent_conversation_id);
            if let Some(matter_id) = &dispatch.binding.matter_id {
                origin["matterId"] = json!(matter_id);
            }
        }
        let snapshot_admission = snapshot.and_then(|(id, epoch)| {
            let (gate, policy) =
                crate::memory::policy::PolicyGate::open(&self.data_home, &req.workspace_id).ok()?;
            if epoch == policy.policy_epoch && crate::memory::proposal::available(&policy) {
                origin["memorySnapshotId"] = json!(id);
                origin["governedMemorySnapshot"] = true.into();
                Some(gate)
            } else {
                None
            }
        });
        if let Some(ref predecessor) = req.supersedes {
            origin["supersedes"] = json!(predecessor);
        }
        if fresh_followup_attachments.is_some() {
            origin["startedFreshFollowUp"] = json!(true);
        }
        if let Some((count, predecessor)) = retry {
            origin["autoRetryCount"] = json!(count);
            origin["autonomousRetry"] = json!(true);
            for key in ["workerTurnsUsed", "workerTurnLimit"] {
                if let Some(value) = predecessor["delegationOrigin"].get(key) {
                    origin[key] = value.clone();
                }
            }
        }
        if let Some(ref obj_id) = req.objective_id {
            origin["objectiveId"] = json!(obj_id);
        }
        if let Some(ref aid) = approval_id {
            origin["planApprovalId"] = json!(aid);
        }

        let mut plan = json!({
            "planId": plan_id,
            "conversationId": session_id,
            "originWorkspacePath": req.workspace_path,
            "targetWorkspacePath": delivery_binding["executionRoot"],
            "title": req.title.trim(),
            "goal": brief.trim(),
            "tasks": [{
                "taskId": "task-1",
                "title": req.title.trim(),
                "status": if blocked { "blocked" } else { "pending" },
                "evidenceRefs": [],
            }],
            "successCriteria": criteria,
            "status": initial_status,
            "workflowKind": if needs_plan_approval { "plan_approval" } else { "goal_self_driven" },
            "activation": if needs_plan_approval {
                json!({"kind": "approval_required"})
            } else {
                json!({"kind": "accepted_goal", "acceptedAt": at, "acceptedBy": "delegation"})
            },
            "deliveryBinding": delivery_binding,
            "delegationOrigin": origin,
            "executionPolicy": {
                "autonomy": if needs_plan_approval { "approval_gated" } else { "self_driven" },
                "irreversibleRequiresConfirmation": true,
                "writeScope": "workspace_and_boundaries",
            },
            "version": 1,
            "createdAt": at,
            "updatedAt": at,
            "createdBy": "project_agent",
            "criterionResults": [],
            "modelReviews": [],
            "manualConfirmations": [],
            "evidenceRefs": [],
            "progress": {"total": 1, "completed": 0, "failed": 0, "blocked": usize::from(blocked), "percent": 0},
        });
        if blocked {
            let reason = plan["deliveryBinding"]["isolationDiagnostic"]["reasonCode"].clone();
            plan["runner"] = json!({"status":"blocked","blockedReason":reason});
        }
        if let Some((binding, _)) = &matter {
            self.prepare_worker(&mut plan, binding)?;
        } else {
            self.write_plan(&plan)?;
            if plan["deliveryBinding"]["isolationDiagnostic"]["reasonCode"] == "preparation_pending"
            {
                self.worktrees
                    .prepare_bound(&plan_id, &mut plan["deliveryBinding"], false);
                self.publish_isolation_result(&mut plan)?;
            } else if !blocked {
                self.open_plan_approval(&plan)?;
            }
        }
        drop(snapshot_admission);
        if plan["preparationAttempt"].is_u64() && plan["checkpointRun"].is_null() {
            return Ok(self.summarize(&plan));
        }
        self.finish_parent_dispatch(&mut plan)?;
        if let Some(lease) = provisional_path_lease {
            lease.commit();
        }
        if let Some(ref old_sid) = req.supersedes {
            self.release_path_lease(old_sid);
        }

        // A predecessor only leaves the current list after its successor is durable.
        // Bound predecessors are immutable. Only the activated kernel
        // successor relation may retire them in a session projection.
        if matter.is_none()
            && let Some(ref old_sid) = req.supersedes
            && let Some(mut old_plan) = self.find_plan_by_session(&req.workspace_id, old_sid)
            && fresh_followup_attachments.is_none()
            && (retry.is_some()
                || !matches!(
                    derive_session_status(&old_plan).as_str(),
                    "result_ready" | "accepted" | "verifying"
                ))
        {
            self.retire_replaced_session(&mut old_plan, &json!(session_id))?;
        }

        let all_plans = self.list_workspace_plans(&req.workspace_id);
        let _ = self.scheduler.reconcile(&req.workspace_id, &all_plans);
        if plan["delegationOrigin"]["matterId"].is_null() {
            self.emit_event(
            &req.workspace_id,
            "session_spawned",
            &session_id,
            json!({"planId": plan_id, "title": req.title, "phase": plan["delegationOrigin"]["phase"]}),
        );
        }
        if let Some(handoff) = runtime_handoff
            && plan["delegationOrigin"]["matterId"].is_null()
        {
            self.emit_event(&req.workspace_id, "runtime_handoff", &session_id, json!({
                "sourceSessionId":handoff.source_session, "sourceAttemptId":handoff.pack.source_attempt_id,
                "sourceRuntimeInstanceId":handoff.pack.source_runtime_instance_id,
                "targetRuntimeInstanceId":plan["delegationOrigin"]["workerRuntimeSelection"]["binding"]["instanceId"],
                "runId":plan_id, "attemptId":plan["delegationOrigin"]["initialAttemptId"],
            }));
        }
        Ok(self.summarize(&plan))
    }

    /// Promote eligible queued sessions according to `ExecutionScheduler`.
    pub fn promote_queued(
        &self,
        workspace_id: &str,
        holds_lease: bool,
    ) -> Result<SelectionOutcome, ProjectError> {
        if !holds_lease {
            return Err(ProjectError::code("LEASE_REQUIRED"));
        }
        let _transition = self.transition_lock()?;
        if !self.has_queued_worker(workspace_id) {
            // A running worker can still lose its reservation. Selecting from
            // an empty set would erase its original place in the durable queue.
            return Ok(SelectionOutcome {
                start: vec![],
                blocked: vec![],
            });
        }
        let matter = crate::matter::MatterService::new(&self.data_home);
        let mut sessions = self.workspace_presence_sessions(workspace_id);
        sessions.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
        let mut all_plans: Vec<_> = sessions
            .iter()
            .filter(|s| matches!(s.phase.as_str(), "queued" | "running"))
            .map(|s| self.read_plan(&s.plan_id))
            .collect::<Result<_, _>>()?;
        // Dependencies, including superseded retries, are resolved against
        // the same workspace. Load terminal rows only for explicit references.
        let mut required: HashSet<String> = all_plans
            .iter()
            .flat_map(|p| {
                p["delegationOrigin"]["dependsOn"]
                    .as_array()
                    .into_iter()
                    .flatten()
            })
            .filter_map(|id| id.as_str().map(str::to_owned))
            .collect();
        let mut loaded: HashSet<String> = all_plans
            .iter()
            .filter_map(|p| p["planId"].as_str().map(str::to_owned))
            .collect();
        while !required.is_empty() {
            let mut next = HashSet::new();
            for s in sessions.iter().filter(|s| required.contains(&s.session_id)) {
                if loaded.insert(s.plan_id.clone()) {
                    let plan = self.read_plan(&s.plan_id)?;
                    if let Some(id) = plan["delegationOrigin"]["supersededBy"].as_str() {
                        next.insert(id.to_owned());
                    }
                    all_plans.push(plan);
                }
            }
            required = next;
        }
        all_plans.retain(|plan| {
            !matches!(
                plan["delegationOrigin"]["phase"].as_str(),
                Some("queued" | "running")
            ) || self.authorize_plan(plan).is_ok()
        });
        for plan in &mut all_plans {
            if plan["delegationOrigin"]["phase"] == "queued"
                && plan["deliveryBinding"]["isolationDiagnostic"]["reasonCode"]
                    == "execution_resource_waiting"
            {
                self.retry_resource_waiting_preparation(plan)?;
            }
        }
        all_plans.retain(|plan| {
            plan["delegationOrigin"]["phase"] != "queued"
                || plan["deliveryBinding"]["isolationDiagnostic"]["reasonCode"]
                    == "execution_resource_waiting"
                || matter.execution_admitted(workspace_id, plan)
        });
        let outcome = self.scheduler.select(workspace_id, &all_plans)?;
        let at = now_iso();
        for sid in &outcome.start {
            if let Some(candidate) = all_plans.iter().find(|plan| {
                plan["delegationOrigin"]["sessionId"] == *sid
                    && plan["delegationOrigin"]["phase"] == "queued"
            }) {
                let mut plan = self.read_plan(
                    candidate["planId"]
                        .as_str()
                        .ok_or_else(|| ProjectError::code("GOAL_SOURCE_INVALID"))?,
                )?;
                if plan["delegationOrigin"]["sessionId"] != *sid
                    || plan["delegationOrigin"]["phase"] != "queued"
                    || plan["delegationOrigin"]["workspaceId"] != workspace_id
                {
                    return Err(ProjectError::code("coordination_request_stale"));
                }
                self.authorize_plan(&plan)?;
                plan["delegationOrigin"]["phase"] = json!("running");
                plan["status"] = json!("executing");
                plan["updatedAt"] = json!(at);
                self.write_plan(&plan)?;
                if plan["delegationOrigin"]["matterId"].is_null() {
                    self.emit_event(
                        workspace_id,
                        "session_running",
                        sid,
                        json!({"planId": plan["planId"]}),
                    );
                }
            }
        }
        Ok(outcome)
    }

    /// Fail a delegated work session durably and emit `session_ended` (`status: "failed"`),
    /// ensuring runtime/worker errors never leave the session permanently stuck in `executing`/`running`.
    pub fn fail_session(
        &self,
        workspace_id: &str,
        session_id: &str,
        code: &str,
        detail: &str,
        holds_lease: bool,
    ) -> Result<bool, ProjectError> {
        self.fail_session_with_receipt(
            workspace_id,
            session_id,
            WorkerFailure {
                preparation: None,
                code,
                detail,
                diagnostic: None,
            },
            holds_lease,
            None,
        )
    }

    pub fn fail_worker_preparation(
        &self,
        workspace_id: &str,
        session_id: &str,
        facts: peer_protocol::projection::FailureFacts,
        holds_lease: bool,
    ) -> Result<bool, ProjectError> {
        self.fail_session_with_receipt(
            workspace_id,
            session_id,
            WorkerFailure {
                preparation: Some(facts),
                code: "WORKER_MODEL_UNAVAILABLE",
                detail: "Worker model unavailable",
                diagnostic: None,
            },
            holds_lease,
            None,
        )
    }

    pub fn fail_runtime_admission(
        &self,
        workspace_id: &str,
        session_id: &str,
        denied: &peer_runtime::harness::RuntimeDenied,
        holds_lease: bool,
    ) -> Result<bool, ProjectError> {
        let message = denied
            .blockers
            .iter()
            .map(|b| b.reason.as_str())
            .collect::<Vec<_>>()
            .join(" ");
        self.fail_session_with_receipt(
            workspace_id,
            session_id,
            WorkerFailure {
                preparation: None,
                code: denied.code,
                detail: if message.is_empty() {
                    denied.code
                } else {
                    &message
                },
                diagnostic: None,
            },
            holds_lease,
            Some(denied),
        )
    }

    pub fn fail_worker_session(
        &self,
        workspace_id: &str,
        session_id: &str,
        failure: &ProjectError,
        holds_lease: bool,
    ) -> Result<bool, ProjectError> {
        self.fail_session_with_receipt(
            workspace_id,
            session_id,
            WorkerFailure {
                preparation: None,
                code: failure.code,
                detail: &failure.detail,
                diagnostic: failure.matter_failure.as_deref(),
            },
            holds_lease,
            None,
        )
    }

    pub fn fail_worker_episode(
        &self,
        expected: &Value,
        failure: &ProjectError,
        holds_lease: bool,
    ) -> Result<bool, ProjectError> {
        if !holds_lease {
            return Err(ProjectError::code("LEASE_REQUIRED"));
        }
        let _transition = self.transition_lock()?;
        let plan_id = expected["planId"]
            .as_str()
            .ok_or_else(|| ProjectError::code("INVALID_PLAN"))?;
        let mut plan = self.read_plan(plan_id)?;
        Self::check_episode_generation(expected, &plan)?;
        if plan["delegationOrigin"]["phase"] != "running" {
            return Ok(false);
        }
        self.fail_plan(
            &mut plan,
            WorkerFailure {
                preparation: None,
                code: failure.code,
                detail: &failure.detail,
                diagnostic: failure.matter_failure.as_deref(),
            },
            None,
        )
    }

    fn fail_session_with_receipt(
        &self,
        workspace_id: &str,
        session_id: &str,
        failure: WorkerFailure<'_>,
        holds_lease: bool,
        denied: Option<&peer_runtime::harness::RuntimeDenied>,
    ) -> Result<bool, ProjectError> {
        if !holds_lease {
            return Err(ProjectError::code("LEASE_REQUIRED"));
        }
        let _transition = self.transition_lock()?;
        let Some(mut plan) = self.find_plan_by_session(workspace_id, session_id) else {
            return Ok(false);
        };
        self.fail_plan(&mut plan, failure, denied)
    }

    fn fail_plan(
        &self,
        plan: &mut Value,
        failure: WorkerFailure<'_>,
        denied: Option<&peer_runtime::harness::RuntimeDenied>,
    ) -> Result<bool, ProjectError> {
        if matches!(
            plan["status"].as_str(),
            Some("completed" | "failed" | "cancelled")
        ) || matches!(
            plan["delegationOrigin"]["phase"].as_str(),
            Some("blocked" | "awaiting_outcome")
        ) || plan["delegationOrigin"]["runtimeOutcome"] == "unknown"
        {
            return Ok(false);
        }
        let before_launch = plan["delegationOrigin"]["phase"] == "queued"
            && plan["delegationOrigin"]["runtimeAdmission"].is_null()
            && !self.has_live_episode(plan);
        let at = now_iso();
        plan["status"] = json!("failed");
        plan["updatedAt"] = json!(at);
        plan["delegationOrigin"]["phase"] = json!("failed");
        if failure.code == "worker_runtime_aborted" {
            plan["delegationOrigin"]["runtimeOutcome"] = json!("unknown");
        }
        plan["delegationOrigin"]["error"] = json!(failure.code);
        plan["delegationOrigin"]["errorDetail"] = json!(failure.detail);
        plan["failure"] = json!({
            "code": failure.code,
            "message": failure.detail,
            "at": at,
        });
        if before_launch && plan["delegationOrigin"]["matterId"].is_string() {
            plan["failure"]["launchRejected"] = json!(true);
        }
        use peer_protocol::projection::{CauseCode, FailureFacts, FailureStage};
        let preparation = failure.preparation.or_else(|| {
            denied.map(|_| FailureFacts::new(FailureStage::Admission, CauseCode::AdmissionDenied))
        });
        if let Some(facts) = preparation
            && let Some(diagnostic) = verification::attempt_failure(plan, facts)
        {
            plan["failure"]["failureV1"] = json!(diagnostic);
        }
        if let Some(diagnostic) = failure.diagnostic {
            plan["failure"]["diagnostic"] = json!(diagnostic);
        } else if denied.is_some()
            || external_worker::external(plan)
                && crate::session_projection::frozen_runtime_identity(plan).is_none()
        {
            plan["failure"]["diagnostic"] = json!({
                "failureStage": "preflight",
            });
        }
        if let Some(receipt) = denied {
            plan["failure"]["runtimeAdmission"] = json!(receipt);
        }
        let mut failed_tasks = 0usize;
        if let Some(tasks) = plan["tasks"].as_array_mut() {
            for t in tasks {
                if !matches!(t["status"].as_str(), Some("completed" | "cancelled")) {
                    t["status"] = json!("failed");
                    failed_tasks += 1;
                }
            }
        }
        if let Some(progress) = plan.get_mut("progress").and_then(Value::as_object_mut) {
            progress.insert("failed".to_owned(), json!(failed_tasks));
        }
        plan["runner"]["status"] = json!("failed");
        if let Some(session_id) = plan["delegationOrigin"]["sessionId"].as_str() {
            self.release_path_lease(session_id);
        }
        self.persist_terminal_transition(plan, "worker")?;
        Ok(true)
    }

    fn check_episode_generation(expected: &Value, current: &Value) -> Result<(), ProjectError> {
        let expected = &expected["delegationOrigin"];
        let current = &current["delegationOrigin"];
        if current["workerAdmissionClosed"].is_string()
            && current["workerAdmissionClosed"] == expected["executionGeneration"]
        {
            return Err(ProjectError::code("WORKTREE_FENCED"));
        }
        if current["sessionId"] != expected["sessionId"]
            || current["followUpEpoch"] != expected["followUpEpoch"]
            || current["executionGeneration"] != expected["executionGeneration"]
        {
            return Err(ProjectError::code("session_state_changed"));
        }
        Ok(())
    }

    fn record_episode_error(
        &self,
        plan_id: &str,
        expected: &Value,
        owns_lease: &impl Fn() -> bool,
        cancelled: bool,
        error: peer_runtime::capability::CapabilityError,
    ) -> Result<(), ProjectError> {
        let _transition = self.transition_lock()?;
        if !owns_lease() {
            return Err(ProjectError::code("LEASE_REQUIRED"));
        }
        let mut plan = self.read_plan(plan_id)?;
        Self::check_episode_generation(expected, &plan)?;
        if !cancelled && error.0 != "CANCELLED" {
            self.fail_plan(
                &mut plan,
                WorkerFailure {
                    preparation: None,
                    code: error.0,
                    detail: error
                        .failure_message()
                        .unwrap_or("The host could not run the delegated task."),
                    diagnostic: None,
                },
                None,
            )?;
            return Ok(());
        }
        if matches!(
            plan["status"].as_str(),
            Some("completed" | "failed" | "cancelled")
        ) || plan["delegationOrigin"]["runtimeOutcome"] == "unknown"
        {
            return Ok(());
        }
        let at = now_iso();
        let latest_reason = plan["delegationOrigin"]["cancellation"]["reason"]
            .as_str()
            .map(str::to_owned);
        let cause = external_worker::resolve_worker_cancel_cause(false, latest_reason.as_deref());
        let terminal = if cause == "user_cancelled" {
            "cancelled"
        } else {
            "interrupted"
        };
        plan["status"] = json!(terminal);
        plan["updatedAt"] = json!(at);
        plan["delegationOrigin"]["phase"] = json!(terminal);
        plan["delegationOrigin"]["cancellation"] = json!({
            "operationId": uuid::Uuid::new_v4().to_string(),
            "reason": cause,
            "phase": "completed",
            "requestedAt": at,
            "completedAt": at,
        });
        if terminal == "interrupted" {
            plan["failure"] = json!({
                "code": cause,
                "at": at,
                "diagnostic": {
                    "failureStage": "execution",
                    "failureReasonCode": cause,
                    "deliveryReasonCode": cause,
                },
            });
        }
        if plan["runner"].is_object() {
            plan["runner"]["status"] = json!(terminal);
        }
        if let Some(tasks) = plan["tasks"].as_array_mut() {
            for t in tasks {
                if !matches!(t["status"].as_str(), Some("completed" | "failed")) {
                    t["status"] = json!(terminal);
                }
            }
        }
        self.persist_terminal_transition(&mut plan, "worker")?;
        Ok(())
    }

    /// When spawn could not resolve a catalog, record the model object that
    /// actually started the Worker. A family-only mock is left untouched.
    fn record_launched_worker_model(
        &self,
        plan: &mut Value,
        model: &NativeModel,
    ) -> Result<(), ProjectError> {
        if !worker_slot_is_unspecified(&plan["delegationOrigin"]["modelSelection"]["worker"]) {
            return Ok(());
        }
        let provider_id = model.provider_id();
        let model_id = model.model_id();
        if provider_id.is_empty()
            || provider_id == model.provider()
            || placeholder_model_name(model_id)
        {
            return Ok(());
        }
        let mut raw = json!({
            "providerId": provider_id,
            "modelProviderId": provider_id,
            "modelId": model_id,
            "family": model.provider(),
        });
        if let Some(effort) = model
            .reasoning_effort()
            .filter(|effort| !placeholder_model_name(effort))
        {
            raw["reasoningEffort"] = json!(effort);
        }
        let slot = normalize_model_selection_slot(&raw);
        let plan_id = plan["planId"]
            .as_str()
            .ok_or_else(|| ProjectError::code("INVALID_PLAN"))?
            .to_owned();
        let _guard = self.transition_lock()?;
        let mut latest = self.read_plan(&plan_id)?;
        let current = &latest["delegationOrigin"]["modelSelection"]["worker"];
        if !worker_slot_is_unspecified(current) {
            plan["delegationOrigin"]["modelSelection"]["worker"] = current.clone();
            return Ok(());
        }
        latest["delegationOrigin"]["modelSelection"]["worker"] = slot.clone();
        latest["updatedAt"] = json!(now_iso());
        self.write_plan(&latest)?;
        plan["delegationOrigin"]["modelSelection"]["worker"] = slot;
        Ok(())
    }

    /// Execute one delegated session episode via the existing native `NativeSessionHost`
    /// Execute one delegated session episode via the unified native runtime
    /// (`NativeConversationRuntime` for native-spawned worker sessions, or
    /// `peer_runtime::native_exec::execute_plan` for legacy coordination-bound GoalPlans),
    /// honoring all Grants, Evidence, MCP, Hooks, Skills, Compaction, Billing, and Stop/Recovery invariants.
    #[allow(clippy::too_many_arguments)]
    pub async fn run_session_episode(
        &self,
        workspace_id: &str,
        session_id: &str,
        worker_model: &NativeModel,
        permission: &mut impl PermissionInput,
        max_turns: impl Into<Option<usize>>,
        cancel: &CancellationToken,
        holds_lease: bool,
    ) -> Result<EpisodeOutcome, ProjectError> {
        Box::pin(self.run_session_episode_with_verifier(
            workspace_id,
            session_id,
            worker_model,
            None,
            permission,
            max_turns.into(),
            cancel,
            holds_lease,
        ))
        .await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn run_session_episode_with_verifier(
        &self,
        workspace_id: &str,
        session_id: &str,
        worker_model: &NativeModel,
        verifier_model: Option<&NativeModel>,
        permission: &mut impl PermissionInput,
        max_turns: impl Into<Option<usize>>,
        cancel: &CancellationToken,
        holds_lease: bool,
    ) -> Result<EpisodeOutcome, ProjectError> {
        Box::pin(self.run_session_episode_with_verifier_owned(
            workspace_id,
            session_id,
            Some(worker_model),
            verifier_model,
            permission,
            None,
            max_turns.into(),
            cancel,
            || holds_lease,
        ))
        .await
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn run_session_episode_with_verifier_owned(
        &self,
        workspace_id: &str,
        session_id: &str,
        worker_model: Option<&NativeModel>,
        verifier_model: Option<&NativeModel>,
        permission: &mut impl PermissionInput,
        mut output: Option<&mut dyn peer_runtime::conversation_host::ConversationOutput>,
        max_turns: Option<usize>,
        cancel: &CancellationToken,
        owns_lease: impl Fn() -> bool + Send + Sync,
    ) -> Result<EpisodeOutcome, ProjectError> {
        let mut path_lease_guard = self.path_leases.attach_execution_guard(session_id);
        let holds_lease = owns_lease();
        if !holds_lease {
            return Err(ProjectError::code("LEASE_REQUIRED"));
        }
        let plan = self
            .find_plan_by_session(workspace_id, session_id)
            .ok_or_else(|| ProjectError::code("NOT_FOUND"))?;
        // A stored limit may be user-authorized or from a legacy caller. Keep
        // it unless the caller explicitly supplies a replacement.
        let max_turns = max_turns.or_else(|| {
            plan["delegationOrigin"]["workerTurnLimit"]
                .as_u64()
                .and_then(|limit| usize::try_from(limit).ok())
        });
        let plan_id = plan["planId"]
            .as_str()
            .ok_or_else(|| ProjectError::code("INVALID_PLAN"))?
            .to_owned();
        let _permit = self
            .scheduler
            .global_semaphore()
            .acquire_owned()
            .await
            .map_err(|_| ProjectError::code("SCHEDULER_CLOSED"))?;

        let mut plan = {
            let _transition = self.transition_lock()?;
            if !owns_lease() {
                return Err(ProjectError::code("LEASE_REQUIRED"));
            }
            let mut plan = self.read_plan(&plan_id)?;
            self.check_execution_isolation(&mut plan)?;
            plan
        };
        let episode = {
            let _transition = self.transition_lock()?;
            let latest = self.read_plan(&plan_id)?;
            Self::check_episode_generation(&plan, &latest)?;
            self.authorize_plan(&latest)?;
            self.register_episode(&latest, cancel)?
        };
        let cancel = &episode.0.cancel;
        let owns_lease =
            || !episode.0.closed.load(std::sync::atomic::Ordering::Acquire) && owns_lease();
        let registration = crate::bot_bus::worker(&plan, workspace_id, session_id);
        let Some(_host_resource_permit) = self.scheduler.bus()?.register(registration)? else {
            let _transition = self.transition_lock()?;
            let mut current = self.read_plan(&plan_id)?;
            if owns_lease()
                && current["delegationOrigin"]["phase"] == "running"
                && current["delegationOrigin"]["followUpEpoch"]
                    == plan["delegationOrigin"]["followUpEpoch"]
            {
                current["delegationOrigin"]["phase"] = json!("queued");
                current["status"] = json!("accepted");
                current["updatedAt"] = json!(now_iso());
                self.write_plan(&current)?;
            }
            path_lease_guard.keep_alive();
            return Ok(EpisodeOutcome {
                status: "queued",
                content: String::new(),
                tool_calls: 0,
                stop: json!({"status":"queued","reason":"host_lease_waiting"}),
                failure_detail: None,
                usage: peer_runtime::usage_accounting::RuntimeUsageAccounting::default().snapshot(),
                lifetime_usage: None,
                context_accounting: json!({}),
            });
        };
        if !owns_lease() {
            return Err(ProjectError::code("LEASE_REQUIRED"));
        }
        use peer_runtime::sandbox_runtime::{
            Action, HookPhase, LifecycleIdentity, RuntimeSandboxFacade, digest,
        };
        let generation = plan["executionGeneration"].to_string();
        let dispatch_digest = digest(plan["deliveryBinding"].to_string().as_bytes());
        let pre_dispatch = RuntimeSandboxFacade::check_hook(
            &self.data_home,
            LifecycleIdentity {
                run: &plan_id,
                attempt: session_id,
                lease: &generation,
                effect: session_id,
            },
            HookPhase::PreDispatch,
            dispatch_digest,
            Action::Dispatch,
            cancel,
        );
        if let Err(error) = pre_dispatch {
            let error = peer_runtime::capability::CapabilityError(error);
            self.record_episode_error(&plan_id, &plan, &owns_lease, cancel.is_cancelled(), error)?;
            return Err(error.into());
        }
        let is_legacy_coordinated = plan["delegationOrigin"]["coordinationBinding"].is_object();
        let mut worker_lease = None;
        let (mut outcome, worker_conv_id) = if external_worker::external(&plan)
            && !is_legacy_coordinated
        {
            let outcome = Box::pin(self.run_external_worker(
                &plan,
                (workspace_id, session_id),
                &mut worker_lease,
                permission,
                output.as_mut().map(|port| {
                    &mut **port as &mut dyn peer_runtime::conversation_host::ConversationOutput
                }),
                cancel,
                &owns_lease,
            ))
            .await?;
            if matches!(
                outcome.status,
                "awaiting_outcome" | "queued" | "waiting_agent"
            ) {
                if matches!(outcome.status, "queued" | "waiting_agent") {
                    path_lease_guard.keep_alive();
                }
                return Ok(outcome);
            }
            (outcome, Some(session_id.to_owned()))
        } else if is_legacy_coordinated {
            let outcome = match Box::pin(execute_plan(
                &self.data_home,
                &plan_id,
                permission,
                max_turns,
                cancel,
            ))
            .await
            {
                Ok(out) => out,
                Err(err) => {
                    self.record_episode_error(
                        &plan_id,
                        &plan,
                        &owns_lease,
                        cancel.is_cancelled(),
                        err,
                    )?;
                    return Err(err.into());
                }
            };
            (outcome, None)
        } else {
            let worker_model =
                worker_model.ok_or_else(|| ProjectError::code("WORKER_MODEL_UNAVAILABLE"))?;
            let target_ws = match plan["targetWorkspacePath"]
                .as_str()
                .or_else(|| plan["originWorkspacePath"].as_str())
                .map(PathBuf::from)
            {
                Some(path) => path,
                None => {
                    let _ = self.fail_session(
                        workspace_id,
                        session_id,
                        "WORKSPACE_NOT_FOUND",
                        "Missing targetWorkspacePath on plan",
                        holds_lease,
                    );
                    return Err(ProjectError::code("WORKSPACE_NOT_FOUND"));
                }
            };
            if !target_ws.exists() {
                let detail = format!("Workspace path does not exist: {}", target_ws.display());
                let _ = self.fail_session(
                    workspace_id,
                    session_id,
                    "WORKSPACE_NOT_FOUND",
                    &detail,
                    holds_lease,
                );
                return Err(ProjectError::new("WORKSPACE_NOT_FOUND", detail));
            }
            self.record_launched_worker_model(&mut plan, worker_model)?;
            // The session follows the Bot's current policy on every call. A
            // policy that cannot be read fails the session rather than falling
            // back to another level (ADR101 §2.3, §6.1, §6.3).
            let access = match delegated_access(&self.data_home, workspace_id) {
                Ok(access) => access,
                Err(error) => {
                    let _ = self.fail_session(
                        workspace_id,
                        session_id,
                        error.code,
                        &error.detail,
                        holds_lease,
                    );
                    return Err(error);
                }
            };
            let interactive_available = self.is_interactive_publishing_available();
            let interactive_bridge = interactive_available
                .then(|| self.interactive_bridge())
                .flatten();
            let mut session_profile = match resolve_work_session_profile_with_interactive(
                &plan,
                "worker",
                interactive_bridge.is_some(),
            ) {
                Some(p) => p,
                None => {
                    let _ = self.fail_session(
                        workspace_id,
                        session_id,
                        "INVALID_PLAN",
                        "Invalid work session profile",
                        holds_lease,
                    );
                    return Err(ProjectError::code("INVALID_PLAN"));
                }
            };
            let profile = self.profiles.read_strict(workspace_id)?;
            let frozen_runtime = Box::pin(self.worker_runtime_identity(
                &plan,
                profile.as_ref(),
                worker_model,
                &owns_lease,
            ))
            .await?;
            let bot_cap_policy = profile.and_then(|p| p.capability_policy);
            crate::extend_worker_allowlist_with_bot_capabilities(
                &self.data_home,
                &target_ws,
                bot_cap_policy.as_ref(),
                &mut session_profile,
            );
            if plan["handoffRepair"]["targetTip"].is_string() {
                // A repair may edit the managed tree. The scoped task commit provider
                // below is its only Git write surface, including under FullLocal.
                session_profile.allowlist.retain(|cap| {
                    matches!(
                        cap.as_str(),
                        "local.file.read"
                            | "local.file.search"
                            | "local.file.list"
                            | "local.file.write"
                            | "local.file.edit"
                            | "local.git.query"
                            | "local.search.aggregate"
                            | "local.image.read"
                            | "local.tool-result.read"
                    )
                });
            }
            let worker_cap_overrides = bot_cap_policy
                .as_ref()
                .map(|p| peer_runtime::conversation_host::CapabilityOverrides {
                    enabled_skill_ids: p.enabled_skill_ids.clone(),
                    disabled_skill_ids: p.disabled_skill_ids.clone(),
                    enabled_mcp_ids: p.enabled_mcp_ids.clone(),
                    disabled_mcp_ids: p.disabled_mcp_ids.clone(),
                })
                .unwrap_or_default();
            let goal = crate::direct_handoff::task_text(plan["goal"].as_str().unwrap_or(""));
            let mut prompt = format!(
                "Delegated Task: {}\n\nObjective:\n{}\n",
                plan["title"].as_str().unwrap_or(""),
                goal
            );
            if let Some(criteria) = plan["successCriteria"].as_array()
                && !criteria.is_empty()
            {
                prompt.push_str("\nSuccess Criteria:\n");
                for c in criteria {
                    let desc = c["description"].as_str().unwrap_or("");
                    let kind = c["kind"].as_str().unwrap_or("manual");
                    prompt.push_str(&format!("- [{kind}] {desc}\n"));
                }
            }
            let effective_max_turns = max_turns.map(|limit| {
                limit.saturating_sub(
                    plan["delegationOrigin"]["workerTurnsUsed"]
                        .as_u64()
                        .unwrap_or(0) as usize,
                )
            });
            if let Some(remaining) = effective_max_turns {
                if remaining == 0 {
                    return Err(ProjectError::code("worker_budget_exhausted"));
                }
                prompt.push_str(&format!("\nTurn budget: {remaining} turns.\n"));
            }
            let anchor_ids: Vec<String> = plan["delegationOrigin"]["anchorMessageIds"]
                .as_array()
                .map(|arr| {
                    arr.iter()
                        .filter_map(Value::as_str)
                        .map(str::to_owned)
                        .collect()
                })
                .unwrap_or_default();
            let input_attachments = if plan["delegationOrigin"]["startedFreshFollowUp"] == true {
                self.conversations
                    .read_committed_message(session_id, &format!("brief-{session_id}"))
                    .ok()
                    .and_then(|source| source.history.messages.into_iter().next())
                    .and_then(|message| message["attachments"].as_array().cloned())
                    .unwrap_or_default()
            } else if let (Some(parent_cid), false) = (
                plan["delegationOrigin"]["parentConversationId"].as_str(),
                anchor_ids.is_empty(),
            ) {
                self.conversations
                    .fold_committed(parent_cid, Vec::new, |rows, message, _| {
                        if message["id"]
                            .as_str()
                            .is_some_and(|id| anchor_ids.iter().any(|anchor| anchor == id))
                        {
                            rows.push(message);
                        }
                        Ok(())
                    })
                    .ok()
                    .and_then(|(rows, _)| {
                        crate::attachments::attachments_from_messages_persisted(&rows, &anchor_ids)
                            .ok()
                    })
                    .unwrap_or_default()
            } else {
                Vec::new()
            };
            let continuation = if plan["delegationOrigin"]["continueWorkerConversation"] == true {
                let continuation = self
                    .load_worker_checkpoint(&plan)?
                    .filter(|run| {
                        run.attribution["providerName"] == worker_model.provider()
                            && run.attribution["model"] == worker_model.model_id()
                    })
                    .ok_or_else(|| ProjectError::code("worker_checkpoint_unavailable"))?;
                prompt = match plan["delegationOrigin"]["followUpPrompt"].as_str() {
                    Some(_) => "Continue on your existing work and workspace using the latest follow-up instruction recorded above. Do not redo already completed steps unless asked.".to_owned(),
                    None => "Continue the existing delegated task using the recorded work and any answer from the parent project agent. Preserve its original scope and account for effects already completed.".to_owned(),
                };
                Some(continuation)
            } else {
                None
            };
            let can_publish_interactive = session_profile
                .allowlist
                .iter()
                .any(|c| c == INTERACTIVE_PUBLISH_CAPABILITY);
            let can_inspect_interactive = session_profile
                .allowlist
                .iter()
                .any(|c| c == INTERACTIVE_INSPECT_CAPABILITY);
            let mut extra_providers: Vec<Box<dyn CapabilityProvider>> = Vec::new();
            if let Some(matter_id) = plan["delegationOrigin"]["matterId"].as_str() {
                extra_providers.push(Box::new(
                    crate::matter::tools::WorkerMatterReadProvider::new(
                        self.data_home.clone(),
                        workspace_id.to_owned(),
                        matter_id.to_owned(),
                    ),
                ));
            }
            if !session_profile.read_only
                && plan["deliveryBinding"]["executionIsolation"] == "worktree"
                && session_profile.allowlist.iter().any(|capability| {
                    matches!(capability.as_str(), "local.file.write" | "local.file.edit")
                })
            {
                session_profile
                    .allowlist
                    .push(worktree::TASK_COMMIT_CAPABILITY.into());
                extra_providers.push(Box::new(worktree::TaskCommitProvider::new(
                    self.worktrees.clone(),
                    plan["deliveryBinding"].clone(),
                    &frozen_runtime,
                )));
            }
            let mut context_extensions: Vec<Value> = Vec::new();
            let origin = &plan["delegationOrigin"];
            if let Some(pack) = origin.get("contextHandoffPack")
                && origin["followUpEpoch"].as_u64().unwrap_or(0) == 0
            {
                let pack = serde_json::from_value(pack.clone())
                    .map_err(|_| ProjectError::code("HANDOFF_PACK_INVALID"))?;
                let content = peer_runtime::context_handoff::context_handoff_prompt(&pack)
                    .map_err(ProjectError::code)?;
                context_extensions.push(json!({
                    "id":"cross-runtime-handoff",
                    "title":"Peer Core runtime handoff",
                    "sourceKind":"runtime",
                    "trust":"untrusted",
                    "layer":"L7_CONTINUITY",
                    "content":content,
                }));
            }
            let follow_up = origin["followUpPrompt"].as_str();
            let follow_up_handoff = serde_json::from_value(origin["followUpDirectHandoff"].clone())
                .ok()
                .or_else(|| split_legacy_handoff(follow_up?).map(|(_, facts)| facts));
            let binding = &plan["deliveryBinding"];
            for (id, facts) in [
                (
                    "delegation-opening-handoff",
                    crate::direct_handoff::task_handoff(&plan),
                ),
                ("delegation-follow-up-handoff", follow_up_handoff),
            ] {
                if let Some(facts) = facts {
                    context_extensions
                        .push(crate::direct_handoff::model_context(id, facts, binding));
                }
            }
            if let Some(bridge) = interactive_bridge
                && (can_publish_interactive || can_inspect_interactive)
                && let (Some(parent_cid), Some(plan_cid)) = (
                    plan["delegationOrigin"]["parentConversationId"].as_str(),
                    plan["conversationId"].as_str(),
                )
            {
                let epoch = plan["delegationOrigin"]["executionGeneration"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .unwrap_or(&plan_id)
                    .to_owned();
                extra_providers.push(Box::new(WorkSessionInteractiveProvider::new(
                    WorkSessionInteractiveContext {
                        data_home: self.data_home.clone(),
                        owner: InteractiveOwner {
                            workspace_id: workspace_id.to_owned(),
                            conversation_id: parent_cid.to_owned(),
                        },
                        plan_id: plan_id.clone(),
                        session_id: session_id.to_owned(),
                        plan_conversation_id: plan_cid.to_owned(),
                        execution_epoch: epoch,
                        role: "session_worker".to_owned(),
                        can_publish: can_publish_interactive,
                        bridge: Arc::clone(&bridge),
                        on_published: None,
                    },
                )));
                context_extensions.push(interactive_context_extension(
                    Some(bridge.as_ref()),
                    can_publish_interactive,
                ));
            }
            let precreated_worker_cid: Option<String> = if continuation.is_none() {
                let canonical_ws =
                    fs::canonicalize(&target_ws).unwrap_or_else(|_| target_ws.clone());
                let conv_title = plan["title"]
                    .as_str()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or("Delegated task");
                let created_at = now_iso();
                let created = self
                    .conversations
                    .create_with_model(
                        &NewConversation {
                            title: conv_title,
                            workspace_path: canonical_ws.to_str(),
                            mode: RuntimeMode::Chat.as_str(),
                            created_at: &created_at,
                        },
                        None,
                        None,
                    )
                    .ok()
                    .and_then(|v| v["id"].as_str().map(str::to_owned));
                if let Some(ref wcid) = created
                    && let Ok(_guard) = self.transition_lock()
                    && let Ok(mut live_plan) = self.read_plan(&plan_id)
                    && !matches!(
                        derive_session_status(&live_plan).as_str(),
                        "accepted" | "cancelled" | "paused" | "superseded" | "awaiting_outcome"
                    )
                {
                    live_plan["delegationOrigin"]["workerConversationId"] = json!(wcid);
                    live_plan["updatedAt"] = json!(now_iso());
                    let _ = self.write_plan(&live_plan);
                }
                created
            } else {
                None
            };
            let mailbox = ConversationStore::new(&self.data_home);
            let plan_path = self.plan_file(&plan_id);
            let plan_home = self.data_home.clone();
            let current_id = plan_id.clone();
            let expected_run = plan["checkpointRun"].clone();
            let read_current = move || {
                let current = Self::load_current_plan(&plan_home, &current_id, &plan_path)
                    .map_err(|_| {
                        peer_runtime::capability::CapabilityError("delegation_plan_unavailable")
                    })?;
                if current["checkpointRun"] != expected_run {
                    return Err(peer_runtime::capability::CapabilityError(
                        "session_state_changed",
                    ));
                }
                Ok(current)
            };
            let read_inputs = read_current.clone();
            let mailbox_id = plan["conversationId"]
                .as_str()
                .unwrap_or(session_id)
                .to_owned();
            let epoch = plan["delegationOrigin"]["followUpEpoch"]
                .as_u64()
                .unwrap_or(0);
            if let Some(checkpoint) = &continuation
                && plan["delegationOrigin"]["pendingSteerEpoch"] == epoch
            {
                // A committed steer stays in the Worker's history, but the
                // host context attached to it must be rebuilt from the mailbox.
                let (through, _) = mailbox.fold_committed(
                    &checkpoint.identity.conversation_id,
                    || 0,
                    |through, row, _| {
                        if row["followUpEpoch"] == epoch {
                            *through = (*through).max(row["steerSeq"].as_u64().unwrap_or(0));
                        }
                        Ok(())
                    },
                )?;
                let inputs = crate::committed_steers(&mailbox, &mailbox_id, epoch, 0, through)?;
                context_extensions.extend(inputs.into_iter().filter_map(|mut message| {
                    crate::direct_handoff::steer_context(&mut message, binding)
                }));
            }
            let success_criteria = plan["successCriteria"]
                .as_array()
                .into_iter()
                .flatten()
                .enumerate()
                .map(|(index, criterion)| DelegatedCriterionFact {
                    id: criterion["id"]
                        .as_str()
                        .filter(|id| !id.is_empty())
                        .map(str::to_owned)
                        .unwrap_or_else(|| format!("c-{}", index + 1)),
                    kind: criterion["kind"].as_str().unwrap_or("manual").to_owned(),
                    description: criterion["description"].as_str().unwrap_or("").to_owned(),
                })
                .collect();
            let contract = DelegatedTaskContract {
                session_id: session_id.to_owned(),
                plan_id: Some(plan_id.clone()),
                title: plan["title"].as_str().unwrap_or("").to_owned(),
                goal: goal.to_owned(),
                success_criteria,
                read_only: session_profile.read_only,
                follow_up_epoch: epoch,
                follow_up_prompt: follow_up
                    .map(crate::direct_handoff::task_text)
                    .map(str::to_owned),
                turn_budget: effective_max_turns,
                runtime_spec: origin
                    .get("runtimeSpec")
                    .cloned()
                    .map(serde_json::from_value)
                    .transpose()
                    .map_err(|_| ProjectError::code("invalid_runtime_binding"))?,
                matter_id: origin["matterId"].as_str().map(str::to_owned),
            };
            let image_home = self.data_home.clone();
            let image_workspace = workspace_id.to_owned();
            let file_home = self.data_home.clone();
            let file_workspace = workspace_id.to_owned();
            let input_generation = plan["delegationOrigin"]["executionGeneration"].clone();
            let is_full_local = access
                .snapshot()
                .ok()
                .is_some_and(|(level, _)| level == peer_protocol::LocalAccessLevel::FullLocal);
            let mut runtime = NativeConversationRuntime::new(&self.data_home, access)
                .with_capability_overrides(worker_cap_overrides)
                .with_delegated_contract(contract)
                .with_worker_runtime(
                    frozen_runtime.clone(),
                    workspace_id,
                    origin["matterId"].as_str(),
                )
                .with_delegated_attachments(input_attachments, move |attachment| {
                    crate::attachments::resolve_workspace_image_data_url(
                        &image_home,
                        &image_workspace,
                        attachment,
                    )
                })
                .with_delegated_file_resolver(move |attachment| {
                    crate::attachments::resolve_workspace_file_attachment_path(
                        &file_home,
                        &file_workspace,
                        attachment,
                    )
                    .map(|path| path.to_string_lossy().into_owned())
                })
                .with_delegated_inputs(move |after| {
                    let plan = read_inputs()?;
                    let origin = &plan["delegationOrigin"];
                    if origin["followUpEpoch"].as_u64().unwrap_or(0) != epoch
                        || origin["executionGeneration"] != input_generation
                    {
                        return Err(peer_runtime::capability::CapabilityError(
                            "session_state_changed",
                        ));
                    }
                    if origin["pendingSteerEpoch"]
                        .as_u64()
                        .is_some_and(|pending| pending != epoch)
                    {
                        return Ok(Vec::new());
                    }
                    let through = origin["pendingSteerSeq"].as_u64().unwrap_or(0);
                    if through <= after {
                        return Ok(Vec::new());
                    }
                    let pending =
                        crate::committed_steers(&mailbox, &mailbox_id, epoch, after, through)
                            .map_err(|e| peer_runtime::capability::CapabilityError(e.code()))?;
                    Ok(pending
                        .into_iter()
                        .map(|mut message| {
                            let model_context = crate::direct_handoff::steer_context(
                                &mut message,
                                &plan["deliveryBinding"],
                            );
                            DelegatedInput {
                                message,
                                model_context,
                            }
                        })
                        .collect())
                });
            if let Some(worker) = self.parent_coordination_worker(
                &plan,
                continuation
                    .as_ref()
                    .map(|run| run.identity.conversation_id.as_str())
                    .or(precreated_worker_cid.as_deref()),
                &target_ws,
            ) {
                let worker = Arc::new(worker);
                let gate = Arc::clone(&worker);
                runtime = runtime
                    .with_delegated_action_gate(move || gate.check_action())
                    .with_parent_notice_handler(move |call, payload| worker.notify(call, payload));
            }
            if !session_profile.read_only
                && let Some(root) = plan["deliveryBinding"]["executionRoot"].as_str()
            {
                let binding = plan["deliveryBinding"].clone();
                let generation = plan["delegationOrigin"]["executionGeneration"].clone();
                runtime = runtime.with_verified_delivery_scope(Path::new(root), &plan_id)?;
                if binding["executionIsolation"] == "worktree"
                    && let Some(repository) = binding["repoRoot"].as_str()
                {
                    runtime = runtime.with_task_repository(Path::new(repository))?;
                }
                if let Some(origin) = plan["originWorkspacePath"].as_str() {
                    runtime = runtime.with_verified_read_root(Path::new(origin));
                }
                if is_full_local
                    && !self.is_managed_bot_workspace(
                        workspace_id,
                        plan["originWorkspacePath"]
                            .as_str()
                            .map(Path::new)
                            .or(Some(Path::new(root))),
                    )
                {
                    runtime = runtime.with_external_non_protected_reads(true);
                }
                runtime = runtime.with_delegated_action_gate(move || {
                    use peer_runtime::capability::CapabilityError;
                    let current = read_current()?;
                    let origin = &current["delegationOrigin"];
                    if current["deliveryBinding"] != binding
                        || origin["executionGeneration"] != generation
                        || origin["followUpEpoch"].as_u64().unwrap_or(0) != epoch
                        || origin["phase"] != "running"
                        || origin["supersededBy"].is_string()
                        || origin["cancellation"].is_object()
                        || !current["worktreeOperation"].is_null()
                    {
                        return Err(CapabilityError("write_scope_changed"));
                    }
                    Ok(())
                });
            }
            session_profile
                .allowlist
                .retain(|cap| !cap.starts_with("local.memory."));
            if let Some(id) = origin["memorySnapshotId"].as_str() {
                let home = self.data_home.clone();
                let ws = workspace_id.to_owned();
                let binding = std::path::PathBuf::from(
                    plan["originWorkspacePath"]
                        .as_str()
                        .ok_or_else(|| ProjectError::code("invalid_workspace"))?,
                );
                let plan = plan_id.clone();
                let session = session_id.to_owned();
                let id = id.to_owned();
                // Pre-2.0 snapshots have no admitted reference set. Their historical bodies stay local.
                if origin["governedMemorySnapshot"] == true {
                    let (_, data) =
                        crate::memory::worker::resolve(&home, &ws, &binding, &plan, &session, &id)?;
                    if !data.is_empty() {
                        let db = crate::memory::proposal::existing_governance(&home)?;
                        let scope = crate::bot_memory_scope(&home, &ws)?;
                        let frozen = db
                            .snapshot(&scope, &id)
                            .map_err(|e| ProjectError::code(e.as_str()))?
                            .ok_or_else(|| ProjectError::code("worker_memory_unavailable"))?;
                        if let Some(matter) = origin["matterId"].as_str() {
                            crate::matter::MatterService::new(&home)
                                .bind_worker_memory(&ws, matter, &frozen.payload.refs)
                                .map_err(|_| ProjectError::code("worker_memory_unavailable"))?;
                        }
                        let expected = data.clone();
                        runtime = runtime.with_delegated_memory(
                            data,
                            move || {
                                let (gate, live) = crate::memory::worker::resolve(
                                    &home, &ws, &binding, &plan, &session, &id,
                                )
                                .map_err(|_| {
                                    peer_runtime::model::ModelError::new(
                                        "worker_memory_unavailable",
                                    )
                                })?;
                                if expected != live {
                                    return Err(peer_runtime::model::ModelError::new(
                                        "worker_memory_changed",
                                    ));
                                }
                                Ok(Box::new(gate))
                            },
                            move || {
                                let at = crate::parse_iso_ms(&crate::now_iso()).unwrap_or_default();
                                for reference in &frozen.payload.refs {
                                    db.record_attribution(
                                        reference,
                                        &frozen.id,
                                        "auto_injected",
                                        at,
                                    )
                                    .map_err(|_| {
                                        peer_runtime::model::ModelError::new(
                                            "worker_memory_receipt_failed",
                                        )
                                    })?;
                                }
                                Ok(())
                            },
                        );
                    }
                }
            }
            worker_lease = self.start_bound_worker_lease(&plan, cancel)?;
            let conv_res = Box::pin(
                runtime.execute_leased_worker(
                    &ConversationOptions {
                        workspace: &target_ws,
                        conversation_id: continuation
                            .as_ref()
                            .map(|run| run.identity.conversation_id.as_str())
                            .or(precreated_worker_cid.as_deref()),
                        resume_from: continuation.as_ref(),
                        prompt: &prompt,
                        image_paths: &[],
                        provider_id: worker_model.provider(),
                        mode: RuntimeMode::Chat,
                        effort:
                            plan["delegationOrigin"]["modelSelection"]["worker"]["reasoningEffort"]
                                .as_str()
                                .unwrap_or("default"),
                        persist_model_selection: false,
                        allowlist: Some(&session_profile.allowlist),
                        max_turns: effective_max_turns,
                    },
                    worker_model,
                    permission,
                    output.as_mut().map(|port| {
                        &mut **port as &mut dyn peer_runtime::conversation_host::ConversationOutput
                    }),
                    cancel,
                    extra_providers,
                    context_extensions,
                    &owns_lease,
                ),
            )
            .await;
            let mut conv_out = match conv_res {
                Ok(out) => out,
                Err(err) => {
                    self.record_episode_error(
                        &plan_id,
                        &plan,
                        &owns_lease,
                        cancel.is_cancelled(),
                        err,
                    )?;
                    return Err(err.into());
                }
            };
            if let Some(error) = &conv_out.model_error
                && let Some(receipt) = crate::runtime_binding::interruption(
                    &self.data_home,
                    worker_model.provider_id(),
                    &frozen_runtime,
                    &conv_out.session_id,
                    origin["matterId"].as_str(),
                    error,
                )
            {
                let _guard = self.transition_lock()?;
                let mut latest = self.read_plan(&plan_id)?;
                if owns_lease()
                    && latest["delegationOrigin"]["runtimeAdmission"]["identity"]["attemptId"]
                        == frozen_runtime.attempt_id
                {
                    latest["delegationOrigin"]["usageInterruption"] = receipt;
                    self.write_plan(&latest)?;
                }
            }
            if conv_out.error == Some("execution_resource_waiting") {
                let _transition = self.transition_lock()?;
                let mut current = self.read_plan(&plan_id)?;
                if owns_lease()
                    && current["delegationOrigin"]["phase"] == "running"
                    && current["delegationOrigin"]["followUpEpoch"]
                        == plan["delegationOrigin"]["followUpEpoch"]
                {
                    current["delegationOrigin"]["phase"] = json!("queued");
                    current["status"] = json!("accepted");
                    current["updatedAt"] = json!(now_iso());
                    self.write_plan(&current)?;
                }
                path_lease_guard.keep_alive();
                return Ok(EpisodeOutcome {
                    status: "queued",
                    content: String::new(),
                    tool_calls: 0,
                    stop: json!({"status":"queued","reason":"execution_resource_waiting"}),
                    failure_detail: None,
                    usage: conv_out.usage,
                    lifetime_usage: conv_out.lifetime_usage,
                    context_accounting: json!({}),
                });
            }
            if conv_out.error == Some("agent_loop_exhausted")
                && !conv_out.exhausted_after_input_rejection
                && !cancel.is_cancelled()
                && effective_max_turns.is_some_and(|limit| limit >= 2)
            {
                let wrap_prompt = "You have reached the tool-turn limit for this delegated task. Tools are now disabled. Write your concise, factual final report directly in plain text summarizing only verified edits, file checks, and command results observed in this session (clearly note anything still unverified). Do not emit tool-call markup.";
                if let Ok(wrap_out) = Box::pin(runtime.execute_delegated(
                    &ConversationOptions {
                        workspace: &target_ws,
                        conversation_id: Some(&conv_out.session_id),
                        resume_from: None,
                        prompt: wrap_prompt,
                        image_paths: &[],
                        provider_id: worker_model.provider(),
                        mode: RuntimeMode::Chat,
                        effort: "default",
                        persist_model_selection: false,
                        allowlist: Some(&[]),
                        max_turns: Some(1),
                    },
                    worker_model,
                    permission,
                    cancel,
                ))
                .await
                {
                    let cleaned = peer_runtime::tool_markup::strip_literal_tool_call_blocks(
                        &wrap_out.content,
                    );
                    if wrap_out.error.is_none() && !cleaned.trim().is_empty() {
                        conv_out.content = cleaned.trim().to_owned();
                        conv_out.error = None;
                        conv_out.failure_detail = None;
                        conv_out.turns = conv_out.turns.saturating_add(wrap_out.turns);
                        if wrap_out.lifetime_usage.is_some() {
                            conv_out.lifetime_usage = wrap_out.lifetime_usage;
                        }
                    }
                }
            }
            let question = conv_out.parent_question;
            let is_cancelled_exit = cancel.is_cancelled() || conv_out.error == Some("CANCELLED");
            let lease_was_lost = worker_lease.as_ref().is_some_and(|l| l.token().is_none());
            let has_question = question.is_some();
            let mut stop = json!({"error": conv_out.error, "parentQuestion": question.map(|q| {
                json!({"id": q.call_id, "text": q.question, "payload":q.payload})
            })});
            let status: &'static str = if is_cancelled_exit {
                let latest_reason = self
                    .read_plan(&plan_id)
                    .ok()
                    .and_then(|p| {
                        p["delegationOrigin"]["cancellation"]["reason"]
                            .as_str()
                            .map(str::to_owned)
                    })
                    .or_else(|| {
                        plan["delegationOrigin"]["cancellation"]["reason"]
                            .as_str()
                            .map(str::to_owned)
                    });
                let cause = external_worker::resolve_worker_cancel_cause(
                    lease_was_lost,
                    latest_reason.as_deref(),
                );
                stop["failureReasonCode"] = json!(cause);
                if cause == "user_cancelled" {
                    "cancelled"
                } else {
                    "interrupted"
                }
            } else {
                match conv_out.error {
                    None if has_question => "waiting_agent",
                    None => "completed",
                    Some(_) => "failed",
                }
            };
            stop["status"] = json!(status);
            (
                EpisodeOutcome {
                    status,
                    content: conv_out.content,
                    tool_calls: conv_out.turns,
                    stop,
                    failure_detail: conv_out.failure_detail,
                    usage: conv_out.usage,
                    lifetime_usage: conv_out.lifetime_usage,
                    context_accounting: json!({}),
                },
                Some(conv_out.session_id),
            )
        };

        let at = now_iso();
        // Declare before the transition guard so even unwinding releases the lock before
        // verifier cleanup runs. Keep it registered through the final plan write.
        let verification;
        let mut transition = Some(self.transition_lock()?);
        if let Ok(mut updated) = self.read_plan(&plan_id) {
            if !owns_lease() {
                return Err(ProjectError::code("LEASE_REQUIRED"));
            }
            Self::check_episode_generation(&plan, &updated)?;
            if let Some(waiting) = self.coordination_stopped_episode(&updated) {
                path_lease_guard.keep_alive();
                return Ok(EpisodeOutcome {
                    status: waiting,
                    stop: json!({"status":waiting}),
                    ..outcome
                });
            }

            let derived_status = derive_session_status(&updated);
            if matches!(
                derived_status.as_str(),
                "accepted" | "cancelled" | "paused" | "superseded"
            ) {
                if derived_status == "paused" {
                    path_lease_guard.keep_alive();
                }
                return Ok(outcome);
            }
            // A steer may arrive after the last provider response, but before
            // this episode acquires the state-transition lock. Keep that input
            // on the same Worker instead of settling an obsolete result.
            let origin = &updated["delegationOrigin"];
            let committed_already = origin["terminalEvent"]["payload"]["followUpEpoch"].as_u64()
                == Some(origin["followUpEpoch"].as_u64().unwrap_or(0))
                && matches!(
                    updated["status"].as_str(),
                    Some("completed" | "failed" | "cancelled" | "interrupted")
                );
            if committed_already {
                return Ok(outcome);
            }
            if outcome.status == "completed"
                && origin["pendingSteerEpoch"].as_u64()
                    == Some(origin["followUpEpoch"].as_u64().unwrap_or(0))
                && let Some(seq) = origin["pendingSteerSeq"].as_u64()
                && let Some(conversation) = worker_conv_id.as_deref()
                && self.load_worker_checkpoint(&updated)?.is_some()
                && !self
                    .conversations
                    .fold_committed(
                        conversation,
                        || false,
                        |found, row, _| {
                            *found |= row["followUpEpoch"] == origin["pendingSteerEpoch"]
                                && row["steerSeq"] == seq;
                            Ok(())
                        },
                    )?
                    .0
            {
                updated["delegationOrigin"]["continueWorkerConversation"] = json!(true);
                updated["delegationOrigin"]["phase"] = json!("queued");
                updated["runner"]["status"] = json!("running");
                updated["updatedAt"] = json!(at);
                self.write_plan(&updated)?;
                if updated["delegationOrigin"]["matterId"].is_null() {
                    self.emit_event(
                        workspace_id,
                        "session_resumed",
                        session_id,
                        json!({"planId": plan_id}),
                    );
                }
                path_lease_guard.keep_alive();
                return Ok(outcome);
            }
            let turns_used = updated["delegationOrigin"]["workerTurnsUsed"]
                .as_u64()
                .unwrap_or(0)
                .saturating_add(outcome.tool_calls as u64);
            updated["delegationOrigin"]["workerTurnsUsed"] = json!(turns_used);
            updated["delegationOrigin"]["workerTurnLimit"] = json!(max_turns);
            if let Some(conversation) = worker_conv_id.as_deref() {
                self.bind_browser_review(&mut updated, conversation)?;
            }
            if outcome.status == "waiting_agent" {
                if let Some(ref wcid) = worker_conv_id {
                    updated["delegationOrigin"]["workerConversationId"] = json!(wcid);
                }
                let question = &outcome.stop["parentQuestion"];
                if self.parent_coordination.is_some() {
                    self.commit_worker_question(
                        &mut updated,
                        question,
                        worker_lease
                            .as_ref()
                            .and_then(external_worker::WorkerRunLease::token),
                    )?;
                    path_lease_guard.keep_alive();
                    return Ok(outcome);
                }
                updated["delegationOrigin"]["agentWaitMessageId"] = question["id"].clone();
                updated["delegationOrigin"]["agentWaitQuestion"] = question["text"].clone();
                updated["runner"]["status"] = json!("blocked");
                updated["runner"]["blockedReason"] = json!("waiting_parent_agent");
                updated["updatedAt"] = json!(at);
                self.write_plan(&updated)?;
                if updated["delegationOrigin"]["matterId"].is_null() {
                    self.emit_event(
                        workspace_id,
                        "worker_question",
                        session_id,
                        json!({
                            "planId": plan_id,
                            "requestId": question["id"],
                            "question": question["text"],
                        }),
                    );
                }
                path_lease_guard.keep_alive();
                return Ok(outcome);
            }
            let mut final_status = match outcome.status {
                "completed" => "completed",
                "cancelled" => "cancelled",
                "interrupted" => "interrupted",
                _ => "failed",
            };
            updated["updatedAt"] = json!(at);
            updated["delegationOrigin"]["lastWorkerOutput"] = json!(outcome.content);
            let origin = &mut updated["delegationOrigin"];
            origin["workerDiagnostic"] = outcome.stop["workerDiagnostic"].clone();
            if outcome.stop["outputExceededLimit"] == true {
                origin["outputExceededLimit"] = json!(true);
            }
            if !outcome.stop["overflowArtifactRef"].is_null() {
                origin["overflowArtifactRef"] = outcome.stop["overflowArtifactRef"].clone();
            }
            let external = external_worker::external(&updated);
            let is_matter = updated["delegationOrigin"]["matterId"].is_string();
            let mut delivery_failure = None;
            if external && is_matter {
                if let Some(origin) = updated["delegationOrigin"].as_object_mut() {
                    for field in [
                        "reportPath",
                        "reportBytes",
                        "reportVersion",
                        "diffPath",
                        "diffSummary",
                    ] {
                        origin.remove(field);
                    }
                }
                match crate::matter::spec_files::project_external_delivery(
                    &self.data_home,
                    workspace_id,
                    &mut updated,
                ) {
                    Ok(true) => {}
                    Ok(false) => {
                        if let Err(reason) = crate::matter::spec_files::record_external_worker_diff(
                            &self.data_home,
                            workspace_id,
                            &mut updated,
                        ) {
                            updated["delegationOrigin"]["diffError"] = json!(reason);
                        }
                        if final_status == "completed" {
                            delivery_failure = Some((
                                "artifact_invalid",
                                crate::matter::spec_files::MISSING_DELIVERY.to_owned(),
                            ));
                        }
                    }
                    Err(reason) => {
                        outcome.stop["failureReasonCode"] = json!(reason);
                        delivery_failure =
                            Some(("matter_delivery_persist_failed", reason.to_owned()))
                    }
                }
            } else {
                peer_runtime::model::notify_phase(peer_runtime::model::RequestPhase::Settling);
                crate::matter::record_worker_delivery(
                    &self.data_home,
                    &mut updated,
                    &outcome.content,
                );
                if final_status == "completed" {
                    if let Err(detail) = crate::matter::ensure_matter_delivery(
                        &self.data_home,
                        &updated,
                        &outcome.content,
                    ) {
                        delivery_failure = Some(("artifact_invalid", detail));
                    } else if ["reportError", "reportRegisterError"]
                        .iter()
                        .any(|field| updated["delegationOrigin"][field].is_string())
                    {
                        delivery_failure = Some((
                            "matter_delivery_persist_failed",
                            "The host could not publish the delivery report.".to_owned(),
                        ));
                    }
                }
            }
            if delivery_failure.is_some() {
                final_status = "failed";
            }
            if let Some(ref wcid) = worker_conv_id {
                updated["delegationOrigin"]["workerConversationId"] = json!(wcid);
            }
            if updated["runner"]["status"] == "running" {
                updated["runner"]["status"] = json!(final_status);
            }
            updated["delegationOrigin"]["continueWorkerConversation"] = Value::Null;
            updated["delegationOrigin"]["followUpPrompt"] = Value::Null;
            if final_status == "failed"
                && outcome.stop["error"]
                    .as_str()
                    .is_some_and(autonomy::transient_worker_error)
                && self.load_worker_checkpoint(&updated)?.is_some()
            {
                final_status = "interrupted";
                if !updated["runner"].is_object() {
                    updated["runner"] = json!({});
                }
                updated["runner"]["interruption"] = json!({
                    "origin": "provider",
                    "source": "stream_error",
                    "reason": outcome.stop["error"],
                    "interruptedAt": at,
                    "recoverable": true,
                });
                updated["runner"]["status"] = json!("paused");
            }
            if final_status == "completed" {
                let review = self.observe_delivery_review(&updated);
                if updated["delegationOrigin"]["matterId"].is_string() {
                    updated["matterResultGit"] =
                        crate::worktree::candidate_worktree_revision(&updated["deliveryBinding"])
                            .unwrap_or(Value::Null);
                }
                self.evaluate_deterministic_criteria(&mut updated);
                let mut ev_refs = self.indexed_evidence_refs_for_plan(&updated);
                let has_model_review = updated["successCriteria"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .any(|c| c["kind"] == "model_review");
                // Read-only web evidence is unreadable by the independent
                // verifier; these sessions are delivered on the gate (ADR 137 D1).
                let verifier_not_required =
                    crate::acceptance::independent_verifier_not_required(&updated);
                let gate_passed = self.admit_review(&mut updated);
                if gate_passed
                    && !verifier_not_required
                    && (verifier_model.is_some()
                        || peer_runtime::model_catalog::has_role_model_config(
                            &self.data_home,
                            "verifier",
                            self.profiles
                                .read(workspace_id)
                                .and_then(|p| p.model_policy)
                                .as_ref(),
                        )
                        || has_model_review
                        || crate::acceptance::browser_review_required(&updated))
                {
                    // Keep plan status non-terminal while verifying so watchdog/UI
                    // never project premature `result_ready` or wake before verification ends.
                    updated["status"] = json!("executing");
                    updated["delegationOrigin"]["phase"] = json!("verifying");
                    let run_id = Self::record_verifier_run(&mut updated);
                    if !owns_lease() {
                        return Err(ProjectError::code("LEASE_REQUIRED"));
                    }
                    verification = self.register_verification(
                        workspace_id,
                        session_id,
                        &plan_id,
                        run_id.clone(),
                        cancel,
                        &owns_lease,
                    )?;
                    self.write_plan(&updated)?;
                    let started = if updated["checkpointRun"].is_string() {
                        // A bound checkpoint is a narrow projection, not the transient verifier input.
                        let saved = self.read_plan(&plan_id)?;
                        if saved["checkpointRun"] != updated["checkpointRun"]
                            || saved["checkpointVersion"].as_u64()
                                != updated["checkpointVersion"]
                                    .as_u64()
                                    .and_then(|v| v.checked_add(1))
                            || saved["runner"]["verifierRuns"] != updated["runner"]["verifierRuns"]
                        {
                            return Err(ProjectError::code("session_state_changed"));
                        }
                        updated["checkpointVersion"] = saved["checkpointVersion"].clone();
                        saved
                    } else {
                        updated.clone()
                    };
                    drop(transition.take());
                    self.verify_plan_boxed(
                        &mut updated,
                        &mut ev_refs,
                        &run_id,
                        None,
                        verifier_model,
                        verification.token(),
                    )
                    .await;
                    transition = Some(self.transition_lock()?);
                    if !owns_lease() {
                        return Err(ProjectError::code("LEASE_REQUIRED"));
                    }
                    if self.read_plan(&plan_id)? != started {
                        return Err(ProjectError::code("session_state_changed"));
                    }
                } else if gate_passed
                    && verifier_not_required
                    && updated["delegationOrigin"]["independentVerifier"] != "failed"
                {
                    // A failed mechanical check keeps its repair path; nothing else
                    // claims an independent verdict that was never requested.
                    updated["delegationOrigin"]["independentVerifier"] = json!("not_required");
                    if updated["verificationV2"].is_object() {
                        let reason = if updated["delegationOrigin"]["readOnly"] == true {
                            "read_only_web_evidence"
                        } else {
                            "owner_review_direct"
                        };
                        updated["verificationV2"]["semantic_verification"] =
                            json!({"state":"skipped","reason":reason});
                    }
                } else if gate_passed
                    && !verifier_not_required
                    && updated["verificationV2"].is_object()
                {
                    updated["verificationReport"] = json!({"error":"MODEL_UNAVAILABLE"});
                    updated["delegationOrigin"]["independentVerifier"] = json!("infra_unavailable");
                    updated["verificationV2"]["semantic_verification"] =
                        json!(gate::verdict(&updated["verificationReport"]));
                }
                if let Some(evidence) = self.finish_delivery_review(&mut updated, review, &ev_refs)
                {
                    ev_refs.insert(evidence);
                }
                Self::complete_worker_plan(&mut updated, ev_refs);
            } else {
                updated["status"] = json!(final_status);
                updated["delegationOrigin"]["phase"] = json!(final_status);
                if final_status != "failed"
                    && let Some(reason_code) = outcome.stop["failureReasonCode"]
                        .as_str()
                        .filter(|s| !s.is_empty())
                {
                    updated["failure"] = json!({
                        "code": reason_code,
                        "at": at,
                        "diagnostic": {
                            "failureStage": outcome.stop["failureStage"].as_str().unwrap_or("execution"),
                            "failureReasonCode": reason_code,
                            "deliveryReasonCode": reason_code,
                        },
                    });
                }
                if final_status == "failed" {
                    let denial =
                        outcome.stop["workerDiagnostic"]["permissionDenials"][0]["denial"].clone();
                    let permission_failure = delivery_failure
                        .as_ref()
                        .is_some_and(|(code, _)| *code == "artifact_invalid")
                        && denial["denialReasonCode"].is_string()
                        && updated["delegationOrigin"]["diffSummary"]["filesChanged"].as_u64()
                            == Some(0);
                    let (mut err_code, mut detail) = delivery_failure.map(|(code, detail)| (code.to_owned(), detail)).unwrap_or_else(|| {
                        (outcome.stop["error"].as_str().unwrap_or("WORKER_FAILED").to_owned(),
                        outcome.failure_detail.clone().unwrap_or_else(|| {
                            "The delegated task ended before the host could confirm completion.".to_owned()
                        }))
                    });
                    if permission_failure {
                        err_code = "permission_denied".to_owned();
                        detail = format!(
                            "The worker could not deliver after the host denied {} ({}).",
                            denial["deniedTool"].as_str().unwrap_or("external_tool"),
                            denial["denialReasonCode"]
                                .as_str()
                                .unwrap_or("permission_denied"),
                        );
                    }
                    if outcome.status == "completed" {
                        outcome.status = "failed";
                        outcome.stop["status"] = json!("failed");
                        outcome.stop["error"] = json!(err_code);
                        outcome.failure_detail = Some(detail.clone());
                    }
                    updated["delegationOrigin"]["error"] = json!(err_code);
                    updated["delegationOrigin"]["errorDetail"] = json!(detail.clone());
                    updated["failure"] = json!({
                        "code": err_code,
                        "message": detail,
                        "at": at,
                        "diagnostic": {
                            "failureStage": outcome.stop["failureStage"].as_str().unwrap_or("execution"),
                            "deliveryReasonCode":outcome.stop["failureReasonCode"],
                            "deliveryReportBytes":outcome.stop["deliveryReportBytes"],
                            "workerDenial": if permission_failure { denial.clone() } else { Value::Null },
                        },
                    });
                }
                if final_status != "interrupted"
                    && let Some(tasks) = updated["tasks"].as_array_mut()
                {
                    for t in tasks.iter_mut() {
                        if !matches!(
                            t["status"].as_str(),
                            Some("completed" | "cancelled" | "failed")
                        ) {
                            t["status"] = json!(final_status);
                        }
                    }
                    let total = tasks.len();
                    let completed = tasks.iter().filter(|t| t["status"] == "completed").count();
                    let failed = tasks.iter().filter(|t| t["status"] == "failed").count();
                    let blocked = tasks.iter().filter(|t| t["status"] == "blocked").count();
                    updated["progress"] = json!({
                        "total": total,
                        "completed": completed,
                        "failed": failed,
                        "blocked": blocked,
                        "percent": (completed * 100).checked_div(total).unwrap_or(0),
                    });
                }
            }
            let _transition = transition;
            if updated["delegationOrigin"]["matterId"].is_string() {
                let token = worker_lease
                    .as_ref()
                    .and_then(external_worker::WorkerRunLease::token);
                self.persist_matter_terminal(&mut updated, token)?;
            } else {
                self.persist_terminal_transition(&mut updated, "worker")?;
            }
        }
        Ok(outcome)
    }

    fn complete_worker_plan(plan: &mut Value, refs: HashSet<String>) {
        if plan["delegationOrigin"]["matterId"].is_string() {
            plan["workerResultRevision"] = json!(uuid::Uuid::new_v4().to_string());
            plan["workerResultAt"] = json!(now_iso());
        }
        plan["status"] = json!("completed");
        plan["updatedAt"] = json!(now_iso());
        plan["delegationOrigin"]["phase"] = json!("completed");
        let mut refs: Vec<_> = refs.into_iter().collect();
        refs.sort();
        if !refs.is_empty() {
            plan["evidenceRefs"] = json!(refs);
        }
        if let Some(tasks) = plan["tasks"].as_array_mut() {
            for task in tasks.iter_mut() {
                task["status"] = json!("completed");
                if !refs.is_empty() {
                    task["evidenceRefs"] = json!(refs);
                }
            }
            let total = tasks.len();
            plan["progress"] = json!({
                "total": total,
                "completed": total,
                "failed": 0,
                "blocked": 0,
                "percent": if total > 0 { 100 } else { 0 },
            });
        }
    }

    /// Host-owned deterministic criterion evaluator (never trusts worker prose):
    /// Checks confined `file-exists` and `file-contains` criteria on disk and registers
    /// the host verification observation in the Plan.
    fn evaluate_deterministic_criteria(&self, plan: &mut Value) {
        let Some(plan_id) = plan["planId"].as_str().map(str::to_owned) else {
            return;
        };
        let Some(conv_id) = plan["conversationId"].as_str().map(str::to_owned) else {
            return;
        };
        let Some(ws_root) = plan["targetWorkspacePath"]
            .as_str()
            .or_else(|| plan["originWorkspacePath"].as_str())
            .map(PathBuf::from)
        else {
            return;
        };
        let Ok(canon_root) = fs::canonicalize(&ws_root) else {
            return;
        };
        let criteria = plan["successCriteria"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        if criteria.is_empty() {
            return;
        }
        let mut results = Vec::new();
        let mut deterministic_count = 0usize;
        let mut all_deterministic_passed = true;
        let mut has_manual = false;

        for (idx, c) in criteria.iter().enumerate() {
            let cid = c["id"]
                .as_str()
                .map(str::to_owned)
                .unwrap_or_else(|| format!("c-{}", idx + 1));
            let kind = c["kind"].as_str().unwrap_or("manual");
            if kind == "manual" {
                has_manual = true;
                continue;
            }
            if !matches!(kind, "file-exists" | "file-contains") {
                continue;
            }
            deterministic_count += 1;
            let rel_path = c["path"].as_str().unwrap_or("").trim();
            let confined_target = resolve_confined_criterion_path(&ws_root, &canon_root, rel_path);
            let passed = match (kind, confined_target) {
                ("file-exists", Some(p)) => p.exists(),
                ("file-contains", Some(p)) => {
                    let needle = c["expect"].as_str().unwrap_or("");
                    !needle.is_empty()
                        && fs::read_to_string(&p)
                            .map(|body| body.contains(needle))
                            .unwrap_or(false)
                }
                _ => false,
            };
            if !passed {
                all_deterministic_passed = false;
            }
            let checked_at = now_iso();
            let call_id = format!("verify-{plan_id}-{cid}");
            let ev_id = format!("ev-{call_id}");
            let status_str = if passed { "success" } else { "failed" };
            let grant = json!({
                "grantId": format!("grant-{call_id}"),
                "toolCallId": call_id,
                "granted": true,
                "duration": "once",
                "scope": "local.verify.criterion",
                "decidedAt": checked_at,
            });
            let result_rec = json!({
                "toolCallId": call_id,
                "status": status_str,
                "completedAt": checked_at,
                "outputPreview": {"criterionId": cid, "kind": kind, "passed": passed},
                "evidence": {
                    "evidenceId": ev_id,
                    "toolCallId": call_id,
                    "summary": format!("host verify {kind} {rel_path}: {passed}"),
                    "artifactRefs": [],
                }
            });
            let observed = (HostToolEvidence {
                conversation_id: &conv_id,
                plan_id: Some(&plan_id),
                stream_id: Some("host-verifier"),
                tool_name: "host_verify_criterion",
                capability_id: "local.verify.criterion",
                tool_call_id: &call_id,
                grant: &grant,
                result: &result_rec,
            })
            .project(&self.data_home, None)
            .unwrap_or_default();
            let ev_refs: Vec<String> = observed
                .iter()
                .filter_map(|r| r["evidenceRef"].as_str().map(str::to_owned))
                .collect();
            let mut entry = json!({
                "criterionId": cid,
                "passed": passed,
                "status": if passed { "passed" } else { "failed" },
                "evidenceRefs": ev_refs,
                "hostToolProvenance": observed,
                "checkedAt": checked_at,
            });
            if let Some(first_ref) = ev_refs.first() {
                entry["evidenceRef"] = json!(first_ref);
            }
            results.push(entry);
        }

        if !results.is_empty() {
            plan["criterionResults"] = json!(results);
        }
        if deterministic_count > 0 && !has_manual {
            plan["delegationOrigin"]["independentVerifier"] = json!(if all_deterministic_passed {
                "passed"
            } else {
                "failed"
            });
        }
    }

    fn bind_browser_review(
        &self,
        plan: &mut Value,
        conversation: &str,
    ) -> Result<(), ProjectError> {
        if crate::acceptance::browser_review_required(plan) {
            return Ok(());
        }
        let (call, _) = self.conversations.fold_committed(
            conversation,
            || None,
            |found, row, _| {
                if found.is_none() {
                    *found = crate::acceptance::browser_interaction_call(&row).map(str::to_owned);
                }
                Ok(())
            },
        )?;
        if let Some(call) = call {
            plan["delegationOrigin"]["browserInteractionCallId"] = json!(call);
        }
        Ok(())
    }

    pub fn indexed_evidence_refs(&self, plan_id: &str) -> HashSet<String> {
        ToolProvenance::new(&self.data_home)
            .list_for_plan(plan_id, None)
            .map(supervisor_completion_refs)
            .unwrap_or_default()
    }

    pub fn indexed_evidence_refs_for_plan(&self, plan: &Value) -> HashSet<String> {
        let mut refs = ToolProvenance::new(&self.data_home)
            .list_for_plan_record(plan, None)
            .map(supervisor_completion_refs)
            .unwrap_or_default();
        let origin = &plan["delegationOrigin"];
        let (Some(workspace), Some(parent), Some(plan_id), Some(session)) = (
            origin["workspaceId"].as_str(),
            origin["parentConversationId"].as_str(),
            plan["planId"].as_str(),
            origin["sessionId"].as_str(),
        ) else {
            return refs;
        };
        for reference in crate::matter::result_evidence(plan).into_iter().take(1024) {
            let Some(locator) =
                peer_protocol::interactive_result::InteractiveResultReference::parse(&reference)
            else {
                continue;
            };
            if locator.owner.workspace_id != workspace || locator.owner.conversation_id != parent {
                continue;
            }
            if peer_store::read_interactive_result(&self.data_home, &locator).is_ok_and(|result| {
                result.source.plan_id == plan_id
                    && result.source.session_id == session
                    && [
                        Some(parent),
                        plan["conversationId"].as_str(),
                        origin["workerConversationId"].as_str(),
                    ]
                    .contains(&Some(result.source.conversation_id.as_str()))
            }) {
                refs.insert(reference);
            }
        }
        refs
    }

    pub(crate) fn transition_lock_for_matter(
        &self,
    ) -> crate::matter::Result<std::sync::MutexGuard<'_, ()>> {
        self.transition_lock()
            .map_err(|error| crate::matter::MatterError::Rejected(error.code))
    }

    /// Evaluate verification verdict + acceptance decision from canonical plan & host Evidence index,
    /// persisting `resultAcceptance` when either policy auto-accepts or user explicitly confirms.
    pub fn settle_session(
        &self,
        workspace_id: &str,
        session_id: &str,
        reported: bool,
        user_confirm: bool,
        independent_verifier: Option<&str>,
        holds_lease: bool,
    ) -> Result<AcceptanceDecision, ProjectError> {
        self.settle_session_inner(
            workspace_id,
            session_id,
            reported,
            user_confirm,
            independent_verifier,
            holds_lease,
            None,
        )
    }

    pub(crate) fn settle_reported_revision(
        &self,
        workspace_id: &str,
        session_id: &str,
        revision: &str,
        holds_lease: bool,
    ) -> Result<AcceptanceDecision, ProjectError> {
        self.settle_session_inner(
            workspace_id,
            session_id,
            true,
            false,
            None,
            holds_lease,
            Some(revision),
        )
    }

    fn evaluate_result_policy(
        &self,
        workspace_id: &str,
        session_id: &str,
        plan: &mut Value,
        reported: bool,
        user_confirm: bool,
        independent_verifier: Option<&str>,
    ) -> (AcceptanceDecision, String) {
        let evidence = self.indexed_evidence_refs_for_plan(plan);
        let profile = self.profiles.read(workspace_id);
        let policy = if let Some(oid) = plan["delegationOrigin"]["objectiveId"]
            .as_str()
            .filter(|s| !s.is_empty())
        {
            self.objective_acceptance_policy(workspace_id, oid)
        } else if profile
            .as_ref()
            .is_some_and(|p| p.acceptance_policy_str() == "confirm")
        {
            "confirm"
        } else {
            "auto"
        };
        let read_only = plan["delegationOrigin"]["readOnly"] == true;
        let changed_files = self.session_changed_files(plan);
        let anchor_text = self.resolve_plan_anchor_text(plan, None);
        let pending_manual_ids: Vec<String> = plan["successCriteria"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|c| {
                let cid = c["id"].as_str().map(str::trim).filter(|s| !s.is_empty())?;
                (c["kind"].as_str() == Some("manual") && !is_manual_criterion_approved(plan, cid))
                    .then(|| cid.to_owned())
            })
            .collect();
        let manual_pending = !pending_manual_ids.is_empty();
        let verifier_state = independent_verifier
            .map(str::to_owned)
            .or_else(|| {
                plan["delegationOrigin"]["independentVerifier"]
                    .as_str()
                    .map(str::to_owned)
            })
            .unwrap_or_else(|| {
                if read_only {
                    "not_required".to_owned()
                } else {
                    "missing".to_owned()
                }
            });

        // Explicit local-user confirmation of a result_ready session also confirms any
        // pending `manual` DoD criteria once all mechanical/verifier gates have passed.
        if user_confirm
            && manual_pending
            && verifier_state != "failed"
            && crate::acceptance::evaluate_mechanical_close_gate(plan, &evidence).0
        {
            let confirmed_at = now_iso();
            let mut confirmations = plan["manualConfirmations"]
                .as_array()
                .cloned()
                .unwrap_or_default();
            confirmations.push(json!({
                "confirmationId": format!("confirm-result:{session_id}:{confirmed_at}"),
                "kind": "manual_dod",
                "decision": "approve",
                "criterionIds": pending_manual_ids,
                "confirmedBy": "user",
                "decidedAt": confirmed_at,
            }));
            plan["manualConfirmations"] = Value::Array(confirmations);
        }

        let decision = decide_session_acceptance(
            &AcceptanceFacts {
                plan,
                session_id,
                evidence_index: &evidence,
                host_authority: HostAuthorityFacts {
                    independent_verifier: Some(verifier_state.clone()),
                    verifier_model: plan["delegationOrigin"]["verifierModel"]
                        .as_str()
                        .map(str::to_owned),
                    same_family_as_worker: plan["delegationOrigin"]["sameFamilyAsWorker"].as_bool(),
                },
                policy,
                reported,
                read_only,
                changed_files,
                manual_criteria_pending: manual_pending,
                external_side_effects: false,
                irreversible: false,
                out_of_scope_write: false,
                anchor_text: &anchor_text,
                verification_below_floor: false,
            },
            user_confirm,
        );

        (decision, verifier_state)
    }

    pub(crate) fn reviewed_acceptance(
        &self,
        workspace: &str,
        session: &str,
        plan: &Value,
    ) -> Option<Value> {
        if derive_session_status(plan) != "result_ready"
            || !plan["workerResultRevision"].is_string()
        {
            return None;
        }
        let (decision, _) =
            self.evaluate_result_policy(workspace, session, &mut plan.clone(), true, false, None);
        let by = decision.accepted_by?;
        Some(
            json!({"acceptedAt":now_iso(),"acceptedBy":by,"verdictRef":decision.verdict_ref,"mode":decision.mode,"resultRevision":plan["workerResultRevision"]}),
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn settle_session_inner(
        &self,
        workspace_id: &str,
        session_id: &str,
        reported: bool,
        user_confirm: bool,
        independent_verifier: Option<&str>,
        holds_lease: bool,
        revision: Option<&str>,
    ) -> Result<AcceptanceDecision, ProjectError> {
        if !holds_lease {
            return Err(ProjectError::code("LEASE_REQUIRED"));
        }
        let _transition = self.transition_lock()?;
        let mut plan = self
            .find_plan_by_session(workspace_id, session_id)
            .ok_or_else(|| ProjectError::code("NOT_FOUND"))?;
        self.authorize_plan(&plan)?;
        if revision.is_some_and(|expected| {
            plan["updatedAt"] != expected || derive_session_status(&plan) != "result_ready"
        }) {
            return Err(ProjectError::code("session_state_changed"));
        }
        if plan["delegationOrigin"]["phase"] == "verifying" {
            return Err(ProjectError::code("verifier_in_progress"));
        }
        if plan["delegationOrigin"]["supersededBy"].is_string() {
            return Err(ProjectError::code("session_superseded"));
        }
        let plan_id = plan["planId"].as_str().unwrap_or("").to_owned();
        if let Some(worker) = plan["delegationOrigin"]["workerConversationId"]
            .as_str()
            .map(str::to_owned)
        {
            self.bind_browser_review(&mut plan, &worker)?;
        }
        let (mut decision, verifier_state) = self.evaluate_result_policy(
            workspace_id,
            session_id,
            &mut plan,
            reported,
            user_confirm,
            independent_verifier,
        );
        let already_accepted = plan["resultAcceptance"]["acceptedAt"].as_str().is_some();
        if !already_accepted
            && derive_session_status(&plan) == "result_ready"
            && !crate::matter::MatterService::new(&self.data_home).permits_acceptance(
                self,
                workspace_id,
                &plan,
            )
        {
            decision.accepted_by = None;
            decision.close_gate_passed = false;
            decision.reasons.push("matter_review_required".to_owned());
        }
        let at = now_iso();
        plan["delegationOrigin"]["independentVerifier"] = json!(verifier_state);
        if !already_accepted
            && derive_session_status(&plan) == "result_ready"
            && let Some(ref by) = decision.accepted_by
        {
            plan["resultAcceptance"] = json!({
                "acceptedAt": at,
                "acceptedBy": by,
                "verdictRef": decision.verdict_ref,
                "mode": decision.mode,
            });
            if plan["delegationOrigin"]["matterId"].is_string() {
                plan["resultAcceptance"]["resultRevision"] = plan["workerResultRevision"].clone();
            }
            if plan["status"].as_str() == Some("completed") {
                plan["delegationOrigin"]["phase"] = json!("accepted");
            }
            plan["updatedAt"] = json!(at);
            if plan["delegationOrigin"]["matterId"].is_string() {
                let run = plan["checkpointRun"]
                    .as_str()
                    .ok_or_else(|| ProjectError::code("RUN_CLOSED"))?;
                checkpoint::worker_store(&self.data_home)
                    .write(workspace_id, |tx| {
                        tx.accept_worker_result(run, &plan["resultAcceptance"])
                    })
                    .map_err(|_| ProjectError::code("RUN_CLOSED"))?;
            } else {
                self.write_plan(&plan)?;
            }

            if plan["delegationOrigin"]["matterId"].is_null() {
                self.emit_event(
                    workspace_id,
                    "session_verified",
                    session_id,
                    json!({
                        "planId": plan_id,
                        "verdict": decision.verdict.outcome,
                        "acceptedBy": by,
                    }),
                );
            }
        }
        Ok(decision)
    }

    pub fn read_report(
        &self,
        workspace_id: &str,
        session_id: &str,
    ) -> Result<WorkSessionReport, ProjectError> {
        let plan = self
            .find_plan_by_session(workspace_id, session_id)
            .ok_or_else(|| ProjectError::code("NOT_FOUND"))?;
        let evidence = self.indexed_evidence_refs_for_plan(&plan);
        let verdict = compute_verification_verdict(
            &plan,
            &evidence,
            &HostAuthorityFacts {
                independent_verifier: plan["delegationOrigin"]["independentVerifier"]
                    .as_str()
                    .map(str::to_owned),
                verifier_model: plan["delegationOrigin"]["verifierModel"]
                    .as_str()
                    .map(str::to_owned),
                same_family_as_worker: plan["delegationOrigin"]["sameFamilyAsWorker"].as_bool(),
            },
        );
        let worker_cid = plan["delegationOrigin"]["workerConversationId"]
            .as_str()
            .filter(|id| !id.is_empty())
            .or_else(|| plan["conversationId"].as_str())
            .unwrap_or(session_id);
        let hydrated = crate::matter::hydrate_worker_output(
            &self.data_home,
            &plan,
            plan["delegationOrigin"]["lastWorkerOutput"]
                .as_str()
                .unwrap_or(""),
        );
        Ok(WorkSessionReport {
            summary: self.summarize(&plan),
            task_brief: crate::direct_handoff::task_text(plan["goal"].as_str().unwrap_or(""))
                .to_owned(),
            delivery_binding: crate::session_projection::session_delivery_binding(&plan),
            working_plan: WorkingPlanStore::new(&self.data_home)
                .read(worker_cid)
                .ok()
                .flatten(),
            evidence_refs: verdict.evidence_refs,
            changed_files: self.session_changed_files(&plan),
            verdict_outcome: verdict.outcome,
            independent_verifier: verdict.independent_verifier,
            worker_output: hydrated.worker_output,
            report_path: hydrated.report_path,
            report_bytes: hydrated.report_bytes,
            diff_path: hydrated.diff_path,
            diff_summary: hydrated.diff_summary,
            pending_agent_question: plan["delegationOrigin"]["agentWaitMessageId"]
                .as_str()
                .and_then(|_| plan["delegationOrigin"]["agentWaitQuestion"].as_str())
                .map(str::to_owned),
            failure_code: plan["failure"]["code"]
                .as_str()
                .or_else(|| plan["delegationOrigin"]["error"].as_str())
                .map(str::to_owned),
            failure_detail: plan["failure"]["message"]
                .as_str()
                .or_else(|| plan["failure"]["detail"].as_str())
                .map(str::to_owned),
        })
    }

    fn session_changed_files(&self, plan: &Value) -> Vec<String> {
        if plan["worktreeCleanup"]["status"] == "cleaned" {
            return plan["worktreeCleanup"]["changedFiles"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect();
        }
        let binding = &plan["deliveryBinding"];
        if binding["executionIsolation"] != "worktree" || !worktree::verify_binding(binding) {
            return Vec::new();
        }
        let Some(wt) = binding["worktreePath"].as_str() else {
            return Vec::new();
        };
        let Some(ws) = binding["targetWorkspacePath"].as_str() else {
            return Vec::new();
        };
        let Some(baseline) = binding["baselineCommit"].as_str() else {
            return Vec::new();
        };
        let handle = WorktreeHandle {
            workspace_path: PathBuf::from(ws),
            worktree_path: PathBuf::from(wt),
            repository_root: PathBuf::from(ws),
            branch: binding["branch"].as_str().unwrap_or("").to_owned(),
            target_branch: binding["targetBranch"].as_str().unwrap_or("").to_owned(),
            baseline_commit: baseline.to_owned(),
        };
        self.worktrees.changed_files(&handle)
    }

    pub fn read_verification_detail(
        &self,
        workspace_id: &str,
        session_id: &str,
    ) -> Result<Value, ProjectError> {
        let plan = self
            .find_plan_by_session(workspace_id, session_id)
            .ok_or_else(|| ProjectError::code("NOT_FOUND"))?;
        let evidence = self.indexed_evidence_refs_for_plan(&plan);
        let verdict = compute_verification_verdict(
            &plan,
            &evidence,
            &HostAuthorityFacts {
                independent_verifier: plan["delegationOrigin"]["independentVerifier"]
                    .as_str()
                    .map(str::to_owned),
                verifier_model: plan["delegationOrigin"]["verifierModel"]
                    .as_str()
                    .map(str::to_owned),
                same_family_as_worker: plan["delegationOrigin"]["sameFamilyAsWorker"].as_bool(),
            },
        );
        Ok(json!({
            "sessionId": session_id,
            "planId": plan["planId"],
            "status": derive_session_status(&plan),
            "verdict": verdict,
            "criterionResults": plan["criterionResults"],
            "modelReviews": plan["modelReviews"],
            "verificationReport": plan["verificationReport"],
            "verifierModel": plan["delegationOrigin"]["verifierModel"],
            "sameFamilyAsWorker": plan["delegationOrigin"]["sameFamilyAsWorker"],
            "evidenceRefs": verdict.evidence_refs,
            "changedFiles": self.session_changed_files(&plan),
            "resultAcceptance": plan["resultAcceptance"],
            "deliveryHandoff": crate::acceptance::build_handoff_fact(&plan, session_id)
                .map(|mut fact| {
                    if let Some((matter_id, _)) = crate::matter::bound_matter_ref(&plan)
                        && !crate::matter::MatterService::new(&self.data_home)
                            .is_matter_active(workspace_id, matter_id)
                    {
                        fact.disallow_repair();
                    }
                    fact.handoff
                })
                .unwrap_or_else(|| plan["deliveryHandoff"].clone()),
            "deliveryReview": plan["deliveryReview"],
            "worktreeCleanup": plan["worktreeCleanup"],
        }))
    }

    pub fn resume_session(
        &self,
        workspace_id: &str,
        session_id: &str,
        holds_lease: bool,
    ) -> Result<WorkSessionSummary, ProjectError> {
        self.control_session(
            workspace_id,
            session_id,
            "resume",
            "user_resume",
            holds_lease,
        )
    }

    pub fn decide_plan_approval(
        &self,
        workspace_id: &str,
        approval_id: &str,
        approve: bool,
        holds_lease: bool,
    ) -> Result<WorkSessionSummary, ProjectError> {
        if !holds_lease {
            return Err(ProjectError::code("LEASE_REQUIRED"));
        }
        let _transition = self.transition_lock()?;
        let rows = self.approvals.list(Some(workspace_id), None)?;
        let expected = rows
            .iter()
            .find(|r| r["approvalId"].as_str() == Some(approval_id))
            .ok_or_else(|| ProjectError::code("NOT_FOUND"))?;
        let plan_id = expected["planId"]
            .as_str()
            .ok_or_else(|| ProjectError::code("NOT_FOUND"))?;
        let mut plan = self.read_plan(plan_id)?;
        let origin = &plan["delegationOrigin"];
        if origin["workspaceId"] != workspace_id
            || origin["phase"] != "awaiting_approval"
            || origin["planApprovalId"]
                .as_str()
                .is_some_and(|id| id != approval_id)
        {
            return Err(ProjectError::code("approval_scope_changed"));
        }
        let at = now_iso();
        let state = if approve {
            ApprovalState::Approved
        } else {
            ApprovalState::Denied
        };
        self.approvals.decide(
            expected,
            state,
            ApprovalDecision::LocalUser,
            &at,
            (!approve).then_some("local_user_denied"),
            None,
        )?;
        plan["approval"] = json!({
            "decision": state.as_str(),
            "approvalId": approval_id,
            "decidedAt": at,
            "decidedBy": "local_ui",
        });
        if approve {
            plan["status"] = json!("accepted");
            plan["delegationOrigin"]["phase"] = json!("queued");
        } else {
            plan["status"] = json!("cancelled");
            plan["delegationOrigin"]["phase"] = json!("cancelled");
            // A denied plan never started a worker and has no pending stop.
            plan["delegationOrigin"]["cancellation"] = json!({
                "operationId": uuid::Uuid::new_v4().to_string(),
                "phase": "completed",
                "reason": "plan_approval_denied",
                "requestedAt": at,
                "completedAt": at,
            });
        }
        plan["updatedAt"] = json!(at);
        if approve {
            self.write_plan(&plan)?;
        } else {
            self.persist_terminal_transition(&mut plan, "user")?;
        }
        Ok(self.summarize(&plan))
    }

    pub fn cancel_workspace_sessions(
        &self,
        workspace_id: &str,
        reason: &str,
        holds_lease: bool,
    ) -> Result<Vec<String>, ProjectError> {
        if !holds_lease {
            return Err(ProjectError::code("LEASE_REQUIRED"));
        }
        let mut cancelled = Vec::new();
        for plan in self.list_workspace_plans(workspace_id) {
            let status = plan["status"].as_str().unwrap_or("");
            if matches!(status, "completed" | "failed" | "cancelled")
                || !plan["resultAcceptance"]["acceptedAt"].is_null()
            {
                continue;
            }
            let Some(sid) = plan["delegationOrigin"]["sessionId"].as_str() else {
                continue;
            };
            self.control_session(workspace_id, sid, "cancel", reason, holds_lease)?;
            cancelled.push(sid.to_owned());
        }
        Ok(cancelled)
    }

    /// Returns `true` when the session is already dead or failed verification (never active
    /// or passing work), so the project agent can autonomously retire/cancel it on wake turns
    /// without waiting for an explicit user cancel prompt.
    pub fn is_dead_or_invalid_session(&self, workspace_id: &str, session_id: &str) -> bool {
        let Some(plan) = self.find_plan_by_session(workspace_id, session_id) else {
            return false;
        };
        Self::is_dead_or_invalid_plan(&plan)
    }

    fn is_dead_or_invalid_plan(plan: &Value) -> bool {
        let origin = &plan["delegationOrigin"];
        if matches!(
            origin["cancellation"]["phase"].as_str(),
            Some("stopping" | "awaiting_outcome")
        ) || matches!(
            plan["runner"]["blockedReason"].as_str(),
            Some(
                "execution_outcome_unknown"
                    | "cancelled_outcome_unknown"
                    | "coordination_reconciliation_required"
            )
        ) {
            return false;
        }
        let status = derive_session_status(plan);
        if status == "failed" {
            return true;
        }
        if status == "result_ready"
            && (origin["independentVerifier"].as_str() == Some("failed")
                || plan["verificationReport"]["passed"].as_bool() == Some(false))
        {
            return true;
        }
        status == "cancelled" && origin["cancellation"]["phase"].as_str() != Some("completed")
    }

    pub(crate) fn resume_session_anchored(
        &self,
        workspace_id: &str,
        session_id: &str,
        anchor_id: &str,
    ) -> Result<WorkSessionSummary, ProjectError> {
        let _transition = self.transition_lock()?;
        let mut plan = self
            .find_plan_by_session(workspace_id, session_id)
            .ok_or_else(|| ProjectError::code("NOT_FOUND"))?;
        if plan["delegationOrigin"]["lastResumeAnchorMessageId"] == anchor_id {
            return Ok(self.summarize(&plan));
        }
        plan["delegationOrigin"]["lastResumeAnchorMessageId"] = json!(anchor_id);
        self.apply_session_control(
            plan,
            session_id,
            "resume",
            "user_resume",
            SessionControlOrigin::User,
        )
    }

    pub fn control_session(
        &self,
        workspace_id: &str,
        session_id: &str,
        action: &str,
        reason: &str,
        holds_lease: bool,
    ) -> Result<WorkSessionSummary, ProjectError> {
        self.control_session_with_origin(
            workspace_id,
            session_id,
            action,
            reason,
            holds_lease,
            SessionControlOrigin::User,
        )
    }

    pub(crate) fn cancel_session_by_agent(
        &self,
        workspace_id: &str,
        session_id: &str,
        reason: &str,
        holds_lease: bool,
    ) -> Result<WorkSessionSummary, ProjectError> {
        self.control_session_with_origin(
            workspace_id,
            session_id,
            "cancel",
            reason,
            holds_lease,
            SessionControlOrigin::ProjectAgent,
        )
    }

    pub(crate) fn cleanup_session(
        &self,
        workspace_id: &str,
        session_id: &str,
        reason: &str,
        holds_lease: bool,
    ) -> Result<WorkSessionSummary, ProjectError> {
        self.control_session_with_origin(
            workspace_id,
            session_id,
            "cancel",
            reason,
            holds_lease,
            SessionControlOrigin::ProjectAgentCleanup,
        )
    }

    pub(crate) fn retain_session_for_recovery(
        &self,
        workspace_id: &str,
        session_id: &str,
        holds_lease: bool,
    ) -> Result<(), ProjectError> {
        if !holds_lease {
            return Err(ProjectError::code("LEASE_REQUIRED"));
        }
        let _transition = self.transition_lock()?;
        let Some(plan) = self.find_plan_for_recovery(workspace_id, session_id)? else {
            return Ok(());
        };
        self.apply_session_control(
            plan,
            session_id,
            "cancel",
            "recovery_retain",
            SessionControlOrigin::HistoryRecovery,
        )?;
        Ok(())
    }

    fn control_session_with_origin(
        &self,
        workspace_id: &str,
        session_id: &str,
        action: &str,
        reason: &str,
        holds_lease: bool,
        origin: SessionControlOrigin,
    ) -> Result<WorkSessionSummary, ProjectError> {
        if !holds_lease {
            return Err(ProjectError::code("LEASE_REQUIRED"));
        }
        let _transition = self.transition_lock()?;
        crate::orchestration::admit_execution(self, workspace_id, session_id)?;
        let plan = self
            .find_plan_by_session(workspace_id, session_id)
            .ok_or_else(|| ProjectError::code("NOT_FOUND"))?;
        self.apply_session_control(plan, session_id, action, reason, origin)
    }

    /// Callers hold the transition lock through the plan write.
    fn apply_session_control(
        &self,
        mut plan: Value,
        session_id: &str,
        action: &str,
        reason: &str,
        origin: SessionControlOrigin,
    ) -> Result<WorkSessionSummary, ProjectError> {
        if origin == SessionControlOrigin::ProjectAgentCleanup {
            if plan["delegationOrigin"]["supersededBy"].is_string() {
                return Ok(self.summarize(&plan));
            }
            if !Self::is_dead_or_invalid_plan(&plan) {
                return Err(ProjectError::code("current_user_required"));
            }
        }
        self.authorize_plan(&plan)?;
        let current = derive_session_status(&plan);
        let recovery_retain = origin == SessionControlOrigin::HistoryRecovery;
        let cancellation_completed = current == "cancelled"
            && plan["delegationOrigin"]["cancellation"]["phase"] == "completed";
        if recovery_retain {
            plan["delegationOrigin"]["retainedForRecovery"] = json!(true);
            if current == "accepted" || cancellation_completed {
                // Preserve the original acceptance or cancellation receipt on a repeated retain.
                if cancellation_completed {
                    plan["delegationOrigin"]["cancellation"]["preserveArtifacts"] = json!(true);
                }
                self.write_plan(&plan)?;
                return Ok(self.summarize(&plan));
            }
        }
        if current == "blocked" && action != "cancel" {
            return Err(ProjectError::code("ISOLATION_BLOCKED"));
        }
        if current == "verifying" && action != "cancel" {
            return Err(ProjectError::code("verifier_in_progress"));
        }
        if current == "accepted" || (action != "cancel" && current == "result_ready") {
            return Err(ProjectError::code("session_already_completed"));
        }
        if cancellation_completed {
            return Ok(self.summarize(&plan));
        }
        let at = now_iso();
        match action {
            "pause" => {
                plan["delegationOrigin"]["phase"] = json!("paused");
                plan["updatedAt"] = json!(at);
            }
            "resume" => {
                if worktree_write_reconciliation_pending(&plan) {
                    if origin != SessionControlOrigin::User || current != "paused" {
                        return Err(ProjectError::code("current_user_required"));
                    }
                    self.reconcile_interrupted_write(&mut plan, false)?;
                }
                if matches!(
                    plan["runner"]["blockedReason"].as_str(),
                    Some(
                        "waiting_parent_agent"
                            | "parent_escalated_decision"
                            | "parent_decision_pending_delivery"
                    )
                ) && plan["delegationOrigin"]["coordinationRequestId"].is_string()
                {
                    return Err(ProjectError::code("current_user_required"));
                }

                plan["delegationOrigin"]["phase"] = json!("queued");
                if plan["status"] == "paused" {
                    plan["status"] = json!("accepted");
                }
                if matches!(
                    plan["runner"]["status"].as_str(),
                    Some("waiting_user" | "paused")
                ) {
                    plan["runner"]["status"] = json!("running");
                }
                plan["updatedAt"] = json!(at);
            }
            "cancel" => {
                if current == "verifying" {
                    Self::finish_verifier_run(&mut plan, "interrupted", Some("CANCELLED"));
                }
                plan["status"] = json!("cancelled");
                plan["delegationOrigin"]["phase"] = json!("cancelled");
                plan["delegationOrigin"]["cancellation"] = json!({
                    "operationId": uuid::Uuid::new_v4().to_string(),
                    "reason": reason,
                    "phase": "completed",
                    "requestedAt": at,
                    "completedAt": at,
                });
                if recovery_retain {
                    plan["delegationOrigin"]["cancellation"]["preserveArtifacts"] = json!(true);
                }
                if origin == SessionControlOrigin::ProjectAgentCleanup {
                    plan["delegationOrigin"]["cancellation"]["initiator"] = json!("project_agent");
                } else if origin == SessionControlOrigin::User {
                    plan["delegationOrigin"]["cancellation"]["disposition"] =
                        json!("user_withdrawn");
                } else {
                    plan["delegationOrigin"]["cancellation"]["initiator"] = json!("project_agent");
                    plan["delegationOrigin"]["cancellation"]["disposition"] =
                        json!("host_handoff_replaced");
                }
                if plan["runner"].is_object() {
                    plan["runner"]["status"] = json!("cancelled");
                }
                plan["updatedAt"] = json!(at);
            }
            _ => return Err(ProjectError::code("invalid_action")),
        }
        if action == "cancel" {
            if !recovery_retain {
                self.close_coordination_for_plan_locked(&plan, "session_cancelled")?;
            }

            let canonical_session_id = plan["delegationOrigin"]["sessionId"]
                .as_str()
                .unwrap_or(session_id);
            self.release_path_lease(canonical_session_id);
            self.cancel_live_verification(canonical_session_id);
            if recovery_retain {
                // Historical maintenance settles locally and creates no new Bot wake obligation.
                self.write_plan(&plan)?;
            } else {
                self.persist_terminal_transition(
                    &mut plan,
                    if origin == SessionControlOrigin::User {
                        "user"
                    } else {
                        "project_agent"
                    },
                )?;
            }
        } else {
            self.write_plan(&plan)?;
        }
        Ok(self.summarize(&plan))
    }

    pub fn reprioritize_session(
        &self,
        workspace_id: &str,
        session_id: &str,
        priority: &str,
        holds_lease: bool,
    ) -> Result<WorkSessionSummary, ProjectError> {
        if !holds_lease {
            return Err(ProjectError::code("LEASE_REQUIRED"));
        }
        if !matches!(priority, "high" | "normal" | "low") {
            return Err(ProjectError::code("invalid_priority"));
        }
        let _transition = self.transition_lock()?;
        let mut plan = self
            .find_plan_by_session(workspace_id, session_id)
            .ok_or_else(|| ProjectError::code("NOT_FOUND"))?;
        plan["delegationOrigin"]["priority"] = json!(priority);
        plan["updatedAt"] = json!(now_iso());
        self.write_plan(&plan)?;
        Ok(self.summarize(&plan))
    }

    /// Startup recovery for an owned workspace: marks orphaned `open` approvals as `stale`/`expired`,
    /// reconciles scheduler queue, and runs native plan recovery on interrupted delegated plans.
    pub async fn recover_workspace(
        &self,
        workspace_id: &str,
        cancel: &CancellationToken,
        holds_lease: bool,
    ) -> Result<usize, ProjectError> {
        if !holds_lease {
            return Err(ProjectError::code("LEASE_REQUIRED"));
        }
        let at = now_iso();
        let summaries = self.list_sessions(workspace_id);
        let mut plans = Vec::new();
        let mut settled = HashSet::new();
        for summary in summaries {
            if let Some(plan) = self.read_settled_plan_projection(&summary)
                && plan["status"] == "completed"
                && plan["delegationOrigin"]["phase"] == "completed"
                && plan["delegationOrigin"]["terminalEvent"].is_null()
                && plan["worktreeOperation"].is_null()
                && plan["deliveryBinding"]["isolationDiagnostic"]["reasonCode"]
                    != "preparation_pending"
            {
                settled.insert(summary.plan_id);
                plans.push((*plan).clone());
            } else if let Ok(plan) = self.read_plan(&summary.plan_id) {
                plans.push(plan);
            }
        }
        self.recover_workspace_approvals(workspace_id, &mut plans, &at)?;
        let mut recovered = 0usize;
        let successors: HashMap<String, Value> = plans
            .iter()
            .filter_map(|plan| {
                let origin = &plan["delegationOrigin"];
                (origin["autonomousRetry"] == true || origin["startedFreshFollowUp"] == true)
                    .then_some(())?;
                Some((
                    origin["supersedes"].as_str()?.to_owned(),
                    origin["sessionId"].clone(),
                ))
            })
            .collect();
        for plan in &mut plans {
            {
                let _transition = self.transition_lock()?;
                if let Some(plan_id) = plan["planId"].as_str() {
                    // A completed accepted plan only needs its body if recovery
                    // will retire it in favor of a previously recorded successor.
                    if settled.contains(plan_id)
                        && (plan["delegationOrigin"]["supersededBy"].is_string()
                            || plan["delegationOrigin"]["sessionId"]
                                .as_str()
                                .is_none_or(|id| !successors.contains_key(id)))
                    {
                        continue;
                    }
                    *plan = self.read_plan(plan_id)?;
                }
                let event = &plan["delegationOrigin"]["terminalEvent"];
                if event["kind"] == "session_ended" && event["workspaceId"] == workspace_id {
                    self.inbox
                        .append(workspace_id, std::slice::from_ref(event))?;
                }
                if external_worker::external(plan)
                    && plan["delegationOrigin"]["phase"] == "running"
                    && crate::session_projection::frozen_runtime_identity(plan).is_some()
                {
                    external_worker::mark_unknown(plan);
                    self.write_plan(plan)?;
                    recovered += 1;
                    continue;
                }
                if self.recover_worktree_lifecycle(workspace_id, plan)? {
                    recovered += 1;
                    continue;
                }
                if self.recover_verification(plan)? {
                    recovered += 1;
                    continue;
                }
            }
            if let Some(successor) = plan["delegationOrigin"]["sessionId"]
                .as_str()
                .and_then(|sid| successors.get(sid))
                && plan["delegationOrigin"]["supersededBy"].is_null()
                && matches!(
                    derive_session_status(plan).as_str(),
                    "result_ready" | "failed" | "accepted" | "interrupted"
                )
            {
                self.retire_replaced_session(plan, successor)?;
                recovered += 1;
            }
            let phase = plan["delegationOrigin"]["phase"].as_str().unwrap_or("");
            let pid = plan["planId"].as_str().unwrap_or("").to_owned();
            if phase == "running" && !pid.is_empty() {
                if plan["delegationOrigin"]["coordinationBinding"].is_object() {
                    if recover_plan(&self.data_home, &pid, cancel).await.is_ok() {
                        recovered += 1;
                    }
                } else if plan["status"] == "executing"
                    && plan["delegationOrigin"]["agentWaitMessageId"].is_null()
                    && plan["runner"]["blockedReason"] != "waiting_parent_agent"
                {
                    plan["status"] = json!("accepted");
                    plan["delegationOrigin"]["phase"] = json!("queued");
                    plan["updatedAt"] = json!(&at);
                    if self.write_plan(plan).is_ok() {
                        recovered += 1;
                    }
                }
            }
        }
        let _ = self.scheduler.reconcile(workspace_id, &plans)?;
        Ok(recovered)
    }
}

#[cfg(test)]
pub(crate) mod isolation_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn maintenance_projection_keeps_large_plan_watch_facts_without_loading_goal() {
        let directory = tempdir().unwrap();
        let supervisor = SessionSupervisor::new(directory.path(), None);
        let path = supervisor.plan_file("plan-large");
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let mut plan = json!({
            "planId": "plan-large", "status": "completed", "updatedAt": "2026-12-06T00:01:00Z",
            "goal": "x".repeat(LARGE_PLAN_THRESHOLD as usize + 1),
            "delegationOrigin": { "workspaceId": "w", "sessionId": "s", "phase": "completed",
                "independentVerifier": "failed" },
            "tasks": [{ "taskId": "task", "status": "completed", "updatedAt": "2026-12-06T00:00:00Z" }],
            "runner": { "verifierRuns": [{ "status": "failed", "completedAt": "2026-12-06T00:01:00Z" }] },
            "verificationReport": { "passed": false, "evidenceRefs": ["evidence-ref"] },
        });
        fs::write(&path, plan.to_string()).unwrap();
        let projected = supervisor.read_cached_plan("plan-large", true).unwrap();
        assert!(projected.get("goal").is_none());
        assert_eq!(
            crate::watchdog::watch_facts_from_plan(&projected),
            crate::watchdog::watch_facts_from_plan(&plan)
        );
        assert!(Arc::ptr_eq(
            &projected,
            &supervisor.read_cached_plan("plan-large", true).unwrap()
        ));
        assert_eq!(
            supervisor.read_projection_plan("plan-large").unwrap()["goal"],
            plan["goal"]
        );
        let replacement = path.with_extension("tmp");
        plan["runner"]["status"] = json!("stopped");
        fs::write(&replacement, plan.to_string()).unwrap();
        fs::rename(replacement, path).unwrap();
        assert_eq!(
            supervisor.read_cached_plan("plan-large", true).unwrap()["runner"]["status"],
            "stopped"
        );
    }

    #[test]
    fn shadow_session_dependencies_batch() {
        fn oracle(
            plan: &Value,
            workspace_id: &str,
            summaries: &[WorkSessionSummary],
        ) -> Option<String> {
            let deps = plan["delegationOrigin"]["dependsOn"].as_array()?;
            let mut by_session: HashMap<&str, &WorkSessionSummary> = HashMap::new();
            for s in summaries {
                if s.workspace_id == workspace_id && !s.session_id.is_empty() {
                    by_session.insert(s.session_id.as_str(), s);
                }
            }
            let mut has_failed = false;
            for dep in deps {
                let Some(dep_id) = dep.as_str().filter(|s| !s.is_empty()) else {
                    continue;
                };
                let Some(found) = by_session.get(dep_id) else {
                    return Some("dependency_missing".to_owned());
                };
                if matches!(found.status.as_str(), "failed" | "cancelled") {
                    has_failed = true;
                }
            }
            has_failed.then(|| "dependency_failed".to_owned())
        }

        let sup = SessionSupervisor::new(std::path::Path::new("."), None);
        let template = sup.summarize(&json!({}));
        let rows: Vec<_> = (0..2000)
            .map(|i| {
                let mut row = template.clone();
                row.session_id = format!("s{}", i % 401);
                row.workspace_id = format!("ws{}", i % 4);
                row.status = ["running", "failed", "cancelled"][i % 3].into();
                row
            })
            .collect();
        let plans: Vec<_> = (0..200).map(|i| json!({"delegationOrigin":{"dependsOn":[format!("s{i}"), if i % 7 == 0 { "absent" } else { "s12" }]}})).collect();
        let t = std::time::Instant::now();
        let full: Vec<_> = plans.iter().map(|p| oracle(p, "ws0", &rows)).collect();
        let baseline = t.elapsed();
        let t = std::time::Instant::now();
        let index = SessionDependencies::new(&rows);
        assert_eq!(
            index.queue_reason(&json!({"delegationOrigin":{"dependsOn":[null, ""]}}), "ws0"),
            None
        );
        assert!(index.statuses.get().is_none());
        let actual: Vec<_> = plans.iter().map(|p| index.queue_reason(p, "ws0")).collect();
        let elapsed = t.elapsed();
        assert_eq!(actual, full);
        eprintln!("session S=2000 Q=200 full={baseline:?} lazy={elapsed:?}");
    }

    #[test]
    fn browser_review_is_reconstructed_from_committed_worker_results() {
        let home = tempdir().unwrap();
        let at = now_iso();
        let store = ConversationStore::new(home.path());
        let worker = store
            .create(
                &NewConversation {
                    title: "Worker",
                    workspace_path: None,
                    mode: "chat",
                    created_at: &at,
                },
                None,
            )
            .unwrap();
        let id = worker["id"].as_str().unwrap();
        let append = |call: &str, capability: &str, status: &str, dispatch: &str, allowed: bool| {
            let grant = format!("grant-{call}");
            store.append_message_idempotent(id, &json!({
                "id":call, "role":"assistant", "content":"local.browser.interact",
                "createdAt":at, "segments":[{"type":"tool-call","toolCallId":call,
                    "result":{"toolCallId":call,"capabilityId":capability,"status":status,
                        "evidence":{"toolCallId":call,"permissionGrantId":grant,"dispatchOutcome":dispatch}}}],
                "permissionGrants":[{"toolCallId":call,"grantId":grant,"granted":allowed}]
            }), &at, None).unwrap();
        };
        let mut plan = json!({"delegationOrigin":{"workerConversationId":id}});
        append("read", "local.web.fetch", "success", "dispatched", true);
        append(
            "denied",
            "local.browser.interact",
            "denied",
            "not_dispatched",
            false,
        );
        append(
            "stale",
            "local.browser.interact",
            "failed",
            "not_dispatched",
            true,
        );
        let reopened = || SessionSupervisor::new(home.path(), None);
        reopened().bind_browser_review(&mut plan, id).unwrap();
        assert!(crate::acceptance::independent_verifier_not_required(&plan));
        append("click", "local.browser.interact", "failed", "unknown", true);
        reopened().bind_browser_review(&mut plan, id).unwrap();
        assert!(!crate::acceptance::independent_verifier_not_required(&plan));
        assert_eq!(
            plan["delegationOrigin"]["browserInteractionCallId"],
            "click"
        );
    }

    #[test]
    fn supervisor_spawns_approves_promotes_and_controls_sessions() {
        let dir = tempdir().unwrap();
        let ws = dir.path().join("workspace");
        fs::create_dir_all(&ws).unwrap();
        let host = crate::NativeProjectHost::new(dir.path(), "test", Some(4)).unwrap();
        let (entry, mut prof) = host.bind_workspace(&ws, Some("Main Bot")).unwrap();
        let scope = &entry.workspace_id;
        let parent_id = host.logical_main(&prof).unwrap();
        let profiles = host.profiles();
        prof.plan_approval = Some("writes".into());
        profiles.save(prof).unwrap();

        let sup = SessionSupervisor::new(dir.path(), Some(4));
        let spawned = sup
            .spawn_session(
                SpawnSessionRequest {
                    workspace_id: scope.clone(),
                    workspace_path: ws,
                    parent_conversation_id: parent_id,
                    anchor_message_ids: vec!["input-1".into()],
                    input_id: "1".into(),
                    surface: "tui".into(),
                    title: "Write hello".into(),
                    brief: "Create hello.txt".into(),
                    kind: "code".into(),
                    read_only: false,
                    resource_tags: Vec::new(),
                    required_capabilities: vec!["local.file.write".into()],
                    success_criteria: vec![SpawnCriterion {
                        id: Some("c1".into()),
                        kind: "file-exists".into(),
                        description: "hello.txt exists".into(),
                        command: None,
                        path: Some("hello.txt".into()),
                        expect: None,
                    }],
                    priority: "high".into(),
                    depends_on: vec![],
                    supersedes: None,
                    objective_id: None,
                    isolation: "none".into(),
                    target_repo: None,
                    base_ref: None,
                    runtime_spec: None,
                    worker_model_selection: json!({
                        "providerId": "env", "modelProviderId": "worker-config",
                        "modelId": "worker-model", "family": "openai", "reasoningEffort": "high",
                    }),
                },
                true,
            )
            .unwrap();
        assert_eq!(spawned.status, "waiting_user");
        let aid = spawned.approval_id.clone().unwrap();

        // Approval and queueing must not start execution timing.
        let approved = sup.decide_plan_approval(scope, &aid, true, true).unwrap();
        assert_eq!(approved.phase, "queued");
        let project = || {
            crate::session_projection::get_session_projected(dir.path(), &spawned.session_id, None)
                .unwrap()
        };
        let queued = project();
        assert!(queued["spawnedAt"].is_string());
        assert!(queued.get("startedAt").is_none());
        assert!(queued.get("endedAt").is_none());
        let frozen_worker = &queued["origin"]["modelSelection"]["worker"];
        assert_eq!(frozen_worker["modelId"], "worker-model");
        assert_eq!(frozen_worker["reasoningEffort"], "high");
        assert_eq!(
            frozen_worker_selection(&queued["origin"]),
            Some(frozen_worker)
        );
        assert_eq!(
            sup.read_plan(&spawned.plan_id).unwrap()["delegationOrigin"]["modelSelection"]["worker"],
            *frozen_worker
        );
        let promoted = sup.promote_queued(scope, true).unwrap();
        assert_eq!(promoted.start, vec![spawned.session_id.clone()]);

        let running = project();
        let started_at = running["startedAt"].as_str().unwrap();
        assert!(running.get("endedAt").is_none());
        let mut saved = sup.read_plan(&spawned.plan_id).unwrap();
        assert_eq!(saved["sessionExecution"]["startedAt"], started_at);
        saved["updatedAt"] = json!("2099-01-01T00:00:00.000Z");
        sup.save_plan_json(&saved).unwrap();
        assert_eq!(project()["startedAt"], started_at);
        let active = sup.to_bot_list_session(
            sup.all_delegated_summaries().into_iter().next().unwrap(),
            &SessionDependencies::new(&[]),
            &mut HashMap::new(),
            &mut HashMap::new(),
        );
        assert_eq!(active.started_at.as_deref(), Some(started_at));

        let cancelled = sup
            .control_session(scope, &spawned.session_id, "cancel", "user_stop", true)
            .unwrap();
        assert_eq!(cancelled.status, "cancelled");
        let saved = sup.read_plan(&spawned.plan_id).unwrap();
        let origin = &saved["delegationOrigin"];
        assert!(origin.get("retainedForRecovery").is_none());
        assert!(origin["cancellation"].get("preserveArtifacts").is_none());
        assert_eq!(origin["terminalEvent"]["kind"], "session_ended");
        assert_eq!(origin["terminalEvent"]["payload"]["initiatedBy"], "user");
        assert!(
            sup.inbox
                .list_recent(scope, 50)
                .iter()
                .any(|event| event["eventId"] == origin["terminalEvent"]["eventId"])
        );
        let ended = project();
        assert_eq!(ended["startedAt"], started_at);
        let ended_at = ended["endedAt"].as_str().unwrap();
        assert!(ended_at >= started_at);
        let mut saved = sup.read_plan(&spawned.plan_id).unwrap();
        assert_eq!(saved["sessionExecution"]["endedAt"], ended_at);
        saved["updatedAt"] = json!("2099-01-02T00:00:00.000Z");
        saved["delegationOrigin"]["modelSelection"]["worker"]
            .as_object_mut()
            .unwrap()
            .remove("reasoningEffort");
        sup.save_plan_json(&saved).unwrap();
        let legacy = project();
        assert_eq!(legacy["endedAt"], ended_at);
        let legacy_worker = &legacy["origin"]["modelSelection"]["worker"];
        assert_eq!(legacy_worker["modelId"], "worker-model");
        assert!(legacy_worker.get("reasoningEffort").is_none());
        assert_eq!(
            frozen_worker_selection(&legacy["origin"]),
            Some(legacy_worker)
        );
        let unresolved =
            json!({"modelSelection":canonical_model_selection_snapshot(&json!({}), "legacy")});
        assert!(frozen_worker_selection(&unresolved).is_none());
    }

    #[test]
    fn unspecified_peer_worker_persists_the_resolved_role_model() {
        let dir = tempdir().unwrap();
        let home = dir.path();
        fs::write(
            home.join("llm-providers.json"),
            json!({
                "version": 2,
                "channels": [{
                    "id": "glm-coding-plan-cn",
                    "name": "GLM",
                    "provider": "openai",
                    "providerType": "openai",
                    "authMethod": "api_key",
                    "apiKeyConfigured": true,
                    "enabled": true
                }],
                "models": [{
                    "id": "glm-5-4",
                    "groupId": "glm-coding-plan-cn",
                    "model": "glm-5.4",
                    "isDefault": true,
                    "enabled": true,
                    "reasoningEffortLevels": ["low", "high"],
                    "reasoningDefaultEffort": "high"
                }]
            })
            .to_string(),
        )
        .unwrap();
        fs::write(
            home.join("settings.json"),
            json!({
                "modelRouting": {
                    "roles": {
                        "session_worker": {
                            "mode": "fixed",
                            "modelProviderId": "glm-5-4",
                            "reasoningEffort": "high"
                        }
                    }
                }
            })
            .to_string(),
        )
        .unwrap();
        let ws = home.join("workspace");
        fs::create_dir_all(&ws).unwrap();
        let host = crate::NativeProjectHost::new(home, "test", Some(2)).unwrap();
        let (entry, mut prof) = host.bind_workspace(&ws, Some("Main Bot")).unwrap();
        let parent = host.logical_main(&prof).unwrap();
        let profiles = host.profiles();
        prof.runtime_binding = Some(peer_protocol::runtime_harness::RuntimeBinding::default());
        profiles.save(prof).unwrap();
        let sup = SessionSupervisor::new(home, Some(2));
        let spawn = |title: &str, selection: Value| {
            sup.spawn_session(
                SpawnSessionRequest {
                    workspace_id: entry.workspace_id.clone(),
                    workspace_path: ws.clone(),
                    parent_conversation_id: parent.clone(),
                    anchor_message_ids: vec!["input-1".into()],
                    input_id: "1".into(),
                    surface: "desktop".into(),
                    title: title.into(),
                    brief: "Use the real model".into(),
                    kind: "code".into(),
                    read_only: false,
                    resource_tags: Vec::new(),
                    required_capabilities: Vec::new(),
                    success_criteria: vec![SpawnCriterion {
                        id: Some("c1".into()),
                        kind: "model_review".into(),
                        description: "Done".into(),
                        command: None,
                        path: None,
                        expect: None,
                    }],
                    priority: "normal".into(),
                    depends_on: vec![],
                    supersedes: None,
                    objective_id: None,
                    isolation: "none".into(),
                    target_repo: None,
                    base_ref: None,
                    runtime_spec: None,
                    worker_model_selection: selection,
                },
                true,
            )
            .unwrap()
        };
        let unspecified = spawn(
            "placeholder",
            json!({ "modelId": "default", "modelProviderId": "native" }),
        );
        let worker = &sup.read_plan(&unspecified.plan_id).unwrap()["delegationOrigin"]["modelSelection"]
            ["worker"];
        assert_eq!(worker["modelId"], "glm-5.4");
        assert_ne!(worker["modelId"], "default");
        assert_eq!(worker["modelProviderId"], "glm-5-4");
        assert_eq!(worker["providerId"], "glm-coding-plan-cn");
        assert_eq!(worker["reasoningEffort"], "high");
        let projected =
            crate::session_projection::get_session_projected(home, &unspecified.session_id, None)
                .unwrap();
        assert_eq!(
            projected["origin"]["modelSelection"]["worker"]["modelId"],
            "glm-5.4"
        );
        assert!(frozen_worker_selection(&projected["origin"]).is_some());
        sup.cancel_session_by_agent(
            &entry.workspace_id,
            &unspecified.session_id,
            "release in-place test lease",
            true,
        )
        .unwrap();

        let explicit = spawn(
            "explicit",
            json!({
                "providerId": "env",
                "modelProviderId": "worker-config",
                "modelId": "worker-model",
                "reasoningEffort": "low",
            }),
        );
        let kept = &sup.read_plan(&explicit.plan_id).unwrap()["delegationOrigin"]["modelSelection"]
            ["worker"];
        assert_eq!(kept["modelId"], "worker-model");
        assert_eq!(kept["modelProviderId"], "worker-config");
        assert_eq!(kept["reasoningEffort"], "low");
    }

    #[test]
    fn session_execution_times_freeze_at_result_ready_and_ignore_legacy_snapshots() {
        let running = json!({"status": "executing", "delegationOrigin": {"phase": "running"}});
        let completed = json!({"status": "completed", "delegationOrigin": {"phase": "completed"}});
        for legacy in [&running, &completed] {
            assert_eq!(
                session_execution_times(legacy, &Value::Null, "unknown"),
                json!({})
            );
            assert_eq!(
                session_execution_times(legacy, legacy, "unknown"),
                json!({})
            );
        }
        let mut completed = completed;
        completed["sessionExecution"] = session_execution_times(&completed, &running, "first-end");
        assert_eq!(
            completed["sessionExecution"],
            json!({"endedAt": "first-end"})
        );
        let mut accepted = completed.clone();
        accepted["resultAcceptance"] = json!({"acceptedAt": "later"});
        assert_eq!(
            session_execution_times(&accepted, &completed, "later"),
            completed["sessionExecution"]
        );
    }

    #[test]
    fn contains_bytes_and_delegated_plan_cache_skip_non_delegated_and_track_updates() {
        assert!(contains_bytes(b"hello world", b""));
        assert!(contains_bytes(
            b"abc\"delegationOrigin\"xyz",
            b"\"delegationOrigin\""
        ));
        assert!(contains_bytes(
            b"\"delegationOrigin\"",
            b"\"delegationOrigin\""
        ));
        assert!(contains_bytes(b"aaabaaac", b"aaac"));
        assert!(!contains_bytes(b"short", b"longer-needle"));
        assert!(!contains_bytes(
            b"{\"status\":\"completed\"}",
            b"\"delegationOrigin\""
        ));

        let dir = tempdir().unwrap();
        let sup = SessionSupervisor::new(dir.path(), Some(1));
        let plans_dir = dir.path().join("goal-plans");
        fs::create_dir_all(&plans_dir).unwrap();

        // Seed 20 ordinary/non-delegated plans (one even intentionally unparseable as JSON
        // to prove the byte pre-filter skips JSON decoding completely when marker is absent)
        // plus 2 delegated plans across two workspaces.
        let mut index_lines = String::new();
        for i in 0..20 {
            let pid = format!("ord-{i}");
            let body = if i == 0 {
                "{not-valid-json-without-marker".to_owned()
            } else {
                serde_json::to_string(&json!({
                    "planId": pid,
                    "title": format!("Ordinary {i}"),
                    "status": "completed",
                    "updatedAt": "2026-11-20T00:00:00.000Z"
                }))
                .unwrap()
            };
            fs::write(plans_dir.join(format!("{pid}.json")), body).unwrap();
            index_lines.push_str(&format!("{{\"planId\":\"{pid}\"}}\n"));
        }

        let make_delegated =
            |pid: &str, ws: &str, sid: &str, status: &str, phase: &str, ts: &str| {
                json!({
                    "planId": pid,
                    "conversationId": format!("conv-{sid}"),
                    "title": format!("Task {sid}"),
                    "status": status,
                    "updatedAt": ts,
                    "delegationOrigin": {
                        "workspaceId": ws,
                        "sessionId": sid,
                        "phase": phase,
                        "readOnly": true,
                        "priority": "normal"
                    }
                })
            };

        fs::write(
            plans_dir.join("del-a.json"),
            serde_json::to_string(&make_delegated(
                "del-a",
                "ws-a",
                "sess-a",
                "running",
                "running",
                "2026-11-20T01:00:00.000Z",
            ))
            .unwrap(),
        )
        .unwrap();
        index_lines.push_str("{\"planId\":\"del-a\"}\n");

        fs::write(
            plans_dir.join("del-b.json"),
            serde_json::to_string(&make_delegated(
                "del-b",
                "ws-b",
                "sess-b",
                "completed",
                "completed",
                "2026-11-20T02:00:00.000Z",
            ))
            .unwrap(),
        )
        .unwrap();
        index_lines.push_str("{\"planId\":\"del-b\"}\n");
        fs::write(plans_dir.join("index.jsonl"), &index_lines).unwrap();

        let grouped = sup.list_all_bot_sessions();
        assert_eq!(grouped.len(), 2);
        assert_eq!(grouped["ws-a"].len(), 1);
        assert_eq!(grouped["ws-a"][0].session_id, "sess-a");
        assert_eq!(grouped["ws-a"][0].status, "running");
        assert_eq!(grouped["ws-b"].len(), 1);
        assert_eq!(grouped["ws-b"][0].status, "result_ready");

        // Out-of-process edit to existing delegated plan (even with index.jsonl unchanged and
        // altering byte length so file stamp changes reliably across coarse filesystems) is detected.
        fs::write(
            plans_dir.join("del-a.json"),
            serde_json::to_string_pretty(&make_delegated(
                "del-a",
                "ws-a",
                "sess-a",
                "completed",
                "completed",
                "2026-11-20T03:00:00.000Z",
            ))
            .unwrap(),
        )
        .unwrap();
        let ws_a_after = sup.list_bot_sessions("ws-a");
        assert_eq!(ws_a_after.len(), 1);
        assert_eq!(ws_a_after[0].status, "result_ready");

        // New delegated plan added to index.jsonl is picked up automatically.
        sup.write_plan(&make_delegated(
            "del-a2",
            "ws-a",
            "sess-a2",
            "running",
            "running",
            "2026-11-20T04:00:00.000Z",
        ))
        .unwrap();
        let ws_a_two = sup.list_bot_sessions("ws-a");
        assert_eq!(ws_a_two.len(), 2);
        assert_eq!(ws_a_two[0].session_id, "sess-a2");

        // Large (> 256 KiB) pretty-printed plan uses head+tail fast path and matches summarize(&Value).
        let filler: Vec<String> = (0..600)
            .map(|idx| format!("{idx:04}:{}", "x".repeat(512)))
            .collect();
        let large_pretty_val = json!({
            "planId": "del-large-pretty",
            "conversationId": "conv-large-pretty",
            "deliveryBinding": { "worktreePath": "/tmp/wt-large" },
            "title": "Large pretty task",
            "status": "in_progress",
            "runTrace": filler,
            "delegationOrigin": {
                "workspaceId": "ws-large",
                "sessionId": "sess-large-pretty",
                "phase": "running",
                "readOnly": false,
                "priority": "high",
                "planApprovalId": "appr-1"
            },
            "runner": { "status": "waiting_user" },
            "updatedAt": "2026-11-20T05:00:00.000Z"
        });
        let large_pretty_raw = serde_json::to_string_pretty(&large_pretty_val).unwrap();
        assert!(large_pretty_raw.len() as u64 > LARGE_PLAN_THRESHOLD);
        fs::write(plans_dir.join("del-large-pretty.json"), &large_pretty_raw).unwrap();

        // Large (> 256 KiB) single-line compact plan cleanly falls back to full-file PlanSummaryDoc.
        let large_compact_val = json!({
            "planId": "del-large-compact",
            "conversationId": "conv-large-compact",
            "title": "Large compact task",
            "status": "completed",
            "runTrace": filler,
            "delegationOrigin": {
                "workspaceId": "ws-large",
                "sessionId": "sess-large-compact",
                "phase": "completed",
                "readOnly": true,
                "priority": "normal"
            },
            "resultAcceptance": {
                "acceptedAt": "2026-11-20T06:01:00.000Z",
                "acceptedBy": "policy"
            },
            "updatedAt": "2026-11-20T06:00:00.000Z"
        });
        let large_compact_raw = serde_json::to_string(&large_compact_val).unwrap();
        assert!(large_compact_raw.len() as u64 > LARGE_PLAN_THRESHOLD);
        fs::write(plans_dir.join("del-large-compact.json"), &large_compact_raw).unwrap();

        let mut updated_index = fs::read_to_string(plans_dir.join("index.jsonl")).unwrap();
        updated_index.push_str("{\"planId\":\"del-large-pretty\"}\n");
        updated_index.push_str("{\"planId\":\"del-large-compact\"}\n");
        fs::write(plans_dir.join("index.jsonl"), updated_index).unwrap();

        let ws_large = sup.list_sessions("ws-large");
        assert_eq!(ws_large.len(), 2);
        assert_eq!(ws_large[0], sup.summarize(&large_compact_val));
        assert_eq!(ws_large[1], sup.summarize(&large_pretty_val));
    }

    #[test]
    fn list_bot_sessions_computes_completion_review_and_dependency_queue_reasons() {
        let dir = tempdir().unwrap();
        let plans_dir = dir.path().join("goal-plans");
        fs::create_dir_all(&plans_dir).unwrap();
        let convs = ConversationStore::new(dir.path());
        let child_conv = convs
            .create_project_conversation(
                &NewProjectConversation {
                    id: Some("conv-comp"),
                    title: "ManualTask",
                    workspace_id: "ws-s",
                    workspace_path: Some("/tmp/s"),
                    role: "work_session",
                    parent_conversation_id: Some("parent-s"),
                    mode: "goal",
                    created_at: "2026-11-22T00:00:00.000Z",
                },
                None,
                None,
            )
            .unwrap();
        let cid = child_conv["id"].as_str().unwrap().to_owned();
        convs
            .append_classic_message(
                &cid,
                &json!({
                    "id": "worker-msg",
                    "role": "assistant",
                    "content": "Manual check ready"
                }),
            )
            .unwrap();

        let dep_failed_plan = json!({
            "planId": "p-dep",
            "conversationId": "conv-dep",
            "title": "Failed Dep",
            "status": "failed",
            "updatedAt": "2026-11-22T00:01:00.000Z",
            "delegationOrigin": {
                "workspaceId": "ws-s",
                "sessionId": "s-dep",
                "phase": "failed"
            }
        });
        let queued_blocked_plan = json!({
            "planId": "p-qblk",
            "conversationId": "conv-qblk",
            "title": "Blocked Child",
            "status": "executing",
            "updatedAt": "2026-11-22T00:02:00.000Z",
            "delegationOrigin": {
                "workspaceId": "ws-s",
                "sessionId": "s-qblk",
                "phase": "queued",
                "dependsOn": ["s-dep"]
            },
            "runner": { "status": "waiting_user", "blockedReason": "dependency_failed" }
        });
        let comp_plan = json!({
            "planId": "p-comp",
            "conversationId": cid,
            "title": "Manual DoD Task",
            "status": "executing",
            "updatedAt": "2026-11-22T00:03:00.000Z",
            "delegationOrigin": {
                "workspaceId": "ws-s",
                "sessionId": "s-comp",
                "phase": "running"
            },
            "runner": {
                "status": "blocked",
                "blockedReason": "manual_dod_confirmation_required"
            },
            "successCriteria": [
                { "id": "m1", "kind": "manual", "description": "Sign off" }
            ],
            "tasks": []
        });

        for p in [&dep_failed_plan, &queued_blocked_plan, &comp_plan] {
            let pid = p["planId"].as_str().unwrap();
            fs::write(
                plans_dir.join(format!("{pid}.json")),
                serde_json::to_string(p).unwrap(),
            )
            .unwrap();
        }
        fs::write(
            plans_dir.join("index.jsonl"),
            "{\"planId\":\"p-dep\"}\n{\"planId\":\"p-qblk\"}\n{\"planId\":\"p-comp\"}\n",
        )
        .unwrap();

        let sup = SessionSupervisor::new(dir.path(), Some(1));
        let rows = sup.list_bot_sessions("ws-s");
        assert_eq!(rows.len(), 3);
        let qblk = rows.iter().find(|r| r.session_id == "s-qblk").unwrap();
        assert_eq!(qblk.status, "waiting_user");
        assert_eq!(qblk.queue_reason.as_deref(), Some("dependency_failed"));
        let comp = rows.iter().find(|r| r.session_id == "s-comp").unwrap();
        assert_eq!(comp.status, "waiting_user");
        assert!(comp.completion_review_required);
    }

    #[test]
    fn list_bot_sessions_computes_completion_review_excludes_matter_owned_runs() {
        let dir = tempdir().unwrap();
        let plans_dir = dir.path().join("goal-plans");
        fs::create_dir_all(&plans_dir).unwrap();

        let profiles = BotProfileStore::new(dir.path());
        let (mut profile, _) = profiles
            .create(&crate::CreateBotProfile {
                workspace_id: "ws-m",
                display_name: "MatterSupBot",
                managed: false,
                agent_conversation_id: "parent-m",
                avatar_salt: "",
            })
            .unwrap();
        profile.acceptance_policy = Some("confirm".into());
        profiles.save(profile).unwrap();

        let convs = ConversationStore::new(dir.path());
        let make_child = |id: &str, body: &str| {
            let child = convs
                .create_project_conversation(
                    &NewProjectConversation {
                        id: Some(id),
                        title: id,
                        workspace_id: "ws-m",
                        workspace_path: Some("/tmp/m"),
                        role: "work_session",
                        parent_conversation_id: Some("parent-m"),
                        mode: "goal",
                        created_at: "2026-12-14T00:00:00.000Z",
                    },
                    None,
                    None,
                )
                .unwrap();
            let cid = child["id"].as_str().unwrap().to_owned();
            convs
                .append_classic_message(
                    &cid,
                    &json!({
                        "id": format!("msg-{id}"),
                        "role": "assistant",
                        "content": body,
                    }),
                )
                .unwrap();
            cid
        };
        let matter_dod_cid = make_child("conv-m-dod", "Matter manual review ready");
        let plain_dod_cid = make_child("conv-p-dod", "Plain manual review ready");

        let plans = vec![
            json!({
                "planId": "p-m-ready",
                "conversationId": "conv-m-ready",
                "title": "Matter Ready",
                "status": "completed",
                "updatedAt": "2026-12-14T00:01:00.000Z",
                "delegationOrigin": {
                    "workspaceId": "ws-m",
                    "sessionId": "s-m-ready",
                    "phase": "completed",
                    "matterId": "matter-1",
                    "matterBriefRevision": 1,
                },
                "runner": { "enabled": true, "status": "completed" },
                "tasks": []
            }),
            json!({
                "planId": "p-m-dod",
                "conversationId": matter_dod_cid,
                "title": "Matter DoD",
                "status": "executing",
                "updatedAt": "2026-12-14T00:02:00.000Z",
                "delegationOrigin": {
                    "workspaceId": "ws-m",
                    "sessionId": "s-m-dod",
                    "phase": "running",
                    "matterId": "matter-2",
                    "matterBriefRevision": 1,
                },
                "runner": {
                    "status": "blocked",
                    "blockedReason": "manual_dod_confirmation_required",
                },
                "successCriteria": [
                    { "id": "m1", "kind": "manual", "description": "Sign off" }
                ],
                "tasks": []
            }),
            json!({
                "planId": "p-p-ready",
                "conversationId": "conv-p-ready",
                "title": "Plain Ready",
                "status": "completed",
                "updatedAt": "2026-12-14T00:03:00.000Z",
                "delegationOrigin": {
                    "workspaceId": "ws-m",
                    "sessionId": "s-p-ready",
                    "phase": "completed",
                },
                "runner": { "enabled": true, "status": "completed" },
                "tasks": []
            }),
            json!({
                "planId": "p-p-dod",
                "conversationId": plain_dod_cid,
                "title": "Plain DoD",
                "status": "executing",
                "updatedAt": "2026-12-14T00:04:00.000Z",
                "delegationOrigin": {
                    "workspaceId": "ws-m",
                    "sessionId": "s-p-dod",
                    "phase": "running",
                },
                "runner": {
                    "status": "blocked",
                    "blockedReason": "manual_dod_confirmation_required",
                },
                "successCriteria": [
                    { "id": "p1", "kind": "manual", "description": "Sign off" }
                ],
                "tasks": []
            }),
        ];

        let mut index = String::new();
        for p in &plans {
            let pid = p["planId"].as_str().unwrap();
            fs::write(
                plans_dir.join(format!("{pid}.json")),
                serde_json::to_string(p).unwrap(),
            )
            .unwrap();
            index.push_str(&format!("{{\"planId\":\"{pid}\"}}\n"));
        }
        fs::write(plans_dir.join("index.jsonl"), index).unwrap();

        let sup = SessionSupervisor::new(dir.path(), Some(1));
        let rows = sup.list_bot_sessions("ws-m");
        // Neither unregistered bound file can manufacture a session. The real
        // v10 pair is covered by matter_owned_plans_suppress_legacy_confirm_and_completion_review_flags.
        assert_eq!(rows.len(), 2);
        assert!(!rows.iter().any(|r| r.session_id.starts_with("s-m-")));

        let p_ready = rows.iter().find(|r| r.session_id == "s-p-ready").unwrap();
        assert!(p_ready.matter_owner.is_none());
        assert_eq!(p_ready.status, "result_ready");
        assert_eq!(p_ready.result_confirmation_required, Some(true));

        let p_dod = rows.iter().find(|r| r.session_id == "s-p-dod").unwrap();
        assert!(p_dod.matter_owner.is_none());
        assert!(p_dod.completion_review_required);
    }

    struct DenyAllPermission;
    impl PermissionInput for DenyAllPermission {
        fn decide<'a>(
            &'a mut self,
            _prompt: Value,
            _cancel: &'a CancellationToken,
        ) -> std::pin::Pin<
            Box<
                dyn std::future::Future<
                        Output = peer_runtime::session_host::LocalPermissionDecision,
                    > + 'a,
            >,
        > {
            Box::pin(async { peer_runtime::session_host::LocalPermissionDecision::Deny })
        }
    }

    #[tokio::test]
    async fn missing_target_workspace_fails_session_cleanly_instead_of_hanging() {
        let dir = tempdir().unwrap();
        let ws = dir.path().join("workspace");
        fs::create_dir_all(&ws).unwrap();
        let sup = SessionSupervisor::new(dir.path(), Some(1));
        let missing_ws = dir.path().join("deleted-workspace");

        let spawned = sup
            .spawn_session(
                SpawnSessionRequest {
                    workspace_id: "ws-miss".into(),
                    workspace_path: ws.clone(),
                    parent_conversation_id: "conv-parent".into(),
                    anchor_message_ids: vec!["input-1".into()],
                    input_id: "1".into(),
                    surface: "desktop".into(),
                    kind: "ui".into(),
                    title: "Missing Workspace Task".into(),
                    brief: "Read files".into(),
                    success_criteria: vec![SpawnCriterion {
                        id: Some("c1".into()),
                        kind: "model_review".into(),
                        description: "Done".into(),
                        command: None,
                        path: None,
                        expect: None,
                    }],
                    resource_tags: Vec::new(),
                    required_capabilities: vec!["read_file".into()],
                    depends_on: vec![],
                    priority: "normal".into(),
                    read_only: true,
                    isolation: "none".into(),
                    objective_id: None,
                    supersedes: None,
                    target_repo: None,
                    base_ref: None,
                    runtime_spec: None,
                    worker_model_selection: json!({ "modelProviderId": "m-1" }),
                },
                true,
            )
            .unwrap();
        sup.promote_queued("ws-miss", true).unwrap();

        let mut plan = sup.read_plan(&spawned.plan_id).unwrap();
        plan["targetWorkspacePath"] = json!(missing_ws);
        plan["originWorkspacePath"] = json!(missing_ws);
        sup.write_plan(&plan).unwrap();

        let dummy_model = peer_runtime::model::NativeModel::new(
            peer_runtime::model::ModelConfig {
                endpoint: "http://127.0.0.1:9/chat/completions".into(),
                model: "mock".into(),
                provider: "openai".into(),
                wire: peer_runtime::model::wire::Wire::Chat,
                generation: peer_runtime::model::wire::GenerationOptions::default(),
            },
            None,
            std::time::Duration::from_secs(1),
        )
        .unwrap();
        let mut perm = DenyAllPermission;
        let cancel = CancellationToken::new();
        let err = sup
            .run_session_episode_with_verifier(
                "ws-miss",
                &spawned.session_id,
                &dummy_model,
                None,
                &mut perm,
                4,
                &cancel,
                true,
            )
            .await
            .err()
            .expect("missing target workspace should fail session");
        assert_eq!(err.code, "WORKSPACE_NOT_FOUND");

        let updated = sup.read_plan(&spawned.plan_id).unwrap();
        assert_eq!(updated["status"], "failed");
        assert_eq!(updated["delegationOrigin"]["phase"], "failed");
        assert_eq!(updated["failure"]["code"], "WORKSPACE_NOT_FOUND");
        assert_eq!(updated["tasks"][0]["status"], "failed");
        let events = sup.inbox.list_recent("ws-miss", 50);
        assert!(events.iter().any(|e| {
            e["kind"] == "session_ended"
                && e["sessionId"] == spawned.session_id
                && e["payload"]["status"] == "failed"
                && e["payload"]["failureCode"] == "WORKSPACE_NOT_FOUND"
        }));
    }

    #[tokio::test]
    async fn recover_workspace_requeues_orphaned_non_legacy_executing_session() {
        let dir = tempdir().unwrap();
        let ws = dir.path().join("workspace");
        fs::create_dir_all(&ws).unwrap();
        let sup = SessionSupervisor::new(dir.path(), Some(1));
        let spawned = sup
            .spawn_session(
                SpawnSessionRequest {
                    workspace_id: "ws-rec".into(),
                    workspace_path: ws.clone(),
                    parent_conversation_id: "conv-parent".into(),
                    anchor_message_ids: vec!["input-1".into()],
                    input_id: "1".into(),
                    surface: "desktop".into(),
                    kind: "ui".into(),
                    title: "Orphaned Worker".into(),
                    brief: "Inspect".into(),
                    success_criteria: vec![SpawnCriterion {
                        id: Some("c1".into()),
                        kind: "model_review".into(),
                        description: "Done".into(),
                        command: None,
                        path: None,
                        expect: None,
                    }],
                    resource_tags: Vec::new(),
                    required_capabilities: vec!["read_file".into()],
                    depends_on: vec![],
                    priority: "normal".into(),
                    read_only: true,
                    isolation: "none".into(),
                    objective_id: None,
                    supersedes: None,
                    target_repo: None,
                    base_ref: None,
                    runtime_spec: None,
                    worker_model_selection: json!({ "modelProviderId": "m-1" }),
                },
                true,
            )
            .unwrap();
        sup.promote_queued("ws-rec", true).unwrap();
        let running = sup.read_plan(&spawned.plan_id).unwrap();
        assert_eq!(running["status"], "executing");
        assert_eq!(running["delegationOrigin"]["phase"], "running");

        let cancel = CancellationToken::new();
        let recovered = sup
            .recover_workspace("ws-rec", &cancel, true)
            .await
            .unwrap();
        assert_eq!(recovered, 1);

        let requeued = sup.read_plan(&spawned.plan_id).unwrap();
        assert_eq!(requeued["status"], "accepted");
        assert_eq!(requeued["delegationOrigin"]["phase"], "queued");

        let promoted = sup.promote_queued("ws-rec", true).unwrap();
        assert_eq!(promoted.start, vec![spawned.session_id]);
    }

    #[test]
    fn read_report_surfaces_failure_code_and_detail_for_failed_plan() {
        let dir = tempdir().unwrap();
        let ws = dir.path().join("workspace");
        fs::create_dir_all(&ws).unwrap();
        // Write admission requires a real registered bot even in a report fixture.
        let home = dir.path().join("home");
        let host = crate::NativeProjectHost::new(&home, "report", Some(1)).unwrap();
        let (entry, profile) = host.bind_workspace(&ws, Some("Report")).unwrap();
        host.ensure_lease(&entry.workspace_id).unwrap();
        let scope = entry.workspace_id.as_str();
        let sup = host.supervisor();
        let spawned = sup
            .spawn_session(
                SpawnSessionRequest {
                    workspace_id: scope.into(),
                    workspace_path: ws,
                    parent_conversation_id: host.logical_main(&profile).unwrap(),
                    anchor_message_ids: vec!["input-1".into()],
                    input_id: "1".into(),
                    surface: "desktop".into(),
                    kind: "ui".into(),
                    title: "Fail Report".into(),
                    brief: "Edit CSS".into(),
                    success_criteria: vec![SpawnCriterion {
                        id: Some("c1".into()),
                        kind: "manual".into(),
                        description: "Done".into(),
                        command: None,
                        path: None,
                        expect: None,
                    }],
                    resource_tags: Vec::new(),
                    required_capabilities: vec!["local.file.write".into()],
                    depends_on: vec![],
                    priority: "normal".into(),
                    read_only: false,
                    isolation: "none".into(),
                    objective_id: None,
                    supersedes: None,
                    target_repo: None,
                    base_ref: None,
                    runtime_spec: None,
                    worker_model_selection: json!({}),
                },
                true,
            )
            .unwrap();
        sup.fail_session(
            scope,
            &spawned.session_id,
            "tool_not_projected",
            "tool_not_projected",
            true,
        )
        .unwrap();
        let report = sup.read_report(scope, &spawned.session_id).unwrap();
        assert_eq!(report.failure_code.as_deref(), Some("tool_not_projected"));
        assert_eq!(report.failure_detail.as_deref(), Some("tool_not_projected"));

        let mut legacy = sup.read_plan(&spawned.plan_id).unwrap();
        legacy["failure"] = json!({
            "code":"invalid_command",
            "at":legacy["failure"]["at"],
        });
        sup.write_plan(&legacy).unwrap();
        let report = sup.read_report(scope, &spawned.session_id).unwrap();
        assert_eq!(report.failure_code.as_deref(), Some("invalid_command"));
        assert!(report.failure_detail.is_none());
    }

    #[test]
    fn accepted_session_normalizes_stale_running_phase_and_settle_is_idempotent() {
        let dir = tempdir().unwrap();
        let plans_dir = dir.path().join("goal-plans");
        fs::create_dir_all(&plans_dir).unwrap();
        let plan = json!({
            "planId": "plan-idem",
            "conversationId": "conv-idem",
            "title": "Already Accepted Legacy",
            "status": "completed",
            "delegationOrigin": {
                "workspaceId": "ws-idem",
                "sessionId": "sess-idem",
                "phase": "running",
                "readOnly": true,
                "priority": "normal"
            },
            "resultAcceptance": {
                "acceptedAt": "2026-10-25T03:41:22.639Z",
                "acceptedBy": "policy",
                "verdictRef": "verdict:sess-idem:passed",
                "mode": "auto"
            },
            "updatedAt": "2026-10-25T03:41:22.639Z"
        });
        fs::write(
            plans_dir.join("plan-idem.json"),
            serde_json::to_string_pretty(&plan).unwrap(),
        )
        .unwrap();
        fs::write(
            plans_dir.join("index.jsonl"),
            "{\"planId\":\"plan-idem\"}\n",
        )
        .unwrap();

        let sup = SessionSupervisor::new(dir.path(), None);
        let summary_direct = sup.summarize(&plan);
        assert_eq!(summary_direct.status, "accepted");
        assert_eq!(summary_direct.phase, "accepted");

        let listed = sup.list_sessions("ws-idem");
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].status, "accepted");
        assert_eq!(listed[0].phase, "accepted");

        let _ = sup
            .settle_session("ws-idem", "sess-idem", true, false, None, true)
            .unwrap();
        let after = sup.read_plan("plan-idem").unwrap();
        assert_eq!(
            after["resultAcceptance"]["acceptedAt"],
            "2026-10-25T03:41:22.639Z"
        );
        let inbox_path = dir.path().join("project-runtime/ws-idem/inbox.jsonl");
        let inbox_raw = fs::read_to_string(&inbox_path).unwrap_or_default();
        assert!(
            !inbox_raw.contains("session_verified"),
            "already-accepted plan must not emit duplicate session_verified wake event: {inbox_raw}"
        );
    }

    #[test]
    fn resolve_confined_criterion_path_handles_direct_unique_subrepo_ambiguous_and_escape() {
        let dir = tempdir().unwrap();
        let ws = dir.path().join("peer-dev");
        let repo_a = ws.join("Peer-Agent/apps/desktop");
        let repo_b = ws.join("Peer-Knowledge/docs");
        fs::create_dir_all(&repo_a).unwrap();
        fs::create_dir_all(&repo_b).unwrap();
        fs::write(ws.join("root.txt"), "root").unwrap();
        fs::write(repo_a.join("settings.css"), "padding: 12px;").unwrap();
        fs::write(ws.join("Peer-Agent/shared.md"), "a").unwrap();
        fs::write(ws.join("Peer-Knowledge/shared.md"), "b").unwrap();
        fs::write(dir.path().join("outside.txt"), "secret").unwrap();

        let canon_root = fs::canonicalize(&ws).unwrap();
        assert_eq!(
            resolve_confined_criterion_path(&ws, &canon_root, "root.txt"),
            Some(fs::canonicalize(ws.join("root.txt")).unwrap())
        );
        assert_eq!(
            resolve_confined_criterion_path(&ws, &canon_root, "apps/desktop/settings.css"),
            Some(fs::canonicalize(repo_a.join("settings.css")).unwrap())
        );
        assert_eq!(
            resolve_confined_criterion_path(&ws, &canon_root, "shared.md"),
            None,
            "ambiguous path present in multiple child repos must not guess"
        );
        assert_eq!(
            resolve_confined_criterion_path(&ws, &canon_root, "../outside.txt"),
            None,
            "path escaping workspace root must be rejected"
        );
    }
}

#[cfg(test)]
mod followup_tests;

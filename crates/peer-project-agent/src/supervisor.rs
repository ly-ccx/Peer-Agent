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
pub mod delivery;
pub mod delivery_resume;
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
mod worker_lease;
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
}

#[cfg(test)]
pub(crate) mod isolation_tests;

#[cfg(test)]
mod tests;

#[cfg(test)]
mod followup_tests;

#[cfg(test)]
mod r44_parity_tests;

use plan_index::contains_bytes;
use plan_index::derive_status_fields;
use plan_index::extract_large_plan_summary;
use plan_index::file_stamp;
use plan_index::normalize_summary_phase;
use plan_index::summarize_doc;
use session_status::authorizes_objective_auto_accept;
use session_status::close_gate_passed_for_list;
pub(crate) use session_status::completed_leaf_results;
pub(crate) use session_status::derive_session_status;
use session_status::is_manual_criterion_approved;
use session_status::plan_approval_required;
use session_status::session_execution_ended;
use session_status::session_execution_times;
pub(crate) use session_status::visible_worker_result;
use worker_selection::canonical_model_selection_snapshot;
pub use worker_selection::frozen_worker_selection;
use worker_selection::normalize_model_selection_slot;
use worker_selection::placeholder_model_name;
use worker_selection::resolve_confined_criterion_path;
use worker_selection::resolved_dispatch_worker_selection;
use worker_selection::worker_slot_is_unspecified;
mod acceptance;
mod delegated_exec;
mod failure_receipts;
mod plan_dispatch;
mod plan_index;
mod plan_repository;
mod projection_read;
mod recovery_index;
mod review_projection;
mod session_control;
mod session_status;
mod worker_kernel;
mod worker_selection;
mod worker_transcript;

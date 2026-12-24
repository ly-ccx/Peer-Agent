//! Native Project Agent Host composition root (ADR 80, ADR 85, ADR 88, ADR 129–131).
//!
//! Coordinates `ProjectRegistry`, `BotProfileStore`, `HostLeaseStore`, `InputQueue`,
//! `InputDraftStore`, `ProjectInbox`, `ApprovalStore`, `MemoryStore`, `ObjectiveStore`,
//! `WatchHost`, `SessionSupervisor`, `ProjectAgentRunner`, and `BotDirectory`.

mod attempt_lease;
pub(crate) mod conversation_runtime;
mod delivery;
pub use attempt_lease::AttemptLease;
mod foreground;
mod group_speaker;
pub use group_speaker::GroupSpeaker;
mod maintenance;
mod matter_pump;
pub use conversation_runtime::ConversationHandoffRequest;
pub use maintenance::MaintenanceNeed;

use crate::matter::{ConversationThreadTarget, MatterService};
use crate::{
    AcceptanceDecision, AgentTurnOutcome, BotDirectory, BotProfile, BotProfileStore,
    ConversationSearchHit, ConversationSearchIndex, CoordinationHub, CreateBotProfile, DigestQueue,
    ExecutionObligationService, HandoffOutcome, InputDraftStore, InputQueue,
    InteractiveResultStore, MemoryCurator, MemoryMaintenance, MemoryStore, ObjectiveActionItem,
    ObjectiveActions, ObjectiveStore, ProjectError, ProjectInbox, ProjectInput,
    ProjectRecoveryBarrier, ProjectRegistry, ProjectRegistryEntry, QuestionState,
    RecoveryDiagnostic, SessionSupervisor, SpawnCriterion, SpawnSessionRequest, SubmitInputRequest,
    WatchHost, WatchPublisher, build_session_report, collect_conversation_search_documents,
    get_session_projected,
    input_delivery::{InputDeliveryBlocker, InputDeliveryStage},
    now_iso, parse_iso_ms, project_completion_review_for_plan,
    runner::{
        FailureHoldSignal, IsolatedBotContext, ProjectAgentRunner, RunTurnOptions, TurnAdmission,
        TurnEndKind,
    },
    task_result_references,
};
use peer_protocol::interactive_result::{
    InteractiveOwner, InteractiveResultReference, InteractiveResultSummary,
};
use peer_runtime::{
    CancellationToken,
    model::NativeModel,
    session_host::{EpisodeOutcome, PermissionInput},
};
use peer_store::{
    AcquireLease, ApprovalStore, ContextBoundaryCommit, ConversationStore, DirectoryLock,
    ExecutionResourceStore, HostIdentity, HostLeaseRecord, HostLeaseStore, HostSurface,
    NewProjectConversation, PolicyStore, StaleClaimQuery, StoreError, read_interactive_result,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet},
    fs,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

pub const FAMILIARIZE_READ_CAPABILITIES: [&str; 5] = [
    "local.file.list",
    "local.file.read",
    "local.git.query",
    "local.file.search",
    "local.search.aggregate",
];
pub const RESPONSIBILITY_QUESTION: &str = "这个机器人主要负责什么";
/// One background model slot per registered Bot.
const MAX_CONCURRENT_CANDIDATE_REVIEWS: usize = 1;

pub struct IsolatedBotTurn<'a> {
    pub workspace_id: &'a str,
    pub conversation_id: &'a str,
    pub input_id: &'a str,
    pub text: &'a str,
    pub attachments: Vec<Value>,
    pub context: IsolatedBotContext,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FamiliarizeKind {
    Skipped,
    Blank,
    Research { session_id: Option<String> },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StartFamiliarizeResult {
    pub kind: FamiliarizeKind,
    pub reused: bool,
}

fn read_git_head_snapshot(ws_path: &Path) -> Option<(String, Option<String>)> {
    let git_dir = ws_path.join(".git");
    if !git_dir.is_dir() {
        return None;
    }
    let head = fs::read_to_string(git_dir.join("HEAD")).ok()?;
    let ref_path = head.trim().strip_prefix("ref:")?.trim();
    let branch = ref_path.strip_prefix("refs/heads/")?.trim();
    if branch.is_empty() {
        return None;
    }
    let commit = fs::read_to_string(git_dir.join(ref_path))
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty());
    Some((branch.to_owned(), commit))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LeaseStatus {
    Acquired { took_over: bool },
    HeldByOther(HostLeaseRecord),
}

#[derive(Debug, Clone)]
pub struct HostTickReport {
    pub workspace_id: String,
    pub held_lease: bool,
    pub inputs_consumed: usize,
    pub bot_turns_run: usize,
    pub sessions_promoted: usize,
    pub sessions_executed: usize,
    pub wake_turns_run: usize,
    pub last_turn: Option<AgentTurnOutcome>,
}

#[derive(Debug, Clone)]
pub struct ForegroundTickReport {
    pub workspace_id: String,
    pub held_lease: bool,
    pub inputs_consumed: usize,
    pub delivery_commit_failed: bool,
    pub bot_turns_run: usize,
    pub promoted_session_ids: Vec<String>,
    pub wake_turns_run: usize,
    pub last_turn: Option<AgentTurnOutcome>,
    /// The foreground slice settled its interrupted input and needs a fresh stop token.
    pub continue_user_inputs: bool,
}

pub const WORKTREE_GC_MIN_INTERVAL_MS: i64 = 15 * 60 * 1000;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MaintenanceReport {
    pub watchdog_events: usize,
    pub watch_observations: usize,
    pub watch_signals: usize,
    pub memory_maintained_ids: Vec<String>,
    pub curator_learned_ids: Vec<String>,
    pub flushed_digest: bool,
    pub recovered_verifications: usize,
    pub settled_deliveries: usize,
    #[serde(default)]
    pub reclaimed_worktrees: usize,
    #[serde(default)]
    pub trimmed_worktree_caches: usize,
    #[serde(default)]
    pub self_healed_worktrees: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FailureHold {
    pub reason: String,
    pub hold_until_ms: i64,
    pub consecutive_holds: u32,
    pub last_error: String,
    pub updated_at: String,
}

struct WakeAdmission<'a> {
    active: &'a Mutex<HashSet<String>>,
    workspace_id: &'a str,
}

pub(crate) struct ConversationAdmission<'a> {
    active: &'a Mutex<HashMap<String, String>>,
    conversation: &'a str,
    process_lock: Option<DirectoryLock>,
}

impl Drop for ConversationAdmission<'_> {
    fn drop(&mut self) {
        drop(self.process_lock.take());
        self.active
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(self.conversation);
    }
}

impl Drop for WakeAdmission<'_> {
    fn drop(&mut self) {
        if let Ok(mut active) = self.active.lock() {
            active.remove(self.workspace_id);
        }
    }
}

struct ActiveWakeEntry {
    turn_id: String,
    cancel: CancellationToken,
    preempted: Arc<AtomicBool>,
}

struct ActiveWakeGuard<'a> {
    active: &'a Mutex<HashMap<String, ActiveWakeEntry>>,
    workspace_id: &'a str,
    preempted: Arc<AtomicBool>,
}

impl Drop for ActiveWakeGuard<'_> {
    fn drop(&mut self) {
        if let Ok(mut active) = self.active.lock()
            && active
                .get(self.workspace_id)
                .is_some_and(|entry| Arc::ptr_eq(&entry.preempted, &self.preempted))
        {
            active.remove(self.workspace_id);
        }
    }
}

/// Host-owned RAII permit bounding concurrent candidate reviews per workspace and
/// enforcing single-flight per `(workspace_id, matter_id)`.
pub struct CandidateReviewPermit {
    turn_id: String,
    active: Arc<Mutex<HashMap<(String, String), ActiveWakeEntry>>>,
    workspace_id: String,
    matter_id: String,
    cancel: CancellationToken,
    preempted: Arc<AtomicBool>,
}

impl CandidateReviewPermit {
    pub fn turn_id(&self) -> &str {
        &self.turn_id
    }
    pub fn workspace_id(&self) -> &str {
        &self.workspace_id
    }

    pub fn matter_id(&self) -> &str {
        &self.matter_id
    }

    pub fn cancel_token(&self) -> &CancellationToken {
        &self.cancel
    }

    pub fn was_preempted(&self) -> bool {
        self.preempted.load(Ordering::SeqCst)
    }
}

impl Drop for CandidateReviewPermit {
    fn drop(&mut self) {
        if let Ok(mut active) = self.active.lock() {
            active.remove(&(self.workspace_id.clone(), self.matter_id.clone()));
        }
    }
}

pub(crate) type MatterChangedListener = Arc<dyn Fn(&str, &str, u64) + Send + Sync>;

pub type InputsConsumedListener = Arc<dyn Fn(&str, &str, usize) + Send + Sync>;

pub use crate::runtime_binding::DirectRuntimeSelection;

/// Preview only. Claim rechecks the exact head and active lease before dispatch.
pub struct PreparedInputDelivery {
    epoch: String,
    head: Option<(String, peer_store::matter::v10::InputAdmission)>,
}
impl PreparedInputDelivery {
    pub fn first_runtime_override(
        &self,
    ) -> Option<&peer_protocol::runtime_harness::RuntimeBinding> {
        self.head.as_ref().map(|(_, a)| &a.binding)
    }
}

type ResourceQuiesceEntry = ((i64, i64, i64), i64);

pub struct NativeProjectHost {
    #[cfg(test)]
    pub(crate) short_input_lease: bool,
    data_home: PathBuf,
    host_identity: HostIdentity,
    registry: ProjectRegistry,
    profiles: BotProfileStore,
    leases: HostLeaseStore,
    coordination: Arc<CoordinationHub>,
    recovery: ProjectRecoveryBarrier,
    watch_publisher: WatchPublisher,
    inputs: InputQueue,
    drafts: InputDraftStore,
    inbox: ProjectInbox,
    approvals: ApprovalStore,
    memory: MemoryStore,
    memory_maintenance: MemoryMaintenance,
    memory_curator: MemoryCurator,
    objectives: ObjectiveStore,
    objective_actions: ObjectiveActions,
    watches: WatchHost,
    supervisor: Arc<SessionSupervisor>,
    runner: ProjectAgentRunner,
    failure_holds: Mutex<HashMap<String, FailureHold>>,

    active_inputs: Mutex<HashMap<String, foreground::ActiveInput>>,
    active_wake_trials: Mutex<HashSet<String>>,
    active_wakes: Mutex<HashMap<String, ActiveWakeEntry>>,
    active_candidate_reviews: Arc<Mutex<HashMap<(String, String), ActiveWakeEntry>>>,
    active_conversations: Mutex<HashMap<String, String>>,
    worktree_gc_last_run: Mutex<HashMap<String, i64>>,
    maintenance_resource_quiesce: Mutex<HashMap<String, ResourceQuiesceEntry>>,
    directory: BotDirectory,
    conversations: ConversationStore,
    digests: DigestQueue,
    interactive_results: InteractiveResultStore,
    inputs_consumed_listener: Mutex<Option<InputsConsumedListener>>,
    pub(crate) group_listener: Arc<Mutex<Option<crate::group_chat::GroupListener>>>,
    pub(crate) matter_changed_listener: Arc<Mutex<Option<MatterChangedListener>>>,
    pump_flights: Mutex<HashMap<String, Arc<matter_pump::Flight>>>,
}

fn reap_stale_resource_claims(home: &Path, current_host_epoch: &str) -> Result<(), ProjectError> {
    // A process starts once. Later host objects in that process share its live
    // claims, so only the first open of this data home sweeps the previous
    // process. A new OS process has a fresh set and sweeps again.
    static SWEPT: std::sync::Mutex<Vec<PathBuf>> = std::sync::Mutex::new(Vec::new());
    let key = home.canonicalize().unwrap_or_else(|_| home.to_path_buf());
    let mut swept = SWEPT.lock().unwrap_or_else(|poison| poison.into_inner());
    if swept.iter().any(|path| path == &key) {
        return Ok(());
    }
    if ExecutionResourceStore::open_existing(home).is_err() {
        swept.push(key);
        return Ok(());
    }
    let mut store = ExecutionResourceStore::open_existing_writable(home)
        .map_err(|error| ProjectError::code(error.code()))?;
    let now = now_iso();
    store
        .reap_stale_claims(&StaleClaimQuery {
            current_host_epoch,
            now: &now,
            // This process just started. A recorder is kept only when its pid
            // and start time are proven to be the same live process. Unproven
            // recorders from the previous process are dead.
            recorder_alive: &|_| false,
        })
        .map_err(|error| ProjectError::code(error.code()))?;
    swept.push(key);
    Ok(())
}

pub(crate) fn bind_attempt_failure(
    facts: peer_protocol::projection::FailureFacts,
    turn_id: &str,
) -> peer_protocol::projection::FailureV1 {
    use peer_protocol::projection::{FailureSubjectV1, is_opaque_reference};
    let attempt_id = if is_opaque_reference(turn_id) {
        turn_id.to_owned()
    } else {
        format!("att-{}", &crate::sha256_json(&json!(turn_id))[..32])
    };
    facts
        .bind(
            FailureSubjectV1::Attempt { attempt_id },
            None,
            facts.default_retryable(),
            true,
        )
        .expect("validated attempt and host-generated diagnostic references")
}

impl NativeProjectHost {
    pub fn new(
        data_home: impl AsRef<Path>,
        app_version: &str,
        concurrency: Option<usize>,
    ) -> Result<Self, ProjectError> {
        Self::new_for_surface(data_home, HostSurface::Tui, app_version, concurrency)
    }

    pub fn new_for_surface(
        data_home: impl AsRef<Path>,
        surface: HostSurface,
        app_version: &str,
        concurrency: Option<usize>,
    ) -> Result<Self, ProjectError> {
        Self::open_surface(data_home.as_ref(), surface, app_version, concurrency, false)
    }
    /// Daemon callers hold their lifetime lock and fence domain calls until
    /// recover_resources completes. Other surfaces retain synchronous admission.
    pub fn open_recovering_daemon(home: &Path, version: &str) -> Result<Self, ProjectError> {
        Self::open_surface(home, HostSurface::Desktop, version, None, true)
    }
    pub fn recover_resources(&self) -> Result<(), ProjectError> {
        reap_stale_resource_claims(&self.data_home, self.host_identity.host_id())
    }
    fn open_surface(
        data_home: &Path,
        surface: HostSurface,
        app_version: &str,
        concurrency: Option<usize>,
        deferred: bool,
    ) -> Result<Self, ProjectError> {
        let home = data_home.to_path_buf();
        let prefix = match surface {
            HostSurface::Desktop => "desktop",
            HostSurface::Tui => "tui",
        };
        let host_identity = HostIdentity::new(
            &format!("{prefix}-{}", uuid::Uuid::new_v4()),
            surface,
            std::process::id(),
            app_version,
        )?;
        peer_store::ConversationStore::new(&home).resume_usage_delivery();
        if !deferred {
            reap_stale_resource_claims(&home, host_identity.host_id())?;
        }
        let coordination = Arc::new(CoordinationHub::new());
        let supervisor = Arc::new(
            SessionSupervisor::new_for_surface(&home, surface, concurrency)
                .with_parent_coordination(Arc::clone(&coordination)),
        );
        let runner = ProjectAgentRunner::with_coordination(
            &home,
            Arc::clone(&supervisor),
            Arc::clone(&coordination),
        );
        Ok(Self {
            #[cfg(test)]
            short_input_lease: false,
            registry: ProjectRegistry::new(&home),
            profiles: BotProfileStore::new(&home),
            leases: HostLeaseStore::new(&home),
            coordination,
            recovery: ProjectRecoveryBarrier::new(&home),
            watch_publisher: WatchPublisher::new(),
            inputs: InputQueue::new(&home),
            drafts: InputDraftStore::new(&home),
            inbox: ProjectInbox::new(&home),
            approvals: ApprovalStore::new(&home),
            memory: MemoryStore::new(&home),
            memory_maintenance: MemoryMaintenance::new(&home),
            memory_curator: MemoryCurator::new(&home),
            objectives: ObjectiveStore::new(&home),
            objective_actions: ObjectiveActions::new(&home),
            watches: WatchHost::new(&home),
            directory: BotDirectory::new(&home),
            conversations: ConversationStore::new(&home),
            digests: DigestQueue::new(&home),
            interactive_results: InteractiveResultStore::new(&home),
            inputs_consumed_listener: Mutex::new(None),
            group_listener: Default::default(),
            matter_changed_listener: Default::default(),
            pump_flights: Default::default(),
            supervisor,
            runner,
            failure_holds: Mutex::new(HashMap::new()),

            active_inputs: Mutex::default(),
            active_wake_trials: Mutex::new(HashSet::new()),
            active_wakes: Mutex::new(HashMap::new()),
            active_candidate_reviews: Arc::new(Mutex::new(HashMap::new())),
            active_conversations: Mutex::new(HashMap::new()),
            worktree_gc_last_run: Mutex::new(HashMap::new()),
            maintenance_resource_quiesce: Mutex::new(HashMap::new()),
            host_identity,
            data_home: home,
        })
    }

    pub fn data_home(&self) -> &Path {
        &self.data_home
    }
    pub fn host_identity(&self) -> &HostIdentity {
        &self.host_identity
    }
    pub fn host_id(&self) -> &str {
        self.host_identity.host_id()
    }
    pub fn lease_epoch(&self, workspace_id: &str) -> Option<String> {
        self.coordination.lease_epoch(workspace_id)
    }
    pub fn owned_workspaces(&self) -> Vec<String> {
        self.coordination.owned_workspaces()
    }
    pub fn interactive_results(&self) -> &InteractiveResultStore {
        &self.interactive_results
    }
    pub fn set_interactive_bridge(&self, bridge: Option<Arc<dyn crate::InteractiveContentBridge>>) {
        self.supervisor.set_interactive_bridge(bridge);
    }
    pub fn set_interactive_enabled_override(&self, enabled: Option<bool>) {
        self.supervisor.set_interactive_enabled_override(enabled);
    }
    pub fn is_interactive_publishing_available(&self) -> bool {
        self.supervisor.is_interactive_publishing_available()
    }
    pub fn registry(&self) -> &ProjectRegistry {
        &self.registry
    }
    pub fn profiles(&self) -> &BotProfileStore {
        &self.profiles
    }
    pub fn inputs(&self) -> &InputQueue {
        &self.inputs
    }
    pub fn drafts(&self) -> &InputDraftStore {
        &self.drafts
    }
    pub fn inbox(&self) -> &ProjectInbox {
        &self.inbox
    }
    pub fn approvals(&self) -> &ApprovalStore {
        &self.approvals
    }
    pub fn memory_policy(
        &self,
        workspace_id: &str,
    ) -> crate::memory::policy::EffectiveMemoryPolicy {
        use crate::memory::policy::{effective_memory_policy, known_policy_scope, unknown_scope};
        if !known_policy_scope(&self.data_home, workspace_id) {
            return unknown_scope(&self.data_home, workspace_id);
        }
        effective_memory_policy(&self.data_home, workspace_id)
    }

    pub fn apply_memory_policy(
        &self,
        workspace_id: &str,
        patch: &crate::memory::policy::PolicyPatch,
        revisions: &crate::memory::policy::PolicyRevisions,
    ) -> crate::memory::policy::AppliedPolicyReceipt {
        crate::memory::policy::apply_memory_policy(&self.data_home, workspace_id, patch, revisions)
    }

    pub fn memory(&self) -> &MemoryStore {
        &self.memory
    }
    pub fn objectives(&self) -> &ObjectiveStore {
        &self.objectives
    }
    pub fn objective_actions(&self) -> &ObjectiveActions {
        &self.objective_actions
    }
    pub fn watches(&self) -> &WatchHost {
        &self.watches
    }
    pub fn watch_publisher(&self) -> &WatchPublisher {
        &self.watch_publisher
    }
    pub fn recovery(&self) -> &ProjectRecoveryBarrier {
        &self.recovery
    }
    pub fn memory_maintenance(&self) -> &MemoryMaintenance {
        &self.memory_maintenance
    }
    pub fn memory_curator(&self) -> &MemoryCurator {
        &self.memory_curator
    }
    pub fn supervisor(&self) -> &SessionSupervisor {
        &self.supervisor
    }
    pub fn runner(&self) -> &ProjectAgentRunner {
        &self.runner
    }
    pub fn set_tool_projection_mode(&self, mode: crate::ToolProjectionMode) {
        self.runner.set_projection_mode(mode);
    }
    pub fn set_inputs_consumed_listener(&self, listener: Option<InputsConsumedListener>) {
        if let Ok(mut guard) = self.inputs_consumed_listener.lock() {
            *guard = listener;
        }
    }
    pub fn set_group_listener(&self, listener: Option<crate::group_chat::GroupListener>) {
        if let Ok(mut slot) = self.group_listener.lock() {
            *slot = listener;
        }
    }
    pub fn set_matter_changed_listener(&self, listener: Option<MatterChangedListener>) {
        if let Ok(mut slot) = self.matter_changed_listener.lock() {
            *slot = listener;
        }
    }

    pub(crate) fn publish_matter_changes(&self, workspace: &str, receipts: &[Value]) {
        self.notify_matters(
            workspace,
            receipts.iter().filter_map(|receipt| {
                Some((receipt["matterId"].as_str()?, receipt["revision"].as_u64()?))
            }),
        );
    }

    fn notify_matters<'a>(&self, workspace: &str, changes: impl Iterator<Item = (&'a str, u64)>) {
        let listener = self
            .matter_changed_listener
            .lock()
            .ok()
            .and_then(|slot| slot.clone());
        if let Some(listener) = listener {
            for (id, revision) in changes {
                listener(workspace, id, revision);
            }
        }
    }

    pub fn logical_main(&self, profile: &BotProfile) -> Result<String, ProjectError> {
        Ok(foreground::Foreground::open(self, profile)?.logical)
    }

    pub fn settle_worker_matter(&self, workspace: &str) {
        if self.holds_lease(workspace)
            && self
                .profiles
                .read(workspace)
                .filter(BotProfile::is_active)
                .is_some_and(|p| self.logical_main(&p).is_ok())
            && let Ok(receipts) =
                MatterService::new(&self.data_home).reconcile_controls(&self.supervisor, workspace)
        {
            self.publish_matter_changes(workspace, &receipts);
        }
    }

    pub fn directory(&self) -> &BotDirectory {
        &self.directory
    }
    pub fn conversations(&self) -> &ConversationStore {
        &self.conversations
    }
    pub fn digests(&self) -> &DigestQueue {
        &self.digests
    }
    pub fn coordination(&self) -> &Arc<CoordinationHub> {
        &self.coordination
    }
    pub fn obligation_service(&self) -> ExecutionObligationService<'_> {
        ExecutionObligationService::new(&self.data_home, &self.coordination, &self.supervisor)
    }

    pub fn close(&self) {
        self.release_all_leases();
    }
}

impl Drop for NativeProjectHost {
    fn drop(&mut self) {
        self.release_all_leases();
    }
}

/// Host-side routine lifecycle absorption (`wake-wait.mjs#hostWakeWait`): suppress redundant
/// wake turns when every event in the batch is a routine lifecycle update for an actively
/// advancing delegated session, or a cancellation event already initiated by the project agent
/// itself, and no session currently requires user or parent attention.
fn is_routine_host_wake_wait(events: &[Value], sessions: &[crate::WorkSessionSummary]) -> bool {
    if events.is_empty() {
        return false;
    }
    let mut active_referenced = Vec::new();
    let mut plan_approval_referenced = Vec::new();
    let mut cancelled_referenced = Vec::new();
    for ev in events {
        let kind = ev["kind"].as_str().unwrap_or("");
        let Some(sid) = ev["sessionId"].as_str().filter(|s| !s.is_empty()) else {
            return false;
        };
        if matches!(
            kind,
            "session_started"
                | "session_spawned"
                | "session_running"
                | "session_resumed"
                | "progress"
                | "session_progress"
        ) {
            if !active_referenced.contains(&sid) {
                active_referenced.push(sid);
            }
        } else if kind == "needs_user" && ev["payload"]["need"].as_str() == Some("plan_approval") {
            if !plan_approval_referenced.contains(&sid) {
                plan_approval_referenced.push(sid);
            }
        } else if (kind == "session_ended"
            && ev["payload"]["status"].as_str() == Some("cancelled")
            && ev["payload"]["initiatedBy"].as_str() == Some("project_agent"))
            || (kind == "cancelled" && ev["payload"]["status"].as_str() == Some("cancelled"))
        {
            if !cancelled_referenced.contains(&sid) {
                cancelled_referenced.push(sid);
            }
        } else {
            return false;
        }
    }
    // Self-initiated cancellation echoes never need a fresh wake turn even if unrelated
    // historical sessions are waiting or result_ready.
    if active_referenced.is_empty()
        && plan_approval_referenced.is_empty()
        && !cancelled_referenced.is_empty()
    {
        return cancelled_referenced.iter().all(|sid| {
            sessions
                .iter()
                .any(|row| row.session_id == *sid && row.status == "cancelled")
        });
    }
    let awaiting_plan_approval = |row: &crate::WorkSessionSummary| {
        row.phase == "awaiting_approval" && row.status == "waiting_user"
    };
    if sessions.iter().any(|row| {
        matches!(
            row.status.as_str(),
            "waiting_user" | "waiting_agent" | "result_ready" | "interrupted"
        ) && !awaiting_plan_approval(row)
    }) {
        return false;
    }
    active_referenced.iter().all(|sid| {
        sessions.iter().any(|row| {
            row.session_id == *sid
                && (matches!(
                    row.status.as_str(),
                    "queued" | "starting" | "running" | "verifying"
                ) || awaiting_plan_approval(row))
        })
    }) && plan_approval_referenced.iter().all(|sid| {
        sessions
            .iter()
            .any(|row| row.session_id == *sid && awaiting_plan_approval(row))
    }) && cancelled_referenced.iter().all(|sid| {
        sessions
            .iter()
            .any(|row| row.session_id == *sid && row.status == "cancelled")
    })
}

/// Helper for tests and `peer exec --bot` to serialize a compact bot list snapshot.
pub fn bot_list_json(host: &NativeProjectHost) -> Value {
    let by_ws = host.supervisor().list_all_bot_sessions();
    json!(host.directory().list(&by_ws))
}

#[cfg(test)]
#[path = "../../peer-store/tests/support/kxt_history.rs"]
#[allow(dead_code)]
mod kxt_history;

#[cfg(test)]
mod tests;

#[cfg(test)]
mod failure_hold_tests;
#[cfg(test)]
mod wake_retry_tests;

#[cfg(test)]
mod legacy_inputs;

#[cfg(test)]
mod maintenance_tests;

mod bot_lifecycle;
mod failure_holds;
mod familiarize;
mod goal_decisions;
mod input_recovery;
mod isolated_turn;
mod maintenance_cycle;
mod preemption;
mod queries;
mod user_input;
mod wake_turn;
mod worker_launch;
mod worker_recovery;
mod workspace_lease;

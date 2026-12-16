//! Native Project Agent Host composition root (ADR 80, ADR 85, ADR 88, ADR 129–131).
//!
//! Coordinates `ProjectRegistry`, `BotProfileStore`, `HostLeaseStore`, `InputQueue`,
//! `InputDraftStore`, `ProjectInbox`, `ApprovalStore`, `MemoryStore`, `ObjectiveStore`,
//! `WatchHost`, `SessionSupervisor`, `ProjectAgentRunner`, and `BotDirectory`.

pub(crate) mod conversation_runtime;
mod delivery;
mod matter_pump;
pub use conversation_runtime::ConversationHandoffRequest;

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
    input_delivery::{
        AccountAdmissionHold, InputDeliveryBlocker, InputDeliveryStage, account_admission_code,
    },
    input_queue::ConsumeOutcome,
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
/// Maximum concurrent read-only candidate review wakes per workspace (distinct `matter_id`s).
pub const MAX_CONCURRENT_CANDIDATE_REVIEWS: usize = 3;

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

struct ConversationAdmission<'a> {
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
    active: Arc<Mutex<HashMap<(String, String), ActiveWakeEntry>>>,
    workspace_id: String,
    matter_id: String,
    cancel: CancellationToken,
    preempted: Arc<AtomicBool>,
}

impl CandidateReviewPermit {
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

type MatterChangedListener = Arc<dyn Fn(&str, &str, u64) + Send + Sync>;

pub type InputsConsumedListener = Arc<dyn Fn(&str, &str, usize) + Send + Sync>;

pub use crate::runtime_binding::DirectRuntimeSelection;

/// Delivered under a specific, recovered lease epoch before model preparation.
pub struct PreparedInputDelivery {
    epoch: String,
    inputs: ConsumeOutcome,
    selected_runtime: std::sync::OnceLock<
        Result<DirectRuntimeSelection, peer_runtime::manifest::InstanceStoreError>,
    >,
}

impl PreparedInputDelivery {
    pub fn first_runtime_override(
        &self,
    ) -> Option<&peer_protocol::runtime_harness::RuntimeBinding> {
        self.inputs
            .pending_execution
            .first()
            .and_then(|i| i.runtime_override.as_ref())
    }
    pub fn first_runtime_selection(
        &self,
        home: &Path,
        profile: &BotProfile,
        recovered: Option<&peer_protocol::runtime_harness::RuntimeFrozenIdentity>,
    ) -> Result<Option<&DirectRuntimeSelection>, peer_runtime::manifest::InstanceStoreError> {
        let Some(input) = self.inputs.pending_execution.first() else {
            return Ok(None);
        };
        let parent = profile.agent_conversation_id.as_deref().unwrap_or_default();
        self.selected_runtime
            .get_or_init(|| {
                if let Some(locked) = &input.locked_runtime {
                    let workspace_path = crate::ProjectRegistry::new(home)
                        .get(&input.workspace_id)
                        .ok()
                        .flatten()
                        .map(|entry| PathBuf::from(entry.real_path))
                        .ok_or_else(|| {
                            peer_runtime::manifest::InstanceStoreError::new("WORKSPACE_NOT_FOUND")
                        })?;
                    return conversation_runtime::adopt_locked_selection(
                        &ConversationStore::new(home),
                        home,
                        &workspace_path,
                        input.thread_target.conversation(parent),
                        locked,
                        input.runtime_override.as_ref(),
                    )
                    .map_err(|error| {
                        peer_runtime::manifest::InstanceStoreError::new(
                            crate::runtime_binding::unavailable_static(&error),
                        )
                    });
                }
                DirectRuntimeSelection::resolve(
                    home,
                    input
                        .runtime_override
                        .as_ref()
                        .or(profile.runtime_binding.as_ref()),
                    recovered,
                    input.thread_target.conversation(parent) == parent,
                )
            })
            .as_ref()
            .map(Some)
            .map_err(|error| *error)
    }

    pub fn frozen_input_runtime(
        &self,
        store: &ConversationStore,
        parent: &str,
    ) -> Result<Option<peer_protocol::runtime_harness::RuntimeFrozenIdentity>, ProjectError> {
        let Some(input) = self.inputs.pending_execution.first() else {
            return Ok(None);
        };
        let cid = input.thread_target.conversation(parent);
        let Some(execution) = store.read_conversation_execution(cid)? else {
            return Ok(None);
        };
        let turn = &execution.identity.stream_id;
        if execution.attribution["workspaceId"] != input.workspace_id
            || store
                .read_committed_message(cid, turn)?
                .history
                .messages
                .iter()
                .any(|m| m["kind"] == "agent_turn")
        {
            return Ok(None);
        }
        let intake = store.read_committed_message(cid, &format!("direct-intake-{turn}"))?;
        let expected = crate::sha256_json(
            &json!({"kind":"user","anchors":[format!("input-{}",input.input_id)],"events":[]}),
        );
        intake
            .history
            .messages
            .iter()
            .find(|m| m["turnId"] == *turn && m["directIntakeDigest"] == expected)
            .and_then(|m| m.get("runtimeIdentity"))
            .map(|v| {
                serde_json::from_value(v.clone())
                    .map_err(|_| ProjectError::code("invalid_runtime_identity"))
            })
            .transpose()
    }

    pub fn has_fresh_input(&self) -> bool {
        !self.inputs.consumed.is_empty()
    }

    pub fn has_pending_execution(&self) -> bool {
        !self.inputs.pending_execution.is_empty()
    }
}

pub struct NativeProjectHost {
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
    account_admission_holds: Mutex<HashMap<String, AccountAdmissionHold>>,
    active_wake_trials: Mutex<HashSet<String>>,
    active_wakes: Mutex<HashMap<String, ActiveWakeEntry>>,
    active_candidate_reviews: Arc<Mutex<HashMap<(String, String), ActiveWakeEntry>>>,
    active_conversations: Mutex<HashMap<String, String>>,
    worktree_gc_last_run: Mutex<HashMap<String, i64>>,
    directory: BotDirectory,
    conversations: ConversationStore,
    digests: DigestQueue,
    interactive_results: InteractiveResultStore,
    inputs_consumed_listener: Mutex<Option<InputsConsumedListener>>,
    matter_changed_listener: Arc<Mutex<Option<MatterChangedListener>>>,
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
    pub async fn run_isolated_bot_turn(
        &self,
        turn: IsolatedBotTurn<'_>,
        model: &NativeModel,
        cancel: &CancellationToken,
    ) -> Result<AgentTurnOutcome, ProjectError> {
        let workspace = turn.workspace_id;
        let conversation = turn.conversation_id;
        let profile = self
            .profiles
            .read(workspace)
            .filter(BotProfile::is_active)
            .ok_or_else(|| ProjectError::code("BOT_NOT_BOUND"))?;
        if profile.is_global() && !crate::global_bot_preferences(&self.data_home)?.visible {
            return Err(ProjectError::code("BOT_NOT_BOUND"));
        }
        if self.workspace_busy(workspace) || self.inputs.has_pending(workspace) {
            return Err(ProjectError::code("BOT_TURN_IN_FLIGHT"));
        }
        if matches!(self.ensure_lease(workspace)?, LeaseStatus::HeldByOther(_)) {
            return Err(ProjectError::code("LEASE_REQUIRED"));
        }
        if !self
            .recovery
            .is_ready(workspace, self.holds_lease(workspace))
        {
            Box::pin(self.recover_workspace_barrier(workspace, cancel)).await?;
        }
        let _admitted = self
            .admit_conversation(
                workspace,
                conversation,
                profile.is_global().then_some(workspace),
            )?
            .ok_or_else(|| ProjectError::code("BOT_TURN_IN_FLIGHT"))?;
        let registered = self
            .registry
            .get(workspace)?
            .ok_or_else(|| ProjectError::code("WORKSPACE_NOT_FOUND"))?;
        let at = now_iso();
        use peer_protocol::memory::MemorySourceOrigin;
        let (role, origin) = if let Some((origin, _)) = &turn.context.bus_origin {
            ("bus_delivery", *origin)
        } else if turn.context.background {
            ("routine_run", MemorySourceOrigin::DaemonRoutine)
        } else {
            ("group_speaker", MemorySourceOrigin::GroupChat)
        };
        self.conversations.create_project_conversation(
            &NewProjectConversation {
                id: Some(conversation),
                title: &profile.display_name,
                workspace_id: workspace,
                workspace_path: Some(&registered.path),
                role,
                parent_conversation_id: profile.agent_conversation_id.as_deref(),
                mode: "project_agent",
                created_at: &at,
            },
            None,
            None,
        )?;
        let input: ProjectInput = serde_json::from_value(json!({
            "inputId":turn.input_id,"workspaceId":workspace,"surface":role, "memorySourceOrigin":origin,
            "text":turn.text,"createdAt":at,"attachments":turn.attachments,
        }))
        .map_err(|_| ProjectError::code("INVALID_INPUT"))?;
        self.conversations.append_message_idempotent(
            conversation,
            &json!({
                "id": crate::input_message_id(turn.input_id)?, "role":"user","kind":"user_input",
                "content":turn.text,"memorySourceOrigin":origin,"createdAt":at,"attachments":input.attachments,
            }),
            &at,
            None,
        )?;
        let path = Path::new(&registered.path);
        Box::pin(self.runner.run_turn_with_verifier(
            &RunTurnOptions {
                workspace_id: workspace,
                workspace_path: path,
                conversation_id: conversation,
                kind: "user",
                user_inputs: std::slice::from_ref(&input),
                wake_events: &[],
                worker_model_selection: Value::Null,
                holds_lease: true,
                manual_trial: !turn.context.background,
            },
            model,
            None,
            TurnAdmission {
                isolated: Some(&turn.context),
                ..Default::default()
            },
            cancel,
        ))
        .await
    }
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
        let home = data_home.as_ref().to_path_buf();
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
        reap_stale_resource_claims(&home, host_identity.host_id())?;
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
            matter_changed_listener: Default::default(),
            pump_flights: Default::default(),
            supervisor,
            runner,
            failure_holds: Mutex::new(HashMap::new()),
            account_admission_holds: Mutex::new(HashMap::new()),
            active_wake_trials: Mutex::new(HashSet::new()),
            active_wakes: Mutex::new(HashMap::new()),
            active_candidate_reviews: Arc::new(Mutex::new(HashMap::new())),
            active_conversations: Mutex::new(HashMap::new()),
            worktree_gc_last_run: Mutex::new(HashMap::new()),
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
    pub fn set_matter_changed_listener(&self, listener: Option<MatterChangedListener>) {
        if let Ok(mut slot) = self.matter_changed_listener.lock() {
            *slot = listener;
        }
    }

    fn publish_matter_changes(&self, workspace: &str, receipts: &[Value]) {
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

    // Backoff and exhaustion commit without an activity or a pump receipt.
    fn record_matter_failure(
        &self,
        workspace: &str,
        events: &[Value],
        now_ms: i64,
        reason: &str,
        turn: Option<&str>,
    ) -> crate::matter::Result<usize> {
        let mut rows = MatterService::new(&self.data_home)
            .record_turn_failure(workspace, events, now_ms, reason, turn)?;
        let count = rows.len();
        rows.sort_unstable();
        rows.dedup();
        self.notify_matters(workspace, rows.iter().map(|(id, rev)| (id.as_str(), *rev)));
        Ok(count)
    }

    fn pump_matter(&self, workspace: &str, main: &str) {
        if let Ok(receipts) =
            MatterService::new(&self.data_home).pump(&self.supervisor, workspace, main)
        {
            self.publish_matter_changes(workspace, &receipts);
        }
    }

    pub fn settle_worker_matter(&self, workspace: &str) {
        if !self.holds_lease(workspace) {
            return;
        }
        let Some(profile) = self.profiles.read(workspace).filter(BotProfile::is_active) else {
            return;
        };
        if let Some(main) =
            crate::runtime_binding::resolve_active_direct_conversation_id(&profile, |id| {
                self.conversations.read_metadata(id).ok()?.metadata
            })
        {
            self.pump_matter(workspace, &main);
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

    /// Bind a local folder to a persistent project Bot (register workspace, create canonical
    /// `project_agent` conversation, create profile, ensure `bot-access.sqlite` exists).
    pub fn bind_workspace(
        &self,
        workspace_path: &Path,
        display_name: Option<&str>,
    ) -> Result<(ProjectRegistryEntry, BotProfile), ProjectError> {
        let path_str = workspace_path
            .to_str()
            .ok_or_else(|| ProjectError::code("INVALID_PATH"))?;
        self.registry.check_project_path(workspace_path)?;
        let lock = self.registry.lock()?;
        let entry = self.registry.register_locked(&lock, path_str, None, None)?;
        if let Some(existing) = self.profiles.read_strict(&entry.workspace_id)? {
            if !existing.is_active() {
                return Err(ProjectError::code("ARCHIVED"));
            }
            let existing = self.bind_logical_bot(existing)?;
            return Ok((entry, existing));
        }
        let default_name = workspace_path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("Project");
        let name = display_name.unwrap_or(default_name);
        let at = now_iso();
        let conv = self.conversations.create_project_conversation(
            &NewProjectConversation {
                id: None,
                title: name,
                workspace_id: &entry.workspace_id,
                workspace_path: Some(&entry.path),
                role: "project_agent",
                parent_conversation_id: None,
                mode: "project_agent",
                created_at: &at,
            },
            None,
            None,
        )?;
        let conv_id = conv["id"]
            .as_str()
            .ok_or_else(|| ProjectError::code("CONVERSATION_CREATE_FAILED"))?;
        let (profile, _) = self.profiles.create(&CreateBotProfile {
            workspace_id: &entry.workspace_id,
            display_name: name,
            managed: false,
            agent_conversation_id: conv_id,
            avatar_salt: "",
        })?;
        let profile = self.bind_logical_bot(profile)?;
        // Ensure bot-access SQLite policy store is initialized for this data home.
        let _ = PolicyStore::new(&self.data_home);
        Ok((entry, profile))
    }

    fn renew_writer(&self, workspace: &str, now: i64) -> Result<(), ProjectError> {
        use peer_store::matter::{
            MATTER_DATABASE,
            v10::{MatterKernelV10, WorkspaceMode},
        };
        if !self.data_home.join(MATTER_DATABASE).exists() {
            return Ok(());
        }
        let unavailable = |_| ProjectError::code("MATTER_STORE_UNAVAILABLE");
        let mut k = MatterKernelV10::open_live(&self.data_home).map_err(unavailable)?;
        let Some(state) = k.workspace_writer_state(workspace).map_err(unavailable)? else {
            return Ok(());
        };
        if state.mode == WorkspaceMode::Paused {
            return Ok(());
        }
        if state.lease_until > now && state.owner != self.host_id() {
            return Err(ProjectError::code("LEASE_REQUIRED"));
        }
        k.acquire_or_renew_workspace_lease(
            workspace,
            self.host_id(),
            Some(state.generation),
            now,
            15000,
        )
        .map_err(unavailable)?;
        Ok(())
    }

    /// Acquire or heartbeat the per-workspace host lease (`host.lease`).
    pub fn ensure_lease(&self, workspace_id: &str) -> Result<LeaseStatus, ProjectError> {
        let archived = || {
            self.profiles
                .read(workspace_id)
                .is_some_and(|profile| !profile.is_active())
        };
        if archived() {
            return Err(ProjectError::code("ARCHIVED"));
        }
        let now_ms = parse_iso_ms(&now_iso()).unwrap_or(0);
        if self.coordination.heartbeat(workspace_id, now_ms)? {
            self.renew_writer(workspace_id, now_ms)?;
            if let Some(bus) = self.supervisor.scheduler().existing_bus()
                && let Some(epoch) = self.lease_epoch(workspace_id)
            {
                bus.heartbeat_holder(workspace_id, &epoch)?;
            }
            return Ok(LeaseStatus::Acquired { took_over: false });
        }
        // A recovery receipt belongs to the lease generation that ran it.
        self.recovery.drop_workspace(workspace_id);
        match self
            .leases
            .acquire(workspace_id, &self.host_identity, now_ms)?
        {
            AcquireLease::Acquired { token, took_over } => {
                // Reconstruct the on-disk generation before admitting work under this lease.
                self.memory_policy(workspace_id);
                self.coordination.insert_lease(workspace_id, token);
                if archived() {
                    self.release_lease(workspace_id)?;
                    return Err(ProjectError::code("ARCHIVED"));
                }
                if let Err(error) = self.renew_writer(workspace_id, now_ms) {
                    self.release_lease(workspace_id)?;
                    return Err(error);
                }
                Ok(LeaseStatus::Acquired { took_over })
            }
            AcquireLease::Held(record) => Ok(LeaseStatus::HeldByOther(record)),
        }
    }

    pub fn holds_lease(&self, workspace_id: &str) -> bool {
        self.coordination.holds(workspace_id)
    }

    pub fn holds_lease_generation(&self, workspace_id: &str, epoch: &str) -> bool {
        self.coordination.holds_generation(workspace_id, epoch)
    }

    fn conversation_busy(&self, conversation: &str) -> bool {
        self.active_conversations
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains_key(conversation)
    }

    fn workspace_busy(&self, workspace: &str) -> bool {
        self.active_conversations
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .values()
            .any(|owner| owner == workspace)
    }

    fn admit_conversation<'a>(
        &'a self,
        workspace: &str,
        conversation: &'a str,
        process_scope: Option<&str>,
    ) -> Result<Option<ConversationAdmission<'a>>, ProjectError> {
        let mut active = self
            .active_conversations
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let std::collections::hash_map::Entry::Vacant(entry) =
            active.entry(conversation.to_owned())
        else {
            return Ok(None);
        };
        // Desktop and TUI use separate in-memory maps. Direct threads also
        // hold a recoverable process fence shared by execution and handoff.
        let process_lock = if let Some(lock_id) = process_scope {
            if !crate::is_valid_workspace_id(lock_id) {
                return Err(ProjectError::code("INVALID_WORKSPACE"));
            }
            let path = self
                .data_home
                .join("conversations")
                .join(format!("{lock_id}.bot-turn"));
            match DirectoryLock::acquire_recoverable(&path, Duration::ZERO, None) {
                Ok(lock) => Some(lock),
                Err(StoreError::LockBusy) => return Ok(None),
                Err(error) => return Err(error.into()),
            }
        } else {
            None
        };
        entry.insert(workspace.to_owned());
        Ok(Some(ConversationAdmission {
            active: &self.active_conversations,
            conversation,
            process_lock,
        }))
    }

    pub fn new_conversation(&self, workspace: &str) -> Result<ContextBoundaryCommit, ProjectError> {
        let profile = self
            .profiles
            .read(workspace)
            .filter(BotProfile::is_active)
            .ok_or_else(|| ProjectError::code("BOT_NOT_BOUND"))?;
        if !profile.is_global() {
            return Err(ProjectError::code("GLOBAL_BOT_REQUIRED"));
        }
        let conversation = profile
            .agent_conversation_id
            .as_deref()
            .ok_or_else(|| ProjectError::code("CONVERSATION_REQUIRED"))?;
        let admission = self
            .admit_conversation(workspace, conversation, Some(workspace))?
            .ok_or_else(|| ProjectError::code("BOT_TURN_IN_FLIGHT"))?;
        self.inputs.with_idle_main(workspace, || {
            if self
                .approvals
                .list(Some(workspace), None)?
                .iter()
                .any(|approval| {
                    approval["conversationId"] == conversation
                        && approval["state"] == "open"
                        && ApprovalStore::is_project_turn(approval)
                })
                || self
                    .conversations
                    .read_conversation_execution(conversation)?
                    .is_some_and(|run| !run.permits_new_run())
            {
                return Err(ProjectError::code("BOT_TURN_IN_FLIGHT"));
            }
            if let Some(lock) = &admission.process_lock {
                lock.check_owned()?;
            }
            self.conversations
                .append_context_boundary(conversation, &now_iso(), crate::is_visible_bot_message)
                .map_err(ProjectError::from)
        })
    }

    pub fn has_pending_work(&self, workspace_id: &str) -> bool {
        self.has_runnable_input(workspace_id).unwrap_or(true)
            || self
                .supervisor
                .list_sessions(workspace_id)
                .iter()
                .any(|s| s.status == "queued")
            || self.inbox.has_pending(workspace_id)
            || MatterService::new(&self.data_home).has_work(workspace_id)
            || self
                .supervisor
                .has_due_coordination_wakes(workspace_id, parse_iso_ms(&now_iso()).unwrap_or(0))
            || self.has_due_delivery(workspace_id, parse_iso_ms(&now_iso()).unwrap_or(0))
    }

    /// Pending work that must run on the serialized foreground workspace pump
    /// (excluding independent `matter_id` candidate review wakes handled concurrently).
    pub fn has_pending_foreground_work(&self, workspace_id: &str) -> bool {
        let now_ms = parse_iso_ms(&now_iso()).unwrap_or(0);
        self.has_runnable_input(workspace_id).unwrap_or(true)
            || self
                .supervisor
                .list_sessions(workspace_id)
                .iter()
                .any(|s| s.status == "queued")
            || self.inbox.has_pending(workspace_id)
            || MatterService::new(&self.data_home)
                .has_non_candidate_review_work_at(workspace_id, now_ms)
            || self
                .supervisor
                .has_due_coordination_wakes(workspace_id, now_ms)
            || self.has_due_delivery(workspace_id, now_ms)
    }

    pub fn active_lease(
        &self,
        workspace_id: &str,
    ) -> Result<Option<HostLeaseRecord>, ProjectError> {
        let now_ms = parse_iso_ms(&now_iso()).unwrap_or(0);
        Ok(self.leases.inspect(workspace_id)?.filter(|record| {
            parse_iso_ms(&record.heartbeat_at).is_some_and(|heartbeat| {
                now_ms.saturating_sub(heartbeat) < peer_store::HOST_LEASE_STALE_MS
            })
        }))
    }

    /// Read-only inspection of an existing active lease holder.
    pub fn leases_status_readonly(&self, workspace_id: &str) -> Option<String> {
        self.active_lease(workspace_id)
            .ok()
            .flatten()
            .map(|record| record.host_id)
    }

    pub fn release_lease(&self, workspace_id: &str) -> Result<(), ProjectError> {
        self.supervisor.cancel_workspace_verifications(workspace_id);
        self.recovery.drop_workspace(workspace_id);
        self.watch_publisher.forget(workspace_id);
        self.coordination.release(workspace_id)
    }

    pub fn release_all_leases(&self) {
        if let Ok(entries) = self.registry.list() {
            for entry in entries {
                self.recovery.drop_workspace(&entry.workspace_id);
                self.watch_publisher.forget(&entry.workspace_id);
            }
        }
        self.coordination.release_all();
    }

    /// Write `host.yield` targeting the active lease holder (`true` if a holder existed,
    /// `false` if no active holder exists so the caller may acquire directly).
    pub fn request_takeover(&self, workspace_id: &str) -> Result<bool, ProjectError> {
        let now_ms = parse_iso_ms(&now_iso()).unwrap_or(0);
        let written = self
            .leases
            .request_takeover(workspace_id, &self.host_identity, now_ms)?;
        Ok(written)
    }

    /// Check whether another host has written `host.yield` targeting this host's held lease.
    pub fn takeover_requested(&self, workspace_id: &str) -> bool {
        self.coordination.takeover_requested(workspace_id)
    }

    /// Resolve a role model using this bot profile's `modelPolicy` and global `settings.json`.
    pub fn resolve_bot_model_selection(
        &self,
        workspace_id: &str,
        role: &str,
        explicit_provider: Option<&str>,
        explicit_model: Option<&str>,
        explicit_effort: Option<&str>,
        fast: bool,
    ) -> Result<
        peer_runtime::model_catalog::ExecSelection,
        peer_runtime::model_catalog::ExecSelectionError,
    > {
        let profile = self.profiles.read(workspace_id);
        peer_runtime::model_catalog::resolve_role_model(
            &self.data_home,
            role,
            profile.as_ref().and_then(|p| p.model_policy.as_ref()),
            explicit_provider,
            explicit_model,
            explicit_effort,
            fast,
        )
    }

    /// Submit a durable user input to the shared `InputQueue` (works both as Host and Client).
    pub fn submit_user_input(
        &self,
        workspace_id: &str,
        input_id: &str,
        text: &str,
        answer_to: Option<String>,
    ) -> Result<ProjectInput, ProjectError> {
        self.submit_user_input_with_attachments(workspace_id, input_id, text, answer_to, vec![])
    }

    /// Submit a durable user input with normalized multimodal attachments to `InputQueue`.
    pub fn submit_user_input_with_attachments(
        &self,
        workspace_id: &str,
        input_id: &str,
        text: &str,
        answer_to: Option<String>,
        attachments: Vec<Value>,
    ) -> Result<ProjectInput, ProjectError> {
        self.submit_user_input_full(&SubmitInputRequest {
            workspace_id,
            input_id,
            surface: "tui",
            text,
            anchor_refs: vec![],
            quote_refs: vec![],
            task_refs: vec![],
            attachment_refs: vec![],
            attachments,
            answer_to,
            history_ref: None,
            history_snapshot_id: None,
            history_confirmed: None,
        })
    }

    pub fn prepare_input_delivery(
        &self,
        workspace_id: &str,
    ) -> Result<PreparedInputDelivery, ProjectError> {
        let epoch = self
            .lease_epoch(workspace_id)
            .filter(|epoch| self.holds_lease_generation(workspace_id, epoch))
            .ok_or_else(|| ProjectError::code("LEASE_REQUIRED"))?;
        if !self.recovery.is_ready(workspace_id, true) {
            return Err(ProjectError::code("RECOVERY_REQUIRED"));
        }
        let parent = self
            .profiles
            .read(workspace_id)
            .filter(BotProfile::is_active)
            .and_then(|profile| profile.agent_conversation_id)
            .ok_or_else(|| ProjectError::code("BOT_NOT_BOUND"))?;
        let mut inputs =
            self.inputs
                .consume_with_route(workspace_id, &self.conversations, true, |input| {
                    if !self.holds_lease_generation(workspace_id, &epoch) {
                        return Err(ProjectError::code("LEASE_REQUIRED"));
                    }
                    Ok(input.thread_target.conversation(&parent).to_owned())
                })?;
        for input in &inputs.consumed {
            let thread = input.thread_target.conversation(&parent);
            self.clear_failure_hold(&Self::thread_hold_key(workspace_id, &parent, thread));
            if let Ok(listener) = self.inputs_consumed_listener.lock()
                && let Some(listener) = listener.as_ref()
            {
                listener(workspace_id, thread, 1);
            }
        }
        let mut thread_ready = HashMap::new();
        inputs.pending_execution.retain(|input| {
            let thread = input.thread_target.conversation(&parent);
            *thread_ready.entry(thread.to_owned()).or_insert_with(|| {
                self.account_admission_ready(&Self::thread_hold_key(workspace_id, &parent, thread))
            })
        });
        Ok(PreparedInputDelivery {
            epoch,
            inputs,
            selected_runtime: Default::default(),
        })
    }

    async fn run_user_input_phase(
        &self,
        workspace_id: &str,
        model: Option<&NativeModel>,
        verifier_model: Option<&NativeModel>,
        worker_model_selection: &Value,
        cancel: &CancellationToken,
        prepared: Option<PreparedInputDelivery>,
    ) -> Result<Option<(String, PathBuf, ForegroundTickReport, bool)>, ProjectError> {
        let mut report = ForegroundTickReport {
            workspace_id: workspace_id.to_owned(),
            held_lease: false,
            inputs_consumed: 0,
            delivery_commit_failed: false,
            bot_turns_run: 0,
            promoted_session_ids: Vec::new(),
            wake_turns_run: 0,
            last_turn: None,
            continue_user_inputs: false,
        };
        let profile = self
            .profiles
            .read(workspace_id)
            .filter(BotProfile::is_active)
            .ok_or_else(|| ProjectError::code("BOT_NOT_BOUND"))?;
        let conv_id = profile
            .agent_conversation_id
            .clone()
            .ok_or_else(|| ProjectError::code("CONVERSATION_REQUIRED"))?;
        let ws_entry = self
            .registry
            .get(workspace_id)?
            .ok_or_else(|| ProjectError::code("WORKSPACE_NOT_FOUND"))?;
        let ws_path = PathBuf::from(&ws_entry.path);

        let delivery = if let Some(prepared) = prepared {
            if !self.holds_lease_generation(workspace_id, &prepared.epoch) {
                return Ok(None);
            }
            prepared
        } else {
            if matches!(
                self.ensure_lease(workspace_id)?,
                LeaseStatus::HeldByOther(_)
            ) {
                return Ok(None);
            }
            if !self
                .recovery
                .is_ready(workspace_id, self.holds_lease(workspace_id))
            {
                Box::pin(self.recover_workspace_barrier(workspace_id, cancel)).await?;
            }
            self.prepare_input_delivery(workspace_id)?
        };
        let frozen = delivery.frozen_input_runtime(&self.conversations, &conv_id)?;
        let _ = delivery.first_runtime_selection(&self.data_home, &profile, frozen.as_ref());
        let PreparedInputDelivery {
            epoch,
            inputs: consumed,
            selected_runtime,
        } = delivery;
        let first_selection = selected_runtime.into_inner();
        let first_input_id = consumed
            .pending_execution
            .first()
            .map(|input| input.input_id.clone());
        report.held_lease = true;
        report.inputs_consumed = consumed.consumed.len();

        if self.takeover_requested(workspace_id) {
            report.held_lease = false;
            if !self.workspace_busy(workspace_id) {
                let _ = self.release_lease(workspace_id);
            }
            return Ok(Some((conv_id, ws_path, report, true)));
        }

        // Step 2: Run main Bot turn for each pending user input (user input priority).
        self.pump_matter_async(workspace_id, Some(&conv_id), cancel)
            .await;

        let mut pending = consumed.pending_execution;
        // Closing a turn and advancing the execution cursor are separate durable writes.
        // On restart, or on a new send after a failed turn, reconcile already-delivered
        // inputs against their terminal records before any provider or tool can run.
        let mut recovered = false;
        if pending.len() > consumed.consumed.len() {
            let threads: HashSet<_> = pending
                .iter()
                .map(|input| input.thread_target.conversation(&conv_id))
                .collect();
            let mut settled = Vec::new();
            for thread in threads {
                if self.conversation_busy(thread)
                    || (thread != conv_id && self.is_candidate_review_active(workspace_id, thread))
                    || self.is_wake_held(
                        &Self::thread_hold_key(workspace_id, &conv_id, thread),
                        parse_iso_ms(&now_iso()).unwrap_or(0),
                    )
                {
                    continue;
                }
                let inputs: Vec<_> = pending
                    .iter()
                    .filter(|input| input.thread_target.conversation(&conv_id) == thread)
                    .cloned()
                    .collect();
                settled.extend(self.settled_user_inputs(workspace_id, thread, &inputs)?);
            }
            if !settled.is_empty() {
                pending = self
                    .inputs
                    .mark_executed(workspace_id, &settled, &[], true)?;
                recovered = true;
            }
        }
        let mut blocked_threads = HashSet::new();
        for (idx, input) in pending.iter().enumerate() {
            let input_conversation = input.thread_target.conversation(&conv_id);
            let hold_key = Self::thread_hold_key(workspace_id, &conv_id, input_conversation);
            let review_active = input_conversation != conv_id
                && self.is_candidate_review_active(workspace_id, input_conversation);
            if blocked_threads.contains(input_conversation)
                || self.conversation_busy(input_conversation)
                || review_active
                || self.is_wake_held(&hold_key, parse_iso_ms(&now_iso()).unwrap_or(0))
            {
                if input_conversation != conv_id
                    && (self.conversation_busy(input_conversation) || review_active)
                    && self.preempt_candidate_review(workspace_id, input_conversation)
                {
                    report.continue_user_inputs = true;
                }
                continue;
            }
            if idx > 0
                && !self
                    .inputs
                    .pending_execution(workspace_id)?
                    .iter()
                    .any(|row| row.input_id == input.input_id)
            {
                continue;
            }
            let deferred: Vec<_> = pending[idx + 1..]
                .iter()
                .filter(|next| next.thread_target == input.thread_target)
                .cloned()
                .collect();
            if cancel.is_cancelled()
                && !self
                    .runner
                    .activity_for(workspace_id)
                    .is_some_and(|activity| {
                        activity.finished_at.is_none()
                            && activity.conversation_id == input_conversation
                            && activity.reply_to == [format!("input-{}", input.input_id)]
                    })
            {
                break;
            }
            let is_newly_consumed = consumed
                .consumed
                .iter()
                .any(|item| item.input_id == input.input_id);
            let retry_turn = self
                .inputs
                .explicit_retry_turn(workspace_id, &input.input_id)?;
            if !self.holds_lease_generation(workspace_id, &epoch) {
                return Err(ProjectError::code("LEASE_REQUIRED"));
            }
            let Some(_conversation) = self.admit_conversation(
                workspace_id,
                input_conversation,
                input.thread_target.is_direct().then_some(
                    if profile.is_global() && input_conversation == conv_id {
                        workspace_id
                    } else {
                        input_conversation
                    },
                ),
            )?
            else {
                continue;
            };
            let timed_trial = self.begin_timed_failure_trial(&hold_key);
            let next_selection;
            let selection = if first_input_id.as_deref() == Some(input.input_id.as_str()) {
                first_selection
                    .as_ref()
                    .expect("pending first input")
                    .as_ref()
                    .map_err(|error| ProjectError::code(error.code))?
            } else {
                next_selection = if let Some(locked) = &input.locked_runtime {
                    conversation_runtime::adopt_locked_selection(
                        &self.conversations,
                        &self.data_home,
                        &ws_path,
                        input_conversation,
                        locked,
                        input.runtime_override.as_ref(),
                    )?
                } else {
                    DirectRuntimeSelection::resolve(
                        &self.data_home,
                        input
                            .runtime_override
                            .as_ref()
                            .or(profile.runtime_binding.as_ref()),
                        None,
                        input_conversation == conv_id,
                    )
                    .map_err(|error| ProjectError::code(error.code))?
                };
                &next_selection
            };
            if model.is_none()
                && !matches!(
                    selection.binding.kind,
                    peer_protocol::runtime_harness::RuntimeKind::Codex
                        | peer_protocol::runtime_harness::RuntimeKind::ClaudeCode
                        | peer_protocol::runtime_harness::RuntimeKind::Acp
                )
                && report.bot_turns_run > 0
            {
                report.continue_user_inputs = true;
                break;
            }
            let result = Box::pin(self.runner.run_foreground_user_turn(
                &RunTurnOptions {
                    workspace_id,
                    workspace_path: &ws_path,
                    conversation_id: input_conversation,
                    kind: "user",
                    user_inputs: std::slice::from_ref(input),
                    wake_events: &[],
                    worker_model_selection: worker_model_selection.clone(),
                    holds_lease: true,
                    manual_trial: is_newly_consumed
                        || timed_trial
                        || retry_turn.is_some()
                        || recovered && idx == 0
                        || report.continue_user_inputs,
                },
                model,
                verifier_model,
                TurnAdmission {
                    retry_turn: retry_turn.as_deref(),
                    deferred_user_inputs: &deferred,
                    ..Default::default()
                },
                selection,
                cancel,
            ))
            .await;
            if !self.holds_lease_generation(workspace_id, &epoch) {
                return Err(ProjectError::code("LEASE_REQUIRED"));
            }
            let outcome = match result {
                Ok(outcome) => {
                    self.clear_account_admission_hold(&hold_key);
                    outcome
                }
                Err(error) => {
                    if !cancel.is_cancelled()
                        && let Some(code) = account_admission_code(error.code)
                        && let Err(record_error) = self.record_account_admission_failure(
                            workspace_id,
                            input_conversation,
                            &hold_key,
                            &input.input_id,
                            code,
                        )
                    {
                        peer_runtime::diagnostics::stderr_line(format_args!(
                            "account admission receipt could not be persisted: {}",
                            record_error.code
                        ));
                    }
                    return Err(error);
                }
            };
            self.record_failure_hold(&hold_key, &outcome, parse_iso_ms(&now_iso()).unwrap_or(0));
            self.publish_matter_changes(workspace_id, &outcome.matter_changes);
            self.pump_matter_async(workspace_id, Some(&conv_id), cancel)
                .await;
            report.delivery_commit_failed |= outcome.delivery_commit_failed;
            report.bot_turns_run += 1;
            let should_mark_executed = !matches!(
                outcome.end,
                crate::runner::TurnEndKind::Failed { .. }
                    | crate::runner::TurnEndKind::CircuitOpen
                    | crate::runner::TurnEndKind::Yielded
            );
            let stop_tick = matches!(
                outcome.end,
                crate::runner::TurnEndKind::Failed { .. }
                    | crate::runner::TurnEndKind::CircuitOpen
                    | crate::runner::TurnEndKind::UserStopped
                    | crate::runner::TurnEndKind::Yielded
            );
            let settled_failure = matches!(outcome.end, TurnEndKind::Failed { .. })
                && outcome.has_in_thread_failure_card()
                && outcome.failure_hold.is_none()
                && !outcome.delivery_commit_failed;
            if should_mark_executed || settled_failure {
                self.inputs.mark_executed(
                    workspace_id,
                    std::slice::from_ref(&input.input_id),
                    &[],
                    true,
                )?;
            }
            // A terminal rejection ends this tick, but the RPC host still
            // needs a wake for already-delivered successors (ADR 138 D5).
            if (settled_failure || matches!(outcome.end, TurnEndKind::UserStopped))
                && self.inputs.has_pending(workspace_id)
            {
                self.clear_failure_hold(&hold_key);
                report.continue_user_inputs = true;
            }
            if outcome.halt_foreground {
                report.last_turn = Some(outcome);
                drop(_conversation);
                return Ok(Some((conv_id, ws_path, report, true)));
            }
            let ends_slice = matches!(outcome.end, TurnEndKind::Yielded | TurnEndKind::UserStopped);
            report.last_turn = Some(outcome);
            drop(_conversation);
            if ends_slice || cancel.is_cancelled() {
                return Ok(Some((conv_id, ws_path, report, true)));
            }
            if stop_tick && !settled_failure {
                blocked_threads.insert(input_conversation);
            }
        }

        if self.takeover_requested(workspace_id) {
            report.held_lease = false;
            if !self.workspace_busy(workspace_id) {
                let _ = self.release_lease(workspace_id);
            }
            return Ok(Some((conv_id, ws_path, report, true)));
        }

        if report.last_turn.as_ref().is_some_and(|turn| {
            !matches!(
                turn.end,
                crate::runner::TurnEndKind::Failed { .. } | crate::runner::TurnEndKind::CircuitOpen
            )
        }) && self.has_runnable_input(workspace_id)?
        {
            report.continue_user_inputs = true;
        }

        Ok(Some((conv_id, ws_path, report, false)))
    }

    /// Recover the execution cursor from terminal user receipts after an interrupted tick.
    /// Host setup cards keep the input pending. Explicit retries own a separate attempt.
    fn settled_user_inputs(
        &self,
        workspace_id: &str,
        conversation_id: &str,
        pending: &[ProjectInput],
    ) -> Result<Vec<String>, ProjectError> {
        let mut attempts = HashMap::new();
        for input in pending {
            let retry = self
                .inputs
                .explicit_retry_turn(workspace_id, &input.input_id)?;
            attempts.insert(
                format!("input-{}", input.input_id),
                retry.as_deref().map(|token| {
                    crate::runner::user_attempt_turn_id(
                        conversation_id,
                        &input.input_id,
                        Some(token),
                    )
                }),
            );
        }
        let mut settled = HashSet::new();
        let mut legacy_cards = HashSet::new();
        let mut failed_turns = HashMap::new();
        let mut visit = |message: serde_json::Value| {
            let terminal = match (message["kind"].as_str(), message["card"].as_str()) {
                (Some("agent_turn"), _) => {
                    message["turnKind"] == "user"
                        && matches!(
                            message["meta"]["diagnosticTiming"]["outcome"].as_str(),
                            Some("stopped" | "done")
                        )
                }
                (Some("system_card"), Some("agent_stopped")) => message["turnKind"] != "wake",
                (Some("system_card"), Some("agent_unavailable")) => {
                    let eligible = message["meta"]["inputAdmissionHeld"] != true
                        && message["meta"]["inputAutoRetryHeld"] != true
                        && message["meta"]["httpStatus"] != 429
                        && !message["meta"]["errorCode"].as_str().is_some_and(|code| {
                            matches!(
                                code,
                                "model_auth_rejected"
                                    | "codex_unauthorized"
                                    | "claude_unauthorized"
                                    | "runtime_acp_auth_required"
                                    | "codex_usage_limit"
                                    | "claude_usage_limit"
                            ) || code.contains("rate_limit")
                        })
                        && message["meta"]["errorCode"]
                            .as_str()
                            .and_then(account_admission_code)
                            .is_none();
                    // Older failure cards had no replyTo. Only a matching
                    // terminal user turn can supply their missing anchor.
                    if eligible
                        && message["turnKind"].is_null()
                        && message["replyTo"].as_array().is_none_or(Vec::is_empty)
                        && let Some(id) = message["turnId"].as_str().filter(|id| !id.is_empty())
                    {
                        legacy_cards.insert(id.to_owned());
                    }
                    eligible && message["turnKind"] == "user"
                }
                _ => false,
            };
            if let Some([anchor]) = message["replyTo"].as_array().map(Vec::as_slice)
                && let Some(anchor) = anchor.as_str()
                && let Some(attempt) = attempts.get(anchor)
                && attempt.as_deref().is_none_or(|id| message["turnId"] == id)
            {
                if terminal {
                    settled.insert(anchor.to_owned());
                } else if message["kind"] == "agent_turn"
                    && message["turnKind"] == "user"
                    && message["meta"]["diagnosticTiming"]["outcome"] == "error"
                    && let Some(id) = message["turnId"].as_str()
                {
                    failed_turns.insert(id.to_owned(), anchor.to_owned());
                }
            }
        };
        match self
            .conversations
            .input_receipts(conversation_id, &attempts)
        {
            Ok(rows) => rows.into_iter().for_each(visit),
            Err(_) => {
                self.conversations.fold_committed(
                    conversation_id,
                    || (),
                    |_, row, _| {
                        visit(row);
                        Ok(())
                    },
                )?;
            }
        }
        settled.extend(
            failed_turns
                .into_iter()
                .filter_map(|(id, anchor)| legacy_cards.contains(&id).then_some(anchor)),
        );
        let settled = pending
            .iter()
            .filter(|input| settled.contains(&format!("input-{}", input.input_id)))
            .map(|input| input.input_id.clone())
            .collect();
        Ok(settled)
    }

    /// Preempt any in-flight background `wake` turn for `workspace_id` so fresh user input
    /// takes priority immediately without emitting a user-stopped card or advancing inbox cursor.
    /// Independent `matter_id` candidate reviews run off the workspace serial slot and are not
    /// preempted by main-chat input.
    pub fn preempt_active_wake(&self, workspace_id: &str) -> bool {
        let Ok(guard) = self.active_wakes.lock() else {
            return false;
        };
        let Some(entry) = guard.get(workspace_id) else {
            return false;
        };
        entry.preempted.store(true, Ordering::SeqCst);
        entry.cancel.cancel();
        true
    }

    pub fn active_candidate_review_count(&self, workspace_id: &str) -> usize {
        self.active_candidate_reviews
            .lock()
            .map(|active| active.keys().filter(|(ws, _)| ws == workspace_id).count())
            .unwrap_or(0)
    }

    pub fn active_candidate_review_workspaces(&self) -> Vec<String> {
        self.active_candidate_reviews
            .lock()
            .map(|active| {
                active
                    .keys()
                    .map(|(ws, _)| ws.clone())
                    .collect::<HashSet<_>>()
                    .into_iter()
                    .collect()
            })
            .unwrap_or_default()
    }

    pub fn is_candidate_review_active(&self, workspace_id: &str, matter_id: &str) -> bool {
        self.active_candidate_reviews.lock().is_ok_and(|active| {
            active.contains_key(&(workspace_id.to_owned(), matter_id.to_owned()))
        })
    }

    /// Preempt an active concurrent candidate review for `(workspace_id, matter_id)`.
    /// Returns `true` only on the first preemption transition (`false -> true`) so callers
    /// avoid spinning while the previous candidate review unwinds.
    pub fn preempt_candidate_review(&self, workspace_id: &str, matter_id: &str) -> bool {
        let Ok(guard) = self.active_candidate_reviews.lock() else {
            return false;
        };
        let Some(entry) = guard.get(&(workspace_id.to_owned(), matter_id.to_owned())) else {
            return false;
        };
        let newly_preempted = !entry.preempted.swap(true, Ordering::SeqCst);
        entry.cancel.cancel();
        newly_preempted
    }

    /// Preempt only those active concurrent candidate reviews in `workspace_id` whose own
    /// `matter_id` currently has pending user input. Main-chat inputs and unrelated Matters
    /// are left untouched.
    pub fn preempt_candidate_reviews_for_pending_inputs(&self, workspace_id: &str) -> usize {
        let active_matters: Vec<String> = self
            .active_candidate_reviews
            .lock()
            .map(|active| {
                active
                    .keys()
                    .filter(|(ws, _)| ws == workspace_id)
                    .map(|(_, matter_id)| matter_id.clone())
                    .collect()
            })
            .unwrap_or_default();
        if active_matters.is_empty() {
            return 0;
        }
        let Some(main_id) = self
            .profiles
            .read(workspace_id)
            .filter(BotProfile::is_active)
            .and_then(|profile| profile.agent_conversation_id)
        else {
            return 0;
        };
        let mut preempted = 0;
        for matter_id in active_matters {
            if matter_id != main_id
                && self
                    .inputs
                    .has_pending_for_conversation(workspace_id, &main_id, &matter_id)
                && self.preempt_candidate_review(workspace_id, &matter_id)
            {
                preempted += 1;
            }
        }
        preempted
    }

    pub fn has_pending_input_for_matter(&self, workspace_id: &str, matter_id: &str) -> bool {
        let Some(main_id) = self
            .profiles
            .read(workspace_id)
            .filter(BotProfile::is_active)
            .and_then(|profile| profile.agent_conversation_id)
        else {
            return false;
        };
        if matter_id == main_id {
            return false;
        }
        self.inputs
            .has_pending_for_conversation(workspace_id, &main_id, matter_id)
    }

    /// Cancel one specific active concurrent candidate review (for explicit user stop)
    /// without marking it as user-input preemption or affecting other turns.
    pub fn cancel_candidate_review(&self, workspace_id: &str, matter_id: &str) -> bool {
        let Ok(guard) = self.active_candidate_reviews.lock() else {
            return false;
        };
        let Some(entry) = guard.get(&(workspace_id.to_owned(), matter_id.to_owned())) else {
            return false;
        };
        entry.cancel.cancel();
        true
    }

    pub fn cancel_candidate_reviews(&self, workspace_id: Option<&str>) {
        if let Ok(guard) = self.active_candidate_reviews.lock() {
            for ((ws, _), entry) in guard.iter() {
                if workspace_id.is_none_or(|scope| ws == scope) {
                    entry.cancel.cancel();
                }
            }
        }
    }

    /// Atomically claim up to the remaining `MAX_CONCURRENT_CANDIDATE_REVIEWS` slots for
    /// distinct due `matter_id` candidate reviews in `workspace_id`.
    pub fn claim_candidate_review_permits(
        &self,
        workspace_id: &str,
        parent_cancel: &CancellationToken,
    ) -> Vec<CandidateReviewPermit> {
        if parent_cancel.is_cancelled()
            || !self.holds_lease(workspace_id)
            || self.takeover_requested(workspace_id)
        {
            return Vec::new();
        }
        let Some(main_id) = self
            .profiles
            .read(workspace_id)
            .filter(BotProfile::is_active)
            .and_then(|profile| profile.agent_conversation_id)
        else {
            return Vec::new();
        };
        let now_ms = parse_iso_ms(&now_iso()).unwrap_or(0);
        let Ok(matters) = MatterService::new(&self.data_home)
            .due_candidate_review_matter_ids(workspace_id, now_ms)
        else {
            return Vec::new();
        };
        if matters.is_empty() {
            return Vec::new();
        }
        let Ok(mut active) = self.active_candidate_reviews.lock() else {
            return Vec::new();
        };
        let mut current = active.keys().filter(|(ws, _)| ws == workspace_id).count();
        let mut permits = Vec::new();
        for matter_id in matters {
            if current >= MAX_CONCURRENT_CANDIDATE_REVIEWS {
                break;
            }
            if matter_id == main_id {
                continue;
            }
            let key = (workspace_id.to_owned(), matter_id.clone());
            if active.contains_key(&key)
                || self.conversation_busy(&matter_id)
                || self.is_wake_held(
                    &Self::thread_hold_key(workspace_id, &main_id, &matter_id),
                    now_ms,
                )
                || self
                    .inputs
                    .has_pending_for_conversation(workspace_id, &main_id, &matter_id)
            {
                continue;
            }
            let cancel = parent_cancel.child_token();
            let preempted = Arc::new(AtomicBool::new(false));
            active.insert(
                key,
                ActiveWakeEntry {
                    cancel: cancel.clone(),
                    preempted: Arc::clone(&preempted),
                },
            );
            current += 1;
            permits.push(CandidateReviewPermit {
                active: Arc::clone(&self.active_candidate_reviews),
                workspace_id: workspace_id.to_owned(),
                matter_id,
                cancel,
                preempted,
            });
        }
        permits
    }

    pub fn try_claim_candidate_review(
        &self,
        workspace_id: &str,
        matter_id: &str,
        parent_cancel: &CancellationToken,
    ) -> Option<CandidateReviewPermit> {
        if parent_cancel.is_cancelled() {
            return None;
        }
        let mut active = self.active_candidate_reviews.lock().ok()?;
        let key = (workspace_id.to_owned(), matter_id.to_owned());
        if active.contains_key(&key) {
            return None;
        }
        let current = active.keys().filter(|(ws, _)| ws == workspace_id).count();
        if current >= MAX_CONCURRENT_CANDIDATE_REVIEWS {
            return None;
        }
        let cancel = parent_cancel.child_token();
        let preempted = Arc::new(AtomicBool::new(false));
        active.insert(
            key,
            ActiveWakeEntry {
                cancel: cancel.clone(),
                preempted: Arc::clone(&preempted),
            },
        );
        Some(CandidateReviewPermit {
            active: Arc::clone(&self.active_candidate_reviews),
            workspace_id: workspace_id.to_owned(),
            matter_id: matter_id.to_owned(),
            cancel,
            preempted,
        })
    }

    pub async fn record_candidate_review_failure(
        &self,
        workspace_id: &str,
        matter_id: &str,
        reason: &str,
        cancel: &CancellationToken,
    ) -> Result<usize, ProjectError> {
        let now_ms = parse_iso_ms(&now_iso()).unwrap_or(0);
        let matter_service = MatterService::new(&self.data_home);
        let events: Vec<_> = matter_service
            .wake_events_at(workspace_id, now_ms)
            .map_err(|err| err.project_error())?
            .into_iter()
            .filter(|event| {
                event["targetConversationId"] == matter_id
                    && crate::matter::is_candidate_review_wake(event)
            })
            .take(4)
            .collect();
        let updated = self
            .record_matter_failure(workspace_id, &events, now_ms, reason, None)
            .map_err(|err| err.project_error())?;
        if let Some(parent_id) = self
            .profiles
            .read(workspace_id)
            .filter(BotProfile::is_active)
            .and_then(|profile| profile.agent_conversation_id)
        {
            self.pump_matter_async(workspace_id, Some(&parent_id), cancel)
                .await;
        }
        Ok(updated)
    }

    /// Persist a visible `agent_unavailable` card when host-level setup (e.g. model loading or
    /// foreground tick error) fails while pending user inputs are waiting for a reply.
    pub fn record_host_input_failure(
        &self,
        workspace_id: &str,
        code: &'static str,
    ) -> Result<bool, ProjectError> {
        self.record_host_input_failure_with_runtime(workspace_id, code, None, None)
    }
    pub fn record_host_input_failure_with_runtime(
        &self,
        workspace_id: &str,
        code: &'static str,
        denial: Option<&peer_runtime::harness::RuntimeDenied>,
        facts: Option<peer_protocol::projection::FailureFacts>,
    ) -> Result<bool, ProjectError> {
        if !self.holds_lease(workspace_id) || !self.inputs.has_pending(workspace_id) {
            return Ok(false);
        }
        let Some(profile) = self
            .profiles
            .read(workspace_id)
            .filter(BotProfile::is_active)
        else {
            return Ok(false);
        };
        let Some(conv_id) = profile.agent_conversation_id else {
            return Ok(false);
        };
        let pending = self.inputs.pending_execution(workspace_id)?;
        let Some(first) = pending.first() else {
            return Ok(false);
        };
        let conv_id = first.thread_target.conversation(&conv_id);
        let Some(_admission) = self.admit_conversation(workspace_id, conv_id, None)? else {
            return Ok(false);
        };
        let (reported, _) =
            self.conversations
                .fold_committed(conv_id, HashSet::new, |reported, row, _| {
                    if row["card"] == "agent_unavailable"
                        && row["turnKind"].is_null()
                        && row["meta"]["errorCode"] == code
                        && let Some(anchors) = row["replyTo"].as_array()
                    {
                        reported
                            .extend(anchors.iter().filter_map(Value::as_str).map(str::to_owned));
                    }
                    Ok(())
                })?;
        let anchors: Vec<_> = pending
            .iter()
            .filter(|input| input.thread_target == first.thread_target)
            .map(|input| format!("input-{}", input.input_id))
            .filter(|anchor| !reported.contains(anchor))
            .collect();
        let Some(first_anchor) = anchors.first() else {
            return Ok(false);
        };
        let key = crate::sha256_json(&json!([conv_id, first_anchor, code]));
        let turn_id = format!("turn-host-failure-{key}");
        let card_id = format!("{turn_id}-card");
        // Host and loader details may contain provider response bodies or private endpoints.
        let content = if code == "MODEL_UNAVAILABLE" {
            "代理暂时无法加载模型，请检查模型配置后重试。"
        } else {
            "代理暂时无法处理这条消息，请重试。"
        };
        let at = now_iso();
        let mut meta = json!({"errorCode": code});
        if let Some(facts) = facts {
            let retry = self.inputs.explicit_retry_turn(
                workspace_id,
                first_anchor.strip_prefix("input-").unwrap_or(first_anchor),
            )?;
            meta["failure"] = json!(bind_attempt_failure(
                facts,
                retry.as_deref().unwrap_or(&turn_id)
            ));
        }
        if let Some(denial) = denial {
            meta["runtimeAdmission"] = json!(denial);
        }
        self.conversations.append_message_idempotent(
            conv_id,
            &json!({
                "id": card_id,
                "role": "assistant",
                "kind": "system_card",
                "card": "agent_unavailable",
                "turnId": turn_id,
                "replyTo": anchors,
                "content": content,
                "actions": ["retry"],
                "meta": meta,
                "cards": [{
                    "cardId": format!("card:agent_unavailable:{turn_id}"),
                    "kind": "agent_unavailable",
                    "content": content,
                    "actions": [{
                        "id": "retry",
                        "channel": "project-agent:retry",
                        "payload": {
                            "workspaceId": workspace_id,
                            "turnId": turn_id,
                        }
                    }]
                }],
                "createdAt": at,
            }),
            &at,
            None,
        )?;
        self.runner.set_error_status(workspace_id);
        Ok(true)
    }

    fn thread_hold_key<'a>(
        workspace: &'a str,
        main: &str,
        target: &str,
    ) -> std::borrow::Cow<'a, str> {
        if target == main {
            workspace.into()
        } else {
            format!("{workspace}/matter/{target}").into()
        }
    }

    pub fn failure_hold(&self, workspace_id: &str) -> Option<FailureHold> {
        self.failure_holds.lock().ok()?.get(workspace_id).cloned()
    }

    pub fn clear_workspace_failure_holds(&self, workspace_id: &str) {
        let matter_prefix = format!("{workspace_id}/matter/");
        if let Ok(mut holds) = self.failure_holds.lock() {
            holds.retain(|key, _| key != workspace_id && !key.starts_with(&matter_prefix));
        }
    }

    pub fn any_failure_trial_due(&self, workspace_id: &str, now_ms: i64) -> bool {
        let matter_prefix = format!("{workspace_id}/matter/");
        self.failure_holds.lock().is_ok_and(|holds| {
            holds.iter().any(|(key, hold)| {
                (key == workspace_id || key.starts_with(&matter_prefix))
                    && now_ms >= hold.hold_until_ms
            })
        })
    }

    pub fn clear_failure_hold(&self, workspace_id: &str) -> bool {
        self.failure_holds
            .lock()
            .is_ok_and(|mut holds| holds.remove(workspace_id).is_some())
    }

    fn is_wake_held(&self, workspace_id: &str, now_ms: i64) -> bool {
        self.failure_hold(workspace_id)
            .is_some_and(|hold| now_ms < hold.hold_until_ms)
    }

    fn begin_timed_failure_trial(&self, key: &str) -> bool {
        let now_ms = parse_iso_ms(&now_iso()).unwrap_or(0);
        let Ok(mut holds) = self.failure_holds.lock() else {
            return false;
        };
        let Some(hold) = holds
            .get_mut(key)
            .filter(|hold| now_ms >= hold.hold_until_ms)
        else {
            return false;
        };
        // A trial that fails before producing a new signal stays rate-limited.
        hold.hold_until_ms = now_ms.saturating_add(60_000);
        true
    }

    fn account_admission_ready(&self, key: &str) -> bool {
        self.account_admission_holds
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .get(key)
            .is_none_or(|hold| hold.ready(&self.data_home))
    }

    fn clear_account_admission_hold(&self, key: &str) {
        self.account_admission_holds
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .remove(key);
    }

    fn record_account_admission_failure(
        &self,
        workspace: &str,
        conversation: &str,
        key: &str,
        input_id: &str,
        code: &'static str,
    ) -> Result<(), ProjectError> {
        let mut holds = self
            .account_admission_holds
            .lock()
            .unwrap_or_else(|err| err.into_inner());
        let hold = AccountAdmissionHold::failed(holds.get(key), input_id, code, &self.data_home);
        let paused = hold.is_held();
        holds.insert(key.to_owned(), hold);
        drop(holds);
        if !paused {
            return Ok(());
        }
        // This is a receipt for an undispatched input, without a synthetic agent turn.
        // One stable identity also prevents duplicate notices after host restart.
        let turn = format!(
            "admission-{}",
            crate::sha256_json(&json!([workspace, conversation, input_id]))
        );
        let id = format!("{turn}-card");
        if !self
            .conversations
            .read_committed_message(conversation, &id)?
            .history
            .messages
            .is_empty()
        {
            return Ok(());
        }
        let at = now_iso();
        self.conversations.append_message_idempotent(
            conversation,
            &json!({
                "id": id, "role": "assistant", "kind": "system_card",
                "card": "agent_unavailable", "turnId": turn, "replyTo": [format!("input-{input_id}")],
                "content": crate::cards::account_admission_notice(&self.data_home, code),
                "meta": { "errorCode": code, "inputAdmissionHeld": true },
                "createdAt": at,
            }),
            &at,
            None,
        )?;
        Ok(())
    }

    pub fn input_failure_hold(
        &self,
        workspace_id: &str,
        thread: &ConversationThreadTarget,
    ) -> Option<InputDeliveryBlocker> {
        let parent = self.profiles.read(workspace_id)?.agent_conversation_id?;
        let key = Self::thread_hold_key(workspace_id, &parent, thread.conversation(&parent));
        if let Some((code, at)) = self
            .account_admission_holds
            .lock()
            .ok()?
            .get(key.as_ref())
            .filter(|hold| hold.is_held())
            .map(|hold| (hold.code, hold.updated_at.clone()))
        {
            let mut blocker = InputDeliveryBlocker::new(
                InputDeliveryStage::Execution,
                code,
                self.inputs.pending_probe(workspace_id).count(),
            );
            blocker.updated_at = at;
            return Some(blocker);
        }
        let hold = self.failure_hold(&key)?;
        let code = match hold.reason.as_str() {
            "usage_limit" => "MODEL_USAGE_LIMIT",
            "circuit_open" => "MODEL_CIRCUIT_OPEN",
            "auth_rejected" => "MODEL_AUTH_REJECTED",
            _ => return None,
        };
        let count = self
            .inputs
            .pending_execution(workspace_id)
            .ok()?
            .iter()
            .filter(|input| &input.thread_target == thread)
            .count();
        if count == 0 {
            return None;
        }
        let mut blocker = InputDeliveryBlocker::new(
            InputDeliveryStage::Execution,
            code,
            u32::try_from(count).ok(),
        );
        blocker.updated_at = hold.updated_at;
        Some(blocker)
    }

    fn record_failure_hold(&self, workspace_id: &str, outcome: &AgentTurnOutcome, now_ms: i64) {
        let Some(signal) = &outcome.failure_hold else {
            if !matches!(
                outcome.end,
                TurnEndKind::Failed { .. }
                    | TurnEndKind::CircuitOpen
                    | TurnEndKind::UserStopped
                    | TurnEndKind::Preempted
            ) {
                self.clear_failure_hold(workspace_id);
            }
            return;
        };
        let Ok(mut holds) = self.failure_holds.lock() else {
            return;
        };
        let (reason, last_error) = match signal {
            FailureHoldSignal::UsageLimit { last_error, .. } => {
                ("usage_limit", last_error.as_str())
            }
            FailureHoldSignal::CircuitOpen { .. } => ("circuit_open", "model_circuit_open"),
            FailureHoldSignal::AuthRejected => ("auth_rejected", "model_auth_rejected"),
        };
        let count = holds
            .get(workspace_id)
            .filter(|hold| hold.reason == reason)
            .map_or(1, |hold| hold.consecutive_holds.saturating_add(1));
        let hold_until_ms = match signal {
            FailureHoldSignal::UsageLimit {
                retry_after_seconds,
                ..
            } => {
                let fallback_seconds = 60_u64 << (count - 1).min(4);
                now_ms.saturating_add(
                    retry_after_seconds.unwrap_or(fallback_seconds).min(600) as i64 * 1000,
                )
            }
            FailureHoldSignal::CircuitOpen { open_until_ms } => {
                open_until_ms.unwrap_or_else(|| now_ms.saturating_add(crate::CIRCUIT_COOLDOWN_MS))
            }
            FailureHoldSignal::AuthRejected => i64::MAX,
        };
        holds.insert(
            workspace_id.to_owned(),
            FailureHold {
                reason: reason.to_owned(),
                hold_until_ms,
                consecutive_holds: count,
                last_error: last_error.to_owned(),
                updated_at: now_iso(),
            },
        );
    }

    /// A forced coordination escalation can settle even while model admission
    /// is held. Fresh user input retains the ordinary preemption priority.
    pub fn settle_held_coordination(
        &self,
        workspace: &str,
        parent: &str,
    ) -> Result<bool, ProjectError> {
        if matches!(
            self.inputs.pending_probe(workspace),
            crate::input_queue::PendingProbe::Pending { unread: 1.., .. }
        ) || !self.holds_lease(workspace)
        {
            return Ok(false);
        }
        let at = parse_iso_ms(&now_iso()).unwrap_or(0);
        let mut changed = false;
        for event in self.supervisor.prepare_coordination_wakes(workspace, at)? {
            let target = event["targetConversationId"].as_str().unwrap_or(parent);
            let events = std::slice::from_ref(&event);
            if event["kind"] == "worker_question" && event["payload"]["loopGuardTriggered"] == true
            {
                self.supervisor
                    .settle_coordination_wakes(workspace, target, events, false, false)?;
            } else if let Some(hold) =
                self.failure_hold(&Self::thread_hold_key(workspace, parent, target))
                && hold.hold_until_ms > at
            {
                self.supervisor.retry_coordination_wakes(
                    workspace,
                    target,
                    events,
                    Some(hold.reason.as_str()),
                )?;
            } else {
                continue;
            }
            changed = true;
        }
        Ok(changed)
    }

    fn has_runnable_input(&self, workspace_id: &str) -> Result<bool, ProjectError> {
        let parent = self
            .profiles
            .read(workspace_id)
            .and_then(|profile| profile.agent_conversation_id);
        let now_ms = parse_iso_ms(&now_iso()).unwrap_or(0);
        let mut thread_ready = HashMap::new();
        self.inputs.has_runnable(workspace_id, |input| {
            parent.as_deref().is_some_and(|parent| {
                let target = input.thread_target.conversation(parent);
                let key = Self::thread_hold_key(workspace_id, parent, target);
                !self.conversation_busy(target)
                    && !(target != parent && self.is_candidate_review_active(workspace_id, target))
                    && !self.is_wake_held(&key, now_ms)
                    && *thread_ready
                        .entry(key)
                        .or_insert_with_key(|key| self.account_admission_ready(key))
            })
        })
    }

    pub fn has_pending_wake_work(&self, workspace_id: &str) -> bool {
        let now_ms = parse_iso_ms(&now_iso()).unwrap_or(0);
        self.inbox.has_pending(workspace_id)
            || self
                .supervisor
                .has_due_coordination_wakes(workspace_id, now_ms)
            || self.has_due_delivery(workspace_id, now_ms)
            || MatterService::new(&self.data_home).has_work(workspace_id)
    }

    /// Resolve the active runtime selection for an existing conversation (used by wake turns
    /// and model preparation when no fresh `ProjectInput` carries a per-input override).
    pub fn resolve_conversation_runtime_selection(
        &self,
        workspace_id: &str,
        conversation_id: &str,
    ) -> Result<DirectRuntimeSelection, ProjectError> {
        let profile = self
            .profiles
            .read_strict(workspace_id)?
            .filter(BotProfile::is_active)
            .ok_or_else(|| ProjectError::code("BOT_NOT_BOUND"))?;
        let ws_path = self
            .registry
            .get(workspace_id)?
            .map(|entry| PathBuf::from(entry.real_path))
            .ok_or_else(|| ProjectError::code("WORKSPACE_NOT_FOUND"))?;
        let main_conv = profile.agent_conversation_id.as_deref();
        let meta = self.conversations.read_metadata(conversation_id)?.metadata;
        let candidate: Option<peer_protocol::runtime_harness::RuntimeBinding> = meta
            .as_ref()
            .and_then(|m| m.get("runtimeCandidate"))
            .filter(|v| !v.is_null())
            .and_then(|v| serde_json::from_value(v.clone()).ok());
        let locked: Option<peer_protocol::runtime_harness::LockedConversationRuntime> = meta
            .as_ref()
            .and_then(|m| m.get("lockedRuntime"))
            .filter(|v| !v.is_null())
            .and_then(|v| serde_json::from_value(v.clone()).ok());
        if let Some(lock) = locked {
            return conversation_runtime::adopt_locked_selection(
                &self.conversations,
                &self.data_home,
                &ws_path,
                conversation_id,
                &lock,
                candidate.as_ref(),
            );
        }
        if let Some(binding) = candidate.as_ref() {
            return DirectRuntimeSelection::resolve(
                &self.data_home,
                Some(binding),
                None,
                main_conv == Some(conversation_id),
            )
            .map_err(|error| ProjectError::code(error.code));
        }
        if meta.as_ref().is_some_and(|meta| {
            crate::runtime_binding::matter_conversation_owned(&profile, conversation_id, meta)
        }) && let Some(parent) =
            crate::runtime_binding::resolve_active_direct_conversation_id(&profile, |id| {
                self.conversations.read_metadata(id).ok()?.metadata
            })
        {
            return self.resolve_conversation_runtime_selection(workspace_id, &parent);
        }
        DirectRuntimeSelection::resolve(
            &self.data_home,
            profile.runtime_binding.as_ref(),
            None,
            main_conv == Some(conversation_id),
        )
        .map_err(|error| ProjectError::code(error.code))
    }

    /// Resolve the runtime selection for the next runnable wake conversation of a workspace,
    /// so model preparation does not require a Peer Core model when the wake targets an
    /// external engine (Codex / Claude Code / ACP).
    pub fn resolve_pending_wake_runtime(
        &self,
        workspace_id: &str,
        main_conversation: Option<&str>,
    ) -> Option<DirectRuntimeSelection> {
        let target = self.pending_wake_target(workspace_id, main_conversation)?;
        self.resolve_conversation_runtime_selection(workspace_id, &target)
            .ok()
    }

    pub fn defer_coordination_after_model_failure(
        &self,
        workspace: &str,
        main: Option<&str>,
        code: &str,
    ) -> Result<(), ProjectError> {
        if self.holds_lease(workspace)
            && let Some(target) = self.pending_wake_target(workspace, main)
        {
            let events = self.supervisor.coordination_wakes(
                workspace,
                Some(&target),
                parse_iso_ms(&now_iso()).unwrap_or(0),
            )?;
            self.supervisor
                .retry_coordination_wakes(workspace, &target, &events, Some(code))?;
        }
        Ok(())
    }

    fn pending_wake_target(
        &self,
        workspace_id: &str,
        main_conversation: Option<&str>,
    ) -> Option<String> {
        let main_id = main_conversation.map(str::to_owned).or_else(|| {
            self.profiles
                .read(workspace_id)
                .filter(BotProfile::is_active)
                .and_then(|p| p.agent_conversation_id)
        })?;
        let now_ms = parse_iso_ms(&now_iso()).unwrap_or(0);
        let matter_service = MatterService::new(&self.data_home);
        let mut pending = self
            .supervisor
            .prepare_coordination_wakes(workspace_id, now_ms)
            .unwrap_or_default();
        pending.extend(matter_service.wake_events(workspace_id).unwrap_or_default());
        let main_held = self.conversation_busy(&main_id) || self.is_wake_held(workspace_id, now_ms);
        let main_work = pending
            .iter()
            .any(|event| event["targetConversationId"] == main_id)
            || self.inbox.has_pending(workspace_id)
            || self.has_due_delivery(workspace_id, now_ms);
        let target = if (!main_work || main_held)
            && let Some(thread) = pending.iter().find_map(|event| {
                let target = event["targetConversationId"].as_str()?;
                if target == main_id
                    || crate::matter::is_candidate_review_wake(event)
                    || self.is_candidate_review_active(workspace_id, target)
                    || self.conversation_busy(target)
                    || self.is_wake_held(
                        &Self::thread_hold_key(workspace_id, &main_id, target),
                        now_ms,
                    )
                {
                    return None;
                }
                Some(target)
            }) {
            thread.to_owned()
        } else {
            main_id
        };
        Some(target)
    }

    /// Run one read-only candidate review wake for a specific `matter_id` thread under a
    /// pre-claimed [`CandidateReviewPermit`], without contending on the workspace's serial
    /// main-conversation wake slot.
    pub async fn run_candidate_review_wake(
        &self,
        workspace_id: &str,
        permit: &CandidateReviewPermit,
        models: (Option<&NativeModel>, Option<&NativeModel>),
        worker_model_selection: Value,
    ) -> Result<Option<AgentTurnOutcome>, ProjectError> {
        if permit.workspace_id != workspace_id {
            return Err(ProjectError::code("INVALID_WORKSPACE"));
        }
        let matter_id = permit.matter_id();
        let wake_cancel = &permit.cancel;
        if wake_cancel.is_cancelled()
            || !self.holds_lease(workspace_id)
            || self.takeover_requested(workspace_id)
        {
            return Ok(None);
        }
        let Some(epoch) = self.lease_epoch(workspace_id) else {
            return Ok(None);
        };
        if !self.holds_lease_generation(workspace_id, &epoch) {
            return Ok(None);
        }
        let profile = self
            .profiles
            .read(workspace_id)
            .filter(BotProfile::is_active)
            .ok_or_else(|| ProjectError::code("BOT_NOT_BOUND"))?;
        let parent_id = profile
            .agent_conversation_id
            .clone()
            .ok_or_else(|| ProjectError::code("CONVERSATION_REQUIRED"))?;
        if matter_id == parent_id {
            return Ok(None);
        }
        if self
            .inputs
            .has_pending_for_conversation(workspace_id, &parent_id, matter_id)
        {
            return Ok(None);
        }
        let ws_entry = self
            .registry
            .get(workspace_id)?
            .ok_or_else(|| ProjectError::code("WORKSPACE_NOT_FOUND"))?;
        let ws_path = PathBuf::from(&ws_entry.path);
        self.ensure_matter_thread(workspace_id, matter_id)?;
        let Some(_conversation) = self.admit_conversation(workspace_id, matter_id, None)? else {
            return Ok(None);
        };
        let now_ms = parse_iso_ms(&now_iso()).unwrap_or(0);
        let matter_service = MatterService::new(&self.data_home);
        let mut events: Vec<_> = matter_service
            .wake_events_at(workspace_id, now_ms)
            .map_err(|err| err.project_error())?
            .into_iter()
            .filter(|event| {
                event["targetConversationId"] == matter_id
                    && crate::matter::is_candidate_review_wake(event)
            })
            .take(4)
            .collect();
        if events.is_empty() {
            return Ok(None);
        }
        matter_service
            .reconcile_wake_receipts(workspace_id, matter_id, &mut events)
            .map_err(|error| error.project_error())?;
        if events.is_empty() {
            return Ok(None);
        }
        let hold_key = Self::thread_hold_key(workspace_id, &parent_id, matter_id);
        if self.is_wake_held(&hold_key, now_ms) || wake_cancel.is_cancelled() {
            return Ok(None);
        }
        if self
            .inputs
            .has_pending_for_conversation(workspace_id, &parent_id, matter_id)
        {
            return Ok(None);
        }
        let timed_trial = self.begin_timed_failure_trial(&hold_key);
        let wake_selection =
            match self.resolve_conversation_runtime_selection(workspace_id, matter_id) {
                Ok(selection) => selection,
                Err(err) => {
                    self.record_matter_failure(workspace_id, &events, now_ms, err.code, None)
                        .map_err(|error| error.project_error())?;
                    self.pump_matter_async(workspace_id, Some(&parent_id), wake_cancel)
                        .await;
                    return Err(err);
                }
            };
        let candidate_review = matter_service
            .begin_candidate_review(&self.supervisor, workspace_id, &mut events)
            .map_err(|err| err.project_error())?;
        let review_changes: Vec<_> = events
            .iter()
            .filter_map(|event| {
                let facts = &event["payload"]["candidateReview"];
                Some(json!({
                    "matterId": facts["candidate"]["matterId"].as_str()?,
                    "revision": facts["matterRevision"].as_u64()?,
                }))
            })
            .collect();
        self.publish_matter_changes(workspace_id, &review_changes);
        let (model, verifier_model) = models;
        let outcome = Box::pin(self.runner.run_foreground_wake_turn(
            &RunTurnOptions {
                workspace_id,
                workspace_path: &ws_path,
                conversation_id: matter_id,
                kind: "wake",
                user_inputs: &[],
                wake_events: &events,
                worker_model_selection,
                holds_lease: true,
                manual_trial: timed_trial,
            },
            model,
            verifier_model,
            TurnAdmission {
                preempted: Some(&permit.preempted),
                ..Default::default()
            },
            &wake_selection,
            wake_cancel,
        ))
        .await;
        drop(candidate_review);
        let outcome = match outcome {
            Ok(outcome) => outcome,
            Err(error) => {
                if !wake_cancel.is_cancelled() {
                    self.record_matter_failure(
                        workspace_id,
                        &events,
                        parse_iso_ms(&now_iso()).unwrap_or(now_ms),
                        error.code,
                        None,
                    )
                    .map_err(|error| error.project_error())?;
                    self.pump_matter_async(workspace_id, Some(&parent_id), wake_cancel)
                        .await;
                }
                return Err(error);
            }
        };
        if !self.holds_lease_generation(workspace_id, &epoch) {
            return Err(ProjectError::code("LEASE_REQUIRED"));
        }
        self.record_failure_hold(
            &hold_key,
            &outcome,
            parse_iso_ms(&now_iso()).unwrap_or(now_ms),
        );
        if matches!(outcome.end, TurnEndKind::Preempted) {
            return Ok(Some(outcome));
        }
        self.publish_matter_changes(workspace_id, &outcome.matter_changes);
        self.settle_matter_thread_wake_outcome(
            &matter_service,
            workspace_id,
            &parent_id,
            matter_id,
            &events,
            &outcome,
            wake_cancel,
            now_ms,
        )
        .await?;
        Ok(Some(outcome))
    }

    #[allow(clippy::too_many_arguments)]
    async fn settle_matter_thread_wake_outcome(
        &self,
        matter_service: &MatterService,
        workspace_id: &str,
        parent_id: &str,
        conv_id: &str,
        events: &[Value],
        outcome: &AgentTurnOutcome,
        wake_cancel: &CancellationToken,
        now_ms: i64,
    ) -> Result<(), ProjectError> {
        let quiet = matches!(outcome.end, TurnEndKind::QuietSettled { .. });
        let observed = outcome.failure_hold.is_none()
            && !matches!(
                outcome.end,
                TurnEndKind::Failed { .. } | TurnEndKind::CircuitOpen | TurnEndKind::UserStopped
            );
        let rendered: Vec<_> = events
            .iter()
            .filter(|event| {
                event["eventId"].as_str().is_some_and(|id| {
                    outcome
                        .coordination_event_ids
                        .iter()
                        .any(|rendered| rendered == id)
                })
            })
            .cloned()
            .collect();
        let should_settle = observed && !wake_cancel.is_cancelled() && !rendered.is_empty();
        if should_settle {
            if let TurnEndKind::ReplyCommitted { message_id } = &outcome.end {
                matter_service
                    .publish_failure_reply(workspace_id, parent_id, conv_id, &rendered, message_id)
                    .map_err(|error| error.project_error())?;
            }
            let mut delivered = rendered.clone();
            if quiet {
                let unresolved = matter_service
                    .unresolved_review_wakes(workspace_id, conv_id, &delivered)
                    .map_err(|error| error.project_error())?;
                delivered.retain(|event| !unresolved.contains(&event["eventId"]));
                let missing: Vec<_> = events
                    .iter()
                    .filter(|event| unresolved.contains(&event["eventId"]))
                    .cloned()
                    .collect();
                self.record_matter_failure(
                    workspace_id,
                    &missing,
                    parse_iso_ms(&now_iso()).unwrap_or(now_ms),
                    "review_disposition_missing",
                    None,
                )
                .map_err(|error| error.project_error())?;
            }
            matter_service
                .settle_wakes(workspace_id, &delivered)
                .map_err(|error| error.project_error())?;
        } else if !wake_cancel.is_cancelled() && !matches!(outcome.end, TurnEndKind::UserStopped) {
            let reason = match &outcome.end {
                TurnEndKind::Failed { code } => code.as_str(),
                TurnEndKind::CircuitOpen => "circuit_open",
                _ => "wake_not_observed",
            };
            self.record_matter_failure(
                workspace_id,
                events,
                parse_iso_ms(&now_iso()).unwrap_or(now_ms),
                reason,
                Some(&outcome.turn_id),
            )
            .map_err(|error| error.project_error())?;
        }
        self.pump_matter_async(workspace_id, Some(parent_id), wake_cancel)
            .await;
        if should_settle && let TurnEndKind::ReplyCommitted { message_id } = &outcome.end {
            matter_service
                .publish_delivery_reply(
                    workspace_id,
                    parent_id,
                    conv_id,
                    &rendered,
                    &outcome.matter_changes,
                    message_id,
                )
                .map_err(|error| error.project_error())?;
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    async fn maybe_run_wake_turn(
        &self,
        workspace_id: &str,
        ws_path: &Path,
        conv_id: &str,
        models: (Option<&NativeModel>, Option<&NativeModel>),
        worker_model_selection: Value,
        cancel: &CancellationToken,
        allow_candidate_review_wake: bool,
    ) -> Result<Option<AgentTurnOutcome>, ProjectError> {
        // User-input priority preemption: skip wake turns if fresh user inputs await execution.
        if self.has_runnable_input(workspace_id)?
            || cancel.is_cancelled()
            || !self.holds_lease(workspace_id)
        {
            return Ok(None);
        }
        let Some(epoch) = self.lease_epoch(workspace_id) else {
            return Ok(None);
        };
        if !self.holds_lease_generation(workspace_id, &epoch) {
            return Ok(None);
        }
        let now_ms = parse_iso_ms(&now_iso()).unwrap_or(0);
        let matter_service = MatterService::new(&self.data_home);
        let mut pending = self
            .supervisor
            .prepare_coordination_wakes(workspace_id, now_ms)?;

        // The compatibility inbox predates Matter. Its per-session hints must
        // never carry a Matter Worker report into the parent Bot's main chat.
        let mut root_batch = self.inbox.take_batch(workspace_id, now_ms, true);
        if let Ok(changes) =
            matter_service.admit_wake_sources(workspace_id, now_ms, &root_batch.events)
        {
            self.publish_matter_changes(workspace_id, &changes);
        }
        pending.extend(matter_service.wake_events(workspace_id).unwrap_or_default());
        let matter_targets: HashMap<_, String> = self
            .supervisor
            .workspace_matter_plans(workspace_id)
            .into_iter()
            .filter_map(|plan| {
                let origin = &plan["delegationOrigin"];
                Some((
                    origin["sessionId"].as_str()?.to_owned(),
                    origin["matterId"].as_str()?.to_owned(),
                ))
            })
            .collect();
        let matter_target = |event: &Value| {
            crate::wake_envelope::wake_event_session_id(event).and_then(|id| matter_targets.get(id))
        };
        // Queue admission records Matter wake sources durably. A held Matter
        // still fences the compatibility inbox cursor until it can be retried.
        if let Some(index) = root_batch.events.iter().position(|event| {
            matter_target(event).is_some_and(|target| {
                self.is_wake_held(
                    &Self::thread_hold_key(workspace_id, conv_id, target),
                    now_ms,
                )
            })
        }) {
            root_batch.events.truncate(index);
            root_batch.through_seq = root_batch
                .events
                .last()
                .and_then(|event| event["seq"].as_u64())
                .unwrap_or_else(|| self.inbox.read_cursor(workspace_id).seq);
        }
        let original_events = root_batch.events.len();
        root_batch.events.retain(|event| {
            matter_target(event).is_none() && event["payload"].get("workerEvent").is_none()
        });
        let filtered_presentation_hints = root_batch.events.len() < original_events;
        let mut target = conv_id.to_owned();
        let main_held = self.conversation_busy(conv_id) || self.is_wake_held(workspace_id, now_ms);
        let main_work = pending
            .iter()
            .any(|event| event["targetConversationId"] == conv_id)
            || !root_batch.events.is_empty()
            || self.has_due_delivery(workspace_id, now_ms);
        let review_slots_full =
            self.active_candidate_review_count(workspace_id) >= MAX_CONCURRENT_CANDIDATE_REVIEWS;
        if (!main_work || main_held)
            && let Some(thread) = pending.iter().find_map(|event| {
                let target = event["targetConversationId"].as_str()?;
                if target == conv_id
                    || self.is_candidate_review_active(workspace_id, target)
                    || (crate::matter::is_candidate_review_wake(event)
                        && (!allow_candidate_review_wake || review_slots_full))
                    || self.conversation_busy(target)
                    || self.is_wake_held(
                        &Self::thread_hold_key(workspace_id, conv_id, target),
                        now_ms,
                    )
                {
                    return None;
                }
                Some(target)
            })
        {
            target = thread.to_owned();
        }
        let matter_thread = target != conv_id;
        let parent_id = conv_id;
        if matter_thread
            && pending.iter().any(|event| {
                event["targetConversationId"] == target && event["matterOutboxId"].is_number()
            })
        {
            self.ensure_matter_thread(workspace_id, &target)?;
        }
        let conv_id = target.as_str();
        let global_main = !matter_thread
            && self
                .profiles
                .read(workspace_id)
                .is_some_and(|p| p.is_global());
        let scope = (!matter_thread).then_some(if global_main { workspace_id } else { conv_id });
        let Some(_conversation) = self.admit_conversation(workspace_id, conv_id, scope)? else {
            return Ok(None);
        };
        let mut coordination_events: Vec<_> = pending
            .into_iter()
            .filter(|event| {
                event["targetConversationId"] == conv_id
                    && (allow_candidate_review_wake
                        || !matter_thread
                        || !crate::matter::is_candidate_review_wake(event))
            })
            .take(if matter_thread { 4 } else { usize::MAX })
            .collect();
        let hold_key = Self::thread_hold_key(workspace_id, parent_id, conv_id);
        if matter_thread {
            matter_service
                .reconcile_wake_receipts(workspace_id, conv_id, &mut coordination_events)
                .map_err(|error| error.project_error())?;
        }
        if self.is_wake_held(&hold_key, now_ms) {
            self.supervisor.settle_coordination_wakes(
                workspace_id,
                conv_id,
                &coordination_events,
                false,
                false,
            )?;
            return Ok(None);
        }
        if !self
            .active_wake_trials
            .lock()
            .is_ok_and(|mut active| active.insert(workspace_id.to_owned()))
        {
            return Ok(None);
        }
        let _admission = WakeAdmission {
            active: &self.active_wake_trials,
            workspace_id,
        };
        let (batch, failed) = if matter_thread {
            (
                crate::inbox::InboxBatch {
                    events: vec![],
                    through_seq: self.inbox.read_cursor(workspace_id).seq,
                    wait_ms: 0,
                },
                None,
            )
        } else {
            let mut batch = root_batch;
            let failed = self
                .inbox
                .restore_failed_wake(workspace_id, conv_id, &mut batch)?;
            (batch, failed)
        };
        if batch.events.is_empty()
            && coordination_events.is_empty()
            && !self.has_due_delivery(workspace_id, now_ms)
        {
            if !matter_thread && filtered_presentation_hints {
                self.inbox
                    .commit_batch(workspace_id, batch.through_seq, true)?;
            }
            return Ok(None);
        }
        let sessions = self.supervisor.list_sessions(workspace_id);
        let mut ready = if matter_thread {
            vec![]
        } else {
            self.reconcile_deliveries(workspace_id, conv_id, now_ms, false, &batch.events)?
                .due
        };
        ready.retain(|session| !matter_targets.contains_key(&session.session_id));
        if let Some(failed) = failed.as_ref().filter(|failed| failed.retry_requested) {
            let pending = self
                .inbox
                .read_cursor_document(workspace_id)
                .pending_deliveries;
            for session in &sessions {
                if let Some(delivery) = pending.get(&session.session_id)
                    && delivery.stage == crate::inbox::DeliveryStage::Wake
                    && delivery.revision == session.updated_at
                    && !ready
                        .iter()
                        .any(|item| item.session_id == session.session_id)
                    && delivery::delivery_event(session, &batch.events)["eventId"]
                        .as_str()
                        .is_some_and(|id| failed.event_ids.iter().any(|saved| saved == id))
                {
                    ready.push(session.clone());
                }
            }
        }
        let mut unrelated_events = Vec::new();
        for event in &batch.events {
            if event["kind"] == "worker_question"
                && coordination_events.iter().any(|wake| {
                    wake["kind"] == "worker_question"
                        && wake["payload"]["requestId"] == event["payload"]["requestId"]
                })
            {
                continue;
            }

            if event["kind"] == "session_verified" && event["payload"]["acceptedBy"] == "policy" {
                continue;
            }
            let session = crate::wake_envelope::wake_event_session_id(event)
                .and_then(|id| sessions.iter().find(|session| session.session_id == id));
            let current_epoch = session
                .and_then(|session| session.follow_up_epoch)
                .unwrap_or(0);
            if event["payload"]["followUpEpoch"]
                .as_u64()
                .is_some_and(|epoch| epoch < current_epoch)
            {
                continue;
            }
            // Failed and interrupted workers bypass result delivery. Consume
            // their repair events locally while preserving the durable inbox.
            if let Some(session) = session
                && self.is_card_repair(session)?
            {
                continue;
            }
            if session.is_some_and(|s| {
                matches!(
                    s.status.as_str(),
                    "result_ready" | "accepted" | "cancelled" | "superseded"
                )
            }) && (crate::wake_envelope::is_result_delivery_event(event)
                || matches!(
                    event["kind"].as_str(),
                    Some(
                        "session_started"
                            | "session_spawned"
                            | "session_running"
                            | "progress"
                            | "stalled"
                            | "session_progress"
                    )
                ))
            {
                continue;
            }
            unrelated_events.push(event.clone());
        }
        let mut events = unrelated_events.clone();
        events.extend(
            ready
                .iter()
                .map(|session| delivery::delivery_event(session, &batch.events)),
        );
        if let Some(failed) = &failed {
            let mut ordered = Vec::new();
            for id in &failed.event_ids {
                if let Some(index) = events
                    .iter()
                    .position(|event| event["eventId"] == id.as_str())
                {
                    ordered.push(events.swap_remove(index));
                }
            }
            events = ordered;
            ready.retain(|session| {
                events.iter().any(|event| {
                    crate::wake_envelope::wake_event_session_id(event) == Some(&session.session_id)
                        && event["payload"]["deliveryRevision"] == session.updated_at
                })
            });
            unrelated_events.retain(|event| {
                failed
                    .event_ids
                    .iter()
                    .any(|id| event["eventId"] == id.as_str())
            });
        }
        if failed.is_none() {
            events.extend(coordination_events);
        }
        crate::orchestration::services::event_waits::recovery::recheck(
            &self.data_home,
            workspace_id,
            conv_id,
            &mut events,
        )?;
        if events.is_empty()
            || (!matter_thread && failed.is_none() && is_routine_host_wake_wait(&events, &sessions))
        {
            self.inbox
                .commit_batch(workspace_id, batch.through_seq, true)?;
            return Ok(None);
        }
        let retry_turn = failed
            .as_ref()
            .filter(|failed| failed.retry_requested)
            .map(|failed| failed.turn_id.as_str());
        let (model, verifier_model) = models;
        let is_matter_candidate_review = allow_candidate_review_wake
            && matter_thread
            && events.iter().any(crate::matter::is_candidate_review_wake);
        let candidate_permit = if is_matter_candidate_review {
            let Some(permit) = self.try_claim_candidate_review(workspace_id, conv_id, cancel)
            else {
                return Ok(None);
            };
            Some(permit)
        } else {
            None
        };
        let (wake_cancel, preempted) = if let Some(permit) = &candidate_permit {
            (permit.cancel.clone(), Arc::clone(&permit.preempted))
        } else {
            (cancel.child_token(), Arc::new(AtomicBool::new(false)))
        };
        if let Ok(mut active) = self.active_wakes.lock() {
            active.insert(
                workspace_id.to_owned(),
                ActiveWakeEntry {
                    cancel: wake_cancel.clone(),
                    preempted: Arc::clone(&preempted),
                },
            );
        }
        let _wake_guard = ActiveWakeGuard {
            active: &self.active_wakes,
            workspace_id,
            preempted: Arc::clone(&preempted),
        };
        if self.has_runnable_input(workspace_id)? || cancel.is_cancelled() {
            return Ok(None);
        }
        self.supervisor.admit_coordination_wakes(&mut events)?;
        if events.is_empty() {
            return Ok(None);
        }
        let timed_trial = self.begin_timed_failure_trial(&hold_key);
        let wake_selection =
            match self.resolve_conversation_runtime_selection(workspace_id, conv_id) {
                Ok(selection) => selection,
                Err(err) => {
                    self.supervisor.settle_coordination_wakes(
                        workspace_id,
                        conv_id,
                        &events,
                        false,
                        false,
                    )?;
                    if self.holds_lease_generation(workspace_id, &epoch) {
                        self.supervisor.retry_coordination_wakes(
                            workspace_id,
                            conv_id,
                            &events,
                            Some(err.code),
                        )?;
                    }
                    self.record_matter_failure(workspace_id, &events, now_ms, err.code, None)
                        .map_err(|error| error.project_error())?;
                    return Err(err);
                }
            };
        let candidate_review = matter_service
            .begin_candidate_review(&self.supervisor, workspace_id, &mut events)
            .map_err(|err| err.project_error())?;
        let review_changes: Vec<_> = events
            .iter()
            .filter_map(|event| {
                let facts = &event["payload"]["candidateReview"];
                Some(json!({"matterId":facts["candidate"]["matterId"].as_str()?,
                        "revision":facts["matterRevision"].as_u64()?}))
            })
            .collect();
        self.publish_matter_changes(workspace_id, &review_changes);
        let outcome = Box::pin(self.runner.run_foreground_wake_turn(
            &RunTurnOptions {
                workspace_id,
                workspace_path: ws_path,
                conversation_id: conv_id,
                kind: "wake",
                user_inputs: &[],
                wake_events: &events,
                worker_model_selection,
                holds_lease: true,
                manual_trial: timed_trial || retry_turn.is_some(),
            },
            model,
            verifier_model,
            TurnAdmission {
                retry_turn,
                preempted: Some(&preempted),
                ..Default::default()
            },
            &wake_selection,
            &wake_cancel,
        ))
        .await;
        drop(candidate_review);
        let outcome = match outcome {
            Ok(outcome) => outcome,
            Err(error) => {
                self.supervisor.settle_coordination_wakes(
                    workspace_id,
                    conv_id,
                    &events,
                    false,
                    false,
                )?;
                if !wake_cancel.is_cancelled() && self.holds_lease_generation(workspace_id, &epoch)
                {
                    self.supervisor.retry_coordination_wakes(
                        workspace_id,
                        conv_id,
                        &events,
                        Some(error.code),
                    )?;
                    self.record_matter_failure(
                        workspace_id,
                        &events,
                        parse_iso_ms(&now_iso()).unwrap_or(now_ms),
                        error.code,
                        None,
                    )
                    .map_err(|error| error.project_error())?;
                }
                return Err(error);
            }
        };
        if !self.holds_lease_generation(workspace_id, &epoch) {
            return Err(ProjectError::code("LEASE_REQUIRED"));
        }
        self.record_failure_hold(
            &hold_key,
            &outcome,
            parse_iso_ms(&now_iso()).unwrap_or(now_ms),
        );
        if matches!(outcome.end, TurnEndKind::Preempted) {
            return Ok(Some(outcome));
        }
        let quiet = matches!(outcome.end, TurnEndKind::QuietSettled { .. });
        let observed = outcome.failure_hold.is_none()
            && !matches!(
                outcome.end,
                TurnEndKind::Failed { .. } | TurnEndKind::CircuitOpen | TurnEndKind::UserStopped
            );
        let rendered: Vec<_> = events
            .iter()
            .filter(|event| {
                event["eventId"].as_str().is_some_and(|id| {
                    outcome
                        .coordination_event_ids
                        .iter()
                        .any(|rendered| rendered == id)
                })
            })
            .cloned()
            .collect();
        self.supervisor.settle_coordination_wakes(
            workspace_id,
            conv_id,
            &rendered,
            observed,
            quiet
                && outcome.messaged_session_ids.is_empty()
                && outcome.spawned_session_ids.is_empty(),
        )?;
        if !wake_cancel.is_cancelled() {
            let failure = match &outcome.end {
                TurnEndKind::Failed { code } => Some(code.as_str()),
                TurnEndKind::CircuitOpen => Some("circuit_open"),
                _ if !observed => Some("coordination_turn_failed"),
                _ => None,
            };
            self.supervisor
                .retry_coordination_wakes(workspace_id, conv_id, &events, failure)?;
        }
        self.publish_matter_changes(workspace_id, &outcome.matter_changes);
        if matter_thread {
            self.settle_matter_thread_wake_outcome(
                &matter_service,
                workspace_id,
                parent_id,
                conv_id,
                &events,
                &outcome,
                &wake_cancel,
                now_ms,
            )
            .await?;
            return Ok(Some(outcome));
        }
        if events.iter().any(|event| event["botWaitId"].is_string()) {
            crate::orchestration::services::event_waits::recovery::recheck(
                &self.data_home,
                workspace_id,
                conv_id,
                &mut events,
            )?;
        }
        let finished_ms = parse_iso_ms(&now_iso()).unwrap_or(now_ms);
        self.reconcile_deliveries(workspace_id, conv_id, finished_ms, false, &[])?;
        let can_advance = outcome.failure_hold.is_none()
            && !matches!(
                outcome.end,
                TurnEndKind::CircuitOpen | TurnEndKind::UserStopped
            )
            && (!matches!(outcome.end, TurnEndKind::Failed { .. })
                || (!ready.is_empty() && unrelated_events.is_empty()));
        if !can_advance
            && matches!(
                outcome.end,
                TurnEndKind::Failed { .. } | TurnEndKind::UserStopped
            )
        {
            let inbox_events = events
                .iter()
                .filter(|event| event["coordinationWakeId"].is_null())
                .cloned()
                .collect::<Vec<_>>();
            if !inbox_events.is_empty() && !batch.events.is_empty() {
                self.inbox.record_failed_wake(
                    workspace_id,
                    conv_id,
                    &outcome.turn_id,
                    batch.through_seq,
                    &inbox_events,
                )?;
            }
        }
        self.finish_delivery_attempt(
            workspace_id,
            &ready,
            finished_ms,
            &outcome,
            can_advance.then_some(batch.through_seq),
        )?;
        Ok(Some(outcome))
    }

    /// Foreground host tick for interactive TUI: runs user inputs, promotes queued workers without
    /// blocking on them, and drains wake turns only when no fresh user inputs are waiting.
    pub async fn tick_foreground(
        &self,
        workspace_id: &str,
        model: &NativeModel,
        worker_model_selection: Value,
        cancel: &CancellationToken,
    ) -> Result<ForegroundTickReport, ProjectError> {
        self.tick_foreground_with_verifier(
            workspace_id,
            model,
            None,
            worker_model_selection,
            cancel,
        )
        .await
    }

    pub async fn tick_foreground_with_verifier(
        &self,
        workspace_id: &str,
        model: &NativeModel,
        verifier_model: Option<&NativeModel>,
        worker_model_selection: Value,
        cancel: &CancellationToken,
    ) -> Result<ForegroundTickReport, ProjectError> {
        self.tick_foreground_after_delivery(
            workspace_id,
            (Some(model), verifier_model),
            worker_model_selection,
            cancel,
            None,
        )
        .await
    }

    pub async fn tick_foreground_after_delivery(
        &self,
        workspace_id: &str,
        models: (Option<&NativeModel>, Option<&NativeModel>),
        worker_model_selection: Value,
        cancel: &CancellationToken,
        prepared: Option<PreparedInputDelivery>,
    ) -> Result<ForegroundTickReport, ProjectError> {
        self.tick_foreground_after_delivery_inner(
            workspace_id,
            models,
            worker_model_selection,
            cancel,
            prepared,
            true,
        )
        .await
    }

    /// Foreground tick variant for runtimes (such as `ProjectHostRuntime`) that dispatch
    /// concurrent Matter candidate reviews off `workspace_lock`: skips synchronous candidate
    /// review wakes inside the serialized foreground tick.
    pub async fn tick_foreground_after_delivery_without_candidate_reviews(
        &self,
        workspace_id: &str,
        models: (Option<&NativeModel>, Option<&NativeModel>),
        worker_model_selection: Value,
        cancel: &CancellationToken,
        prepared: Option<PreparedInputDelivery>,
    ) -> Result<ForegroundTickReport, ProjectError> {
        self.tick_foreground_after_delivery_inner(
            workspace_id,
            models,
            worker_model_selection,
            cancel,
            prepared,
            false,
        )
        .await
    }

    async fn tick_foreground_after_delivery_inner(
        &self,
        workspace_id: &str,
        (model, verifier_model): (Option<&NativeModel>, Option<&NativeModel>),
        worker_model_selection: Value,
        cancel: &CancellationToken,
        prepared: Option<PreparedInputDelivery>,
        allow_candidate_review_wake: bool,
    ) -> Result<ForegroundTickReport, ProjectError> {
        let Some((conv_id, ws_path, mut report, stopped)) = self
            .run_user_input_phase(
                workspace_id,
                model,
                verifier_model,
                &worker_model_selection,
                cancel,
                prepared,
            )
            .await?
        else {
            return Ok(ForegroundTickReport {
                workspace_id: workspace_id.to_owned(),
                held_lease: false,
                inputs_consumed: 0,
                delivery_commit_failed: false,
                bot_turns_run: 0,
                promoted_session_ids: Vec::new(),
                wake_turns_run: 0,
                last_turn: None,
                continue_user_inputs: false,
            });
        };
        if stopped {
            let user_stopped = matches!(
                report.last_turn.as_ref().map(|turn| &turn.end),
                Some(TurnEndKind::UserStopped)
            );
            if !cancel.is_cancelled()
                && !user_stopped
                && !self.takeover_requested(workspace_id)
                && self.holds_lease(workspace_id)
            {
                let promoted = self.supervisor.promote_queued(workspace_id, true)?;
                report.promoted_session_ids = promoted.start;
            }
            return Ok(report);
        }

        let promoted = self.supervisor.promote_queued(workspace_id, true)?;
        report.promoted_session_ids = promoted.start;

        if let Some(outcome) = self
            .maybe_run_wake_turn(
                workspace_id,
                &ws_path,
                &conv_id,
                (model, verifier_model),
                worker_model_selection,
                cancel,
                allow_candidate_review_wake,
            )
            .await?
        {
            report.wake_turns_run += 1;
            report.last_turn = Some(outcome);
            if !cancel.is_cancelled() && self.holds_lease(workspace_id) {
                let starts = self.supervisor.promote_queued(workspace_id, true)?.start;
                for id in starts {
                    if !report.promoted_session_ids.contains(&id) {
                        report.promoted_session_ids.push(id);
                    }
                }
            }
        }

        Ok(report)
    }

    /// Execute one previously promoted delegated session asynchronously with optional verifier.
    #[allow(clippy::too_many_arguments)]
    pub async fn run_promoted_session(
        &self,
        workspace_id: &str,
        session_id: &str,
        worker_model: &NativeModel,
        verifier_model: Option<&NativeModel>,
        worker_permission: &mut impl PermissionInput,
        max_turns: impl Into<Option<usize>>,
        cancel: &CancellationToken,
    ) -> Result<EpisodeOutcome, ProjectError> {
        Box::pin(self.run_promoted_session_with_output(
            workspace_id,
            session_id,
            worker_model,
            verifier_model,
            worker_permission,
            None,
            max_turns,
            cancel,
        ))
        .await
    }

    /// Observe the worker's native conversation events while it holds the host lease.
    #[allow(clippy::too_many_arguments)]
    pub async fn run_promoted_session_with_output(
        &self,
        workspace_id: &str,
        session_id: &str,
        worker_model: &NativeModel,
        verifier_model: Option<&NativeModel>,
        worker_permission: &mut impl PermissionInput,
        output: Option<&mut dyn peer_runtime::conversation_host::ConversationOutput>,
        max_turns: impl Into<Option<usize>>,
        cancel: &CancellationToken,
    ) -> Result<EpisodeOutcome, ProjectError> {
        Box::pin(self.run_promoted_worker(
            workspace_id,
            session_id,
            Some(worker_model),
            verifier_model,
            worker_permission,
            output,
            max_turns.into(),
            cancel,
        ))
        .await
    }

    pub async fn run_promoted_external_worker(
        &self,
        workspace_id: &str,
        session_id: &str,
        verifier_model: Option<&NativeModel>,
        worker_permission: &mut impl PermissionInput,
        cancel: &CancellationToken,
    ) -> Result<EpisodeOutcome, ProjectError> {
        Box::pin(self.run_promoted_worker(
            workspace_id,
            session_id,
            None,
            verifier_model,
            worker_permission,
            None,
            None,
            cancel,
        ))
        .await
    }

    #[allow(clippy::too_many_arguments)]
    async fn run_promoted_worker(
        &self,
        workspace_id: &str,
        session_id: &str,
        worker_model: Option<&NativeModel>,
        verifier_model: Option<&NativeModel>,
        worker_permission: &mut impl PermissionInput,
        output: Option<&mut dyn peer_runtime::conversation_host::ConversationOutput>,
        max_turns: Option<usize>,
        cancel: &CancellationToken,
    ) -> Result<EpisodeOutcome, ProjectError> {
        if !self.holds_lease(workspace_id) {
            match self.ensure_lease(workspace_id)? {
                LeaseStatus::Acquired { .. } => {}
                LeaseStatus::HeldByOther(_) => {
                    return Err(ProjectError::code("LEASE_HELD_BY_OTHER"));
                }
            }
        }
        let is_legacy = self
            .supervisor
            .find_plan_by_session(workspace_id, session_id)
            .is_some_and(|p| p["delegationOrigin"]["coordinationBinding"].is_object());
        if is_legacy {
            self.release_lease(workspace_id)?;
        }
        let lease_epoch = self.lease_epoch(workspace_id);
        let run_res = Box::pin(self.supervisor.run_session_episode_with_verifier_owned(
            workspace_id,
            session_id,
            worker_model,
            verifier_model,
            worker_permission,
            output,
            max_turns,
            cancel,
            || {
                is_legacy
                    || lease_epoch
                        .as_deref()
                        .is_some_and(|epoch| self.holds_lease_generation(workspace_id, epoch))
            },
        ))
        .await;
        if is_legacy {
            let _ = self.ensure_lease(workspace_id)?;
        } else if !cancel.is_cancelled() && self.holds_lease(workspace_id) {
            let _ = self.ensure_lease(workspace_id);
        }
        run_res
    }

    /// Run one full native host synchronization cycle for `workspace_id`:
    /// 1. Lease acquisition / heartbeat (if another host holds fresh lease, returns immediately as client).
    /// 2. Startup recovery once per lease epoch.
    /// 3. Consume durable `InputQueue` into bot conversation.
    /// 4. Drive main Bot cognition for pending user inputs (user input preempts wakes).
    /// 5. Promote & execute eligible delegated work sessions via `NativeSessionHost`.
    /// 6. Drain `ProjectInbox` wake events unless preempted by fresh user inputs.
    pub async fn tick(
        &self,
        workspace_id: &str,
        model: &NativeModel,
        worker_model_selection: Value,
        worker_permission: &mut impl PermissionInput,
        cancel: &CancellationToken,
    ) -> Result<HostTickReport, ProjectError> {
        let Some((conv_id, ws_path, fg, stopped)) = self
            .run_user_input_phase(
                workspace_id,
                Some(model),
                None,
                &worker_model_selection,
                cancel,
                None,
            )
            .await?
        else {
            return Ok(HostTickReport {
                workspace_id: workspace_id.to_owned(),
                held_lease: false,
                inputs_consumed: 0,
                bot_turns_run: 0,
                sessions_promoted: 0,
                sessions_executed: 0,
                wake_turns_run: 0,
                last_turn: None,
            });
        };
        let mut report = HostTickReport {
            workspace_id: fg.workspace_id,
            held_lease: fg.held_lease,
            inputs_consumed: fg.inputs_consumed,
            bot_turns_run: fg.bot_turns_run,
            sessions_promoted: 0,
            sessions_executed: 0,
            wake_turns_run: fg.wake_turns_run,
            last_turn: fg.last_turn,
        };
        if stopped {
            return Ok(report);
        }

        // Step 3: Promote queued delegated work sessions and run ready episodes.
        let promoted = self.supervisor.promote_queued(workspace_id, true)?;
        report.sessions_promoted = promoted.start.len();
        for sid in promoted.start {
            if cancel.is_cancelled() {
                break;
            }
            if Box::pin(self.run_promoted_session(
                workspace_id,
                &sid,
                model,
                None,
                worker_permission,
                crate::DEFAULT_WORKER_MAX_TURNS,
                cancel,
            ))
            .await
            .is_ok()
            {
                report.sessions_executed += 1;
            }
        }

        if self.takeover_requested(workspace_id) {
            report.held_lease = false;
            let _ = self.release_lease(workspace_id);
            return Ok(report);
        }

        // Refresh lease heartbeat after worker execution before draining inbox wakes.
        if !cancel.is_cancelled() && self.holds_lease(workspace_id) {
            let _ = self.ensure_lease(workspace_id);
        }

        // Step 4: Drain ProjectInbox wake events unless preempted by fresh user inputs.
        if let Some(outcome) = self
            .maybe_run_wake_turn(
                workspace_id,
                &ws_path,
                &conv_id,
                (Some(model), None),
                worker_model_selection,
                cancel,
                true,
            )
            .await?
        {
            report.wake_turns_run += 1;
            report.last_turn = Some(outcome);
        }

        Ok(report)
    }

    /// Find canonical `agent_reply` answering `input_id` in `workspace_id`'s bot conversation.
    pub fn find_reply_for_input(
        &self,
        workspace_id: &str,
        input_id: &str,
    ) -> Result<Option<Value>, ProjectError> {
        let profile = self
            .profiles
            .read(workspace_id)
            .filter(BotProfile::is_active)
            .ok_or_else(|| ProjectError::code("BOT_NOT_BOUND"))?;
        let Some(conv_id) = profile.agent_conversation_id.as_deref() else {
            return Ok(None);
        };
        let target_msg_id = crate::input_message_id(input_id)?;
        let result = self.conversations.fold_committed(
            conv_id,
            || None,
            |found, row, _| {
                if found.is_none()
                    && row["role"] == "assistant"
                    && row["kind"] == "agent_reply"
                    && row["replyTo"]
                        .as_array()
                        .is_some_and(|anchors| anchors.iter().any(|id| id == &target_msg_id))
                {
                    *found = Some(row);
                }
                Ok(())
            },
        );
        match result {
            Ok((found, _)) => Ok(found),
            Err(StoreError::NotFound) => Ok(None),
            Err(error) => Err(error.into()),
        }
    }

    /// Trigger the first-open project familiarization workflow (`familiarize-template.mjs`):
    /// empty/dotfile-only directories ask the responsibility question directly in conversation;
    /// non-empty directories spawn one idempotent read-only `research` session.
    pub fn start_familiarize(
        &self,
        workspace_id: &str,
        worker_model_selection: Value,
    ) -> Result<StartFamiliarizeResult, ProjectError> {
        let mut profile = self
            .profiles
            .read(workspace_id)
            .filter(BotProfile::is_active)
            .ok_or_else(|| ProjectError::code("BOT_NOT_BOUND"))?;

        if profile.is_global() {
            return Ok(StartFamiliarizeResult {
                kind: FamiliarizeKind::Skipped,
                reused: true,
            });
        }

        if let Some(existing) = profile.familiarize.as_ref()
            && existing["plan"].is_object()
            && (existing["kind"] == "blank" || existing["dispatched"] == true)
        {
            let kind = if existing["kind"] == "blank" {
                FamiliarizeKind::Blank
            } else {
                FamiliarizeKind::Research {
                    session_id: existing["sessionId"].as_str().map(str::to_owned),
                }
            };
            return Ok(StartFamiliarizeResult { kind, reused: true });
        }

        let ws_entry = self
            .registry
            .get(workspace_id)?
            .ok_or_else(|| ProjectError::code("NOT_FOUND"))?;
        let ws_path = PathBuf::from(&ws_entry.path);
        let dir_entries =
            fs::read_dir(&ws_path).map_err(|_| ProjectError::code("WORKSPACE_UNREADABLE"))?;
        let mut names = Vec::new();
        for entry in dir_entries {
            let entry = entry.map_err(|_| ProjectError::code("WORKSPACE_UNREADABLE"))?;
            names.push(entry.file_name().to_string_lossy().into_owned());
        }
        let is_blank = names
            .iter()
            .all(|n| n.trim().is_empty() || n.trim().starts_with('.'));

        let conv_id = profile
            .agent_conversation_id
            .clone()
            .ok_or_else(|| ProjectError::code("CONVERSATION_REQUIRED"))?;
        let at = now_iso();

        if is_blank {
            match self.conversations.read_metadata(&conv_id) {
                Ok(snap) if snap.metadata.is_some() => {}
                Ok(_) | Err(StoreError::NotFound) => {
                    self.conversations.create_project_conversation(
                        &NewProjectConversation {
                            id: Some(&conv_id),
                            title: &profile.display_name,
                            workspace_id,
                            workspace_path: Some(&ws_entry.path),
                            role: "project_agent",
                            parent_conversation_id: None,
                            mode: "project_agent",
                            created_at: &at,
                        },
                        None,
                        None,
                    )?;
                }
                Err(err) => return Err(err.into()),
            }
            self.conversations.append_message_idempotent(
                &conv_id,
                &json!({
                    "id": format!("assistant-{}", uuid::Uuid::new_v4()),
                    "role": "assistant",
                            "kind": "agent_reply",
                    "content": RESPONSIBILITY_QUESTION,
                    "createdAt": at,
                }),
                &at,
                None,
            )?;
            profile.familiarize = Some(json!({
                "kind": "blank",
                "plan": {
                    "kind": "blank",
                    "question": RESPONSIBILITY_QUESTION,
                    "task": Value::Null,
                },
                "dispatched": false,
                "startedAt": at,
            }));
            self.profiles.save(profile)?;
            return Ok(StartFamiliarizeResult {
                kind: FamiliarizeKind::Blank,
                reused: false,
            });
        }

        match self.ensure_lease(workspace_id)? {
            LeaseStatus::Acquired { .. } => {}
            LeaseStatus::HeldByOther(_) => {
                return Err(ProjectError::code("desktop_approval_required"));
            }
        }

        let display_name = if profile.display_name.trim().is_empty() {
            "这个项目"
        } else {
            profile.display_name.trim()
        };
        let git_head = read_git_head_snapshot(&ws_path);
        let mut lines = vec![
            format!("只读熟悉「{display_name}」。"),
            "查看目录、AGENTS.md、脚本和最近提交。".to_owned(),
            "只使用结构化文件读取与 git_query。不要使用 shell，不要写入、修改或执行会改变工作区的操作。".to_owned(),
            "用 git_query 核对当前仓库身份、工作树和最近提交；非 Git 目录如实记录，不用旧分支/提交快照代替当前检查。".to_owned(),
            "交付带证据引用的阅读结果；记忆是否写入由宿主按用户设置决定。无法核实的内容标为未知，并说明原因。".to_owned(),
            "本次目标是了解项目。发现缺陷或缺失文件也应先完成阅读报告，不要为新增修复、扩大检查或写入记忆要求用户选择。只有完成本次读取所必需且无法自行查明的决定才向用户提问。".to_owned(),
        ];
        if let Some((ref branch, ref commit)) = git_head {
            lines.push(format!("建立任务时的分支快照（需重新核对）：{branch}"));
            if let Some(sha) = commit {
                lines.push(format!("建立任务时的提交快照（需重新核对）：{sha}"));
            }
        } else {
            lines.push("没有可读的 git 分支。".to_owned());
        }
        let brief = lines.join("\n");
        let caps: Vec<String> = FAMILIARIZE_READ_CAPABILITIES
            .iter()
            .map(|c| (*c).to_owned())
            .collect();
        let criteria = vec![
            SpawnCriterion {
                id: Some("c1".to_owned()),
                kind: "model_review".to_owned(),
                description: "用文件读取工具看过项目结构".to_owned(),
                command: None,
                path: None,
                expect: None,
            },
            SpawnCriterion {
                id: Some("c2".to_owned()),
                kind: "model_review".to_owned(),
                description: "确认过的事实带有证据引用".to_owned(),
                command: None,
                path: None,
                expect: None,
            },
            SpawnCriterion {
                id: Some("c3".to_owned()),
                kind: "model_review".to_owned(),
                description: "以当前 Git 读取事实核对仓库身份、工作树与最近提交；非仓库如实记录"
                    .to_owned(),
                command: None,
                path: None,
                expect: None,
            },
        ];

        let summary = self.supervisor.spawn_session(
            SpawnSessionRequest {
                workspace_id: workspace_id.to_owned(),
                workspace_path: ws_path,
                parent_conversation_id: conv_id,
                anchor_message_ids: vec![format!("lifecycle-familiarize-{workspace_id}")],
                input_id: format!("familiarize-{workspace_id}"),
                surface: "tui".to_owned(),
                title: "熟悉项目".to_owned(),
                brief: brief.clone(),
                kind: "research".to_owned(),
                read_only: true,
                resource_tags: Vec::new(),
                required_capabilities: caps.clone(),
                success_criteria: criteria,
                priority: "normal".to_owned(),
                depends_on: vec![],
                supersedes: None,
                objective_id: None,
                isolation: "none".to_owned(),
                target_repo: None,
                base_ref: None,
                runtime_spec: None,
                worker_model_selection,
            },
            true,
        )?;

        let git_json = match git_head {
            Some((branch, commit)) => json!({ "branch": branch, "commit": commit }),
            None => Value::Null,
        };
        profile.familiarize = Some(json!({
            "kind": "research",
            "plan": {
                "kind": "research",
                "question": Value::Null,
                "task": {
                    "kind": "research",
                    "readOnly": true,
                    "title": "熟悉项目",
                    "brief": brief,
                    "requiredCapabilities": caps,
                    "allowedCapabilities": caps,
                    "git": git_json,
                }
            },
            "dispatched": true,
            "sessionId": summary.session_id,
            "startedAt": at,
        }));
        self.profiles.save(profile)?;

        Ok(StartFamiliarizeResult {
            kind: FamiliarizeKind::Research {
                session_id: Some(summary.session_id),
            },
            reused: false,
        })
    }

    /// Flush due digest items for `workspace_id` at `at_iso` against `digest_time` (`HH:MM` UTC).
    pub fn flush_due_digest(
        &self,
        workspace_id: &str,
        at_iso: &str,
        digest_time: &str,
    ) -> Result<Option<Value>, ProjectError> {
        let profile = self
            .profiles
            .read(workspace_id)
            .filter(BotProfile::is_active)
            .ok_or_else(|| ProjectError::code("BOT_NOT_BOUND"))?;
        let conv_id = profile
            .agent_conversation_id
            .clone()
            .ok_or_else(|| ProjectError::code("CONVERSATION_REQUIRED"))?;
        if !self.holds_lease(workspace_id) {
            match self.ensure_lease(workspace_id)? {
                LeaseStatus::Acquired { .. } => {}
                LeaseStatus::HeldByOther(_) => return Ok(None),
            }
        }
        let Some(due) = self.digests.consider(workspace_id, at_iso, digest_time)? else {
            return Ok(None);
        };
        let mut msg = due.message.clone();
        let created_at = if parse_iso_ms(at_iso).is_some() {
            at_iso.to_owned()
        } else {
            now_iso()
        };
        if let Some(obj) = msg.as_object_mut() {
            obj.entry("createdAt").or_insert_with(|| json!(created_at));
        }
        self.conversations
            .append_message_idempotent(&conv_id, &msg, &created_at, None)?;
        self.reconcile_deliveries(
            workspace_id,
            &conv_id,
            parse_iso_ms(&created_at).unwrap_or(0),
            true,
            &[],
        )?;
        self.digests.acknowledge(workspace_id, &due.date)?;
        Ok(Some(msg))
    }

    /// Explicit local-user confirmation of a `result_ready` delegated session.
    pub fn confirm_session_result(
        &self,
        workspace_id: &str,
        session_id: &str,
        independent_verifier: Option<&str>,
    ) -> Result<AcceptanceDecision, ProjectError> {
        let profile = self
            .profiles
            .read(workspace_id)
            .filter(BotProfile::is_active)
            .ok_or_else(|| ProjectError::code("BOT_NOT_BOUND"))?;
        if !self.holds_lease(workspace_id) {
            match self.ensure_lease(workspace_id)? {
                LeaseStatus::Acquired { .. } => {}
                LeaseStatus::HeldByOther(_) => {
                    return Err(ProjectError::code("LEASE_HELD_BY_OTHER"));
                }
            }
        }
        let decision = self.supervisor.settle_session(
            workspace_id,
            session_id,
            true,
            true,
            independent_verifier,
            true,
        )?;
        if decision.accepted_by.is_some()
            && profile.auto_handoff_on_policy_accept
            && self
                .supervisor
                .find_plan_by_session(workspace_id, session_id)
                .is_some_and(|plan| plan["delegationOrigin"]["matterId"].is_null())
        {
            let _ = self
                .supervisor
                .handoff_worktree(workspace_id, session_id, true);
        }
        Ok(decision)
    }

    /// Merge (`merge = true`) or discard (`merge = false`) an isolated session worktree.
    pub fn handoff_session_worktree(
        &self,
        workspace_id: &str,
        session_id: &str,
        merge: bool,
    ) -> Result<Value, ProjectError> {
        let _ = self
            .profiles
            .read(workspace_id)
            .filter(BotProfile::is_active)
            .ok_or_else(|| ProjectError::code("BOT_NOT_BOUND"))?;
        if !self.holds_lease(workspace_id) {
            match self.ensure_lease(workspace_id)? {
                LeaseStatus::Acquired { .. } => {}
                LeaseStatus::HeldByOther(_) => {
                    return Err(ProjectError::code("LEASE_HELD_BY_OTHER"));
                }
            }
        }
        if merge {
            let outcome = self
                .supervisor
                .handoff_worktree(workspace_id, session_id, true)?;
            Ok(match outcome {
                HandoffOutcome::Merged { commit_sha } => json!({
                    "action": "merge",
                    "status": "delivered",
                    "commitSha": commit_sha,
                }),
                HandoffOutcome::NothingToMerge => json!({
                    "action": "merge",
                    "status": "nothing_to_merge",
                }),
                HandoffOutcome::Stopped { reason, detail, .. } => json!({
                    "action": "merge",
                    "status": if reason == "handoff_reconciliation_required" { "reconciling" } else { "stopped" },
                    "reason": reason,
                    "detail": detail,
                }),
            })
        } else {
            let cleaned = self
                .supervisor
                .discard_worktree(workspace_id, session_id, true)?;
            Ok(json!({
                "action": "discard",
                "status": "discarded",
                "cleaned": cleaned,
            }))
        }
    }

    /// Requeue a previously user-stopped input so the next `tick` re-runs it with retry continuity.
    pub fn retry_stopped_input(
        &self,
        workspace_id: &str,
        anchor_or_input_id: &str,
    ) -> Result<bool, ProjectError> {
        let _ = self
            .profiles
            .read(workspace_id)
            .filter(BotProfile::is_active)
            .ok_or_else(|| ProjectError::code("BOT_NOT_BOUND"))?;
        if !self.holds_lease(workspace_id) {
            match self.ensure_lease(workspace_id)? {
                LeaseStatus::Acquired { .. } => {}
                LeaseStatus::HeldByOther(_) => {
                    return Err(ProjectError::code("LEASE_HELD_BY_OTHER"));
                }
            }
        }
        let trimmed = anchor_or_input_id.trim();
        let input_id = trimmed.strip_prefix("input-").unwrap_or(trimmed);
        // The anchor-only surface explicitly retries the last interrupted turn for this input.
        let requeued = self
            .inputs
            .requeue_for_retry(workspace_id, input_id, true, Some(""))?;
        if requeued
            && let Some(parent) = self
                .profiles
                .read(workspace_id)
                .and_then(|p| p.agent_conversation_id)
            && let Some(input) = self
                .inputs
                .list(workspace_id)?
                .into_iter()
                .find(|input| input.input_id == input_id)
        {
            let thread = input.thread_target.conversation(&parent);
            self.clear_failure_hold(&Self::thread_hold_key(workspace_id, &parent, thread));
        }
        Ok(requeued)
    }

    /// Execute the 7-phase workspace recovery barrier (`lease` -> `inputs` -> `inbox` -> `queue` -> `tasks` -> `watch` -> `digest`).
    pub async fn recover_workspace_barrier(
        &self,
        workspace_id: &str,
        cancel: &CancellationToken,
    ) -> Result<RecoveryDiagnostic, ProjectError> {
        let profile = self.profiles.read(workspace_id);
        let digest_time = profile
            .as_ref()
            .and_then(|p| p.extra.get("digestTime").and_then(Value::as_str))
            .unwrap_or("09:00")
            .to_owned();
        let ws_path = self
            .registry
            .get(workspace_id)?
            .map(|e| PathBuf::from(e.path))
            .unwrap_or_default();

        let conv_id_opt = profile
            .as_ref()
            .and_then(|p| p.agent_conversation_id.clone());

        let epoch = self.lease_epoch(workspace_id);
        self.recovery
            .run_phases(
                workspace_id,
                |ws| {
                    epoch
                        .as_deref()
                        .is_some_and(|epoch| self.holds_lease_generation(ws, epoch))
                },
                |phase, mut counts| {
                    let ws_path = ws_path.clone();
                    let digest_time = digest_time.clone();
                    let conv_id_opt = conv_id_opt.clone();
                    Box::pin(async move {
                        match phase {
                            "lease" => {
                                self.supervisor.resume_parent_erasure(workspace_id)?;
                                let _ = MatterService::new(&self.data_home).resume_memory_erasure();
                                let _ = self.coordination.ensure_snapshot(workspace_id)?;
                            }
                            "inputs" => {
                                if let Some(conv_id) = conv_id_opt.as_deref() {
                                    let pending = self.inputs.pending_execution(workspace_id)?;
                                    self.recover_direct_journals(
                                        workspace_id,
                                        conv_id,
                                        &pending,
                                        cancel,
                                    )
                                    .await?;
                                    // A standalone terminal input settles even when no
                                    // model can load. The foreground phase reconciles a
                                    // backlog and grants its next input a fresh trial.
                                    if pending.len() == 1 {
                                        let settled = self.settled_user_inputs(
                                            workspace_id,
                                            pending[0].thread_target.conversation(conv_id),
                                            &pending,
                                        )?;
                                        if !settled.is_empty() {
                                            self.inputs.mark_executed(
                                                workspace_id,
                                                &settled,
                                                &[],
                                                true,
                                            )?;
                                        }
                                    }
                                }
                            }
                            "inbox" => {
                                let _ = self.inbox.read_cursor(workspace_id);
                            }
                            "tasks" => {
                                self.supervisor.prepare_coordination_wakes(
                                    workspace_id,
                                    parse_iso_ms(&now_iso()).unwrap_or_default(),
                                )?;
                                self.supervisor.recover_parent_coordination(workspace_id)?;
                                counts.recovered_sessions = Box::pin(
                                    self.supervisor
                                        .recover_workspace(workspace_id, cancel, true),
                                )
                                .await?;
                                let _ = self.obligation_service().suspend_live(workspace_id);
                                if let Some(ref conv_id) = conv_id_opt {
                                    self.pump_matter_async(workspace_id, Some(conv_id), cancel)
                                        .await;
                                    self.reconcile_deliveries(
                                        workspace_id,
                                        conv_id,
                                        parse_iso_ms(&now_iso()).unwrap_or(0),
                                        true,
                                        &[],
                                    )?;
                                    let owner = InteractiveOwner {
                                        workspace_id: workspace_id.to_owned(),
                                        conversation_id: conv_id.clone(),
                                    };
                                    let _ = self.interactive_results.reconcile_pending(&owner);
                                }
                            }
                            "watch" => {
                                let plans =
                                    self.supervisor.workspace_maintenance_plans(workspace_id);
                                let wd = self.filter_duplicate_watchdog_events(
                                    workspace_id,
                                    self.watch_publisher.publish(
                                        workspace_id,
                                        &plans,
                                        &now_iso(),
                                        None,
                                    ),
                                );
                                if !wd.is_empty() {
                                    let _ = self.inbox.append(workspace_id, &wd)?;
                                }
                                let rec = Box::pin(self.watches.reconcile_workspace(
                                    workspace_id,
                                    &ws_path,
                                    &now_iso(),
                                    60_000,
                                    None,
                                    cancel,
                                ))
                                .await?;
                                counts.watch_signals += wd.len() + rec.signals_emitted;
                            }
                            "digest" if self.digests.pending(workspace_id) > 0 => {
                                counts.flushed_digest = self
                                    .flush_due_digest(workspace_id, &now_iso(), &digest_time)?
                                    .is_some();
                            }
                            _ => {}
                        }
                        Ok(counts)
                    })
                },
            )
            .await
    }

    async fn recover_direct_journals(
        &self,
        workspace: &str,
        parent: &str,
        inputs: &[ProjectInput],
        cancel: &CancellationToken,
    ) -> Result<(), ProjectError> {
        let targets: HashSet<_> = std::iter::once(parent)
            .chain(
                inputs
                    .iter()
                    .map(|input| input.thread_target.conversation(parent)),
            )
            .collect();
        let Some(epoch) = self.lease_epoch(workspace) else {
            return Err(ProjectError::code("LEASE_REQUIRED"));
        };
        let access = crate::verifier::delegated_access(&self.data_home, workspace)?;
        let runtime = peer_runtime::conversation_host::NativeConversationRuntime::new(
            &self.data_home,
            access,
        );
        for conversation in targets {
            if cancel.is_cancelled() || !self.holds_lease_generation(workspace, &epoch) {
                return Err(ProjectError::code("LEASE_REQUIRED"));
            }
            if self.conversation_busy(conversation)
                || !self
                    .conversations
                    .read_conversation_execution(conversation)?
                    .is_some_and(|run| {
                        run.owner.host_id != epoch
                            && !run.permits_new_run()
                            && run.attribution["workspaceId"] == workspace
                            && matches!(
                                run.attribution["role"].as_str(),
                                Some("project_agent" | "matter_thread")
                            )
                    })
            {
                continue;
            }
            let global_main = conversation == parent
                && self
                    .profiles
                    .read(workspace)
                    .is_some_and(|profile| profile.is_global());
            let direct = self
                .conversations
                .read_metadata(conversation)?
                .metadata
                .is_some_and(|meta| {
                    peer_store::is_project_direct_conversation(&meta, workspace, parent)
                });
            let scope = direct.then_some(if global_main { workspace } else { conversation });
            let Some(_admission) = self.admit_conversation(workspace, conversation, scope)? else {
                continue;
            };
            // A still-live owner or unresolved effect fences its original thread;
            // other threads can use the workspace lease without replaying it.
            match runtime.recover(conversation, cancel).await {
                Ok(_)
                | Err(peer_runtime::capability::CapabilityError(
                    "native_execution_owner_live"
                    | "native_execution_owner_unknown"
                    | "native_execution_stop_unproven",
                )) => (),
                Err(error) => return Err(error.into()),
            }
        }
        Ok(())
    }

    pub fn pending_obligation_grants(&self, workspace_id: &str) -> Vec<Value> {
        let Some(profile) = self
            .profiles
            .read(workspace_id)
            .filter(BotProfile::is_active)
        else {
            return Vec::new();
        };
        let parent_conv = profile.agent_conversation_id.as_deref();
        if !self.holds_lease(workspace_id) {
            return Vec::new();
        }
        self.obligation_service()
            .pending_grants(workspace_id, parent_conv)
    }

    pub fn confirm_obligation_grant(
        &self,
        workspace_id: &str,
        grant_id: &str,
        confirm: bool,
    ) -> Result<Value, ProjectError> {
        let profile = self
            .profiles
            .read(workspace_id)
            .filter(BotProfile::is_active)
            .ok_or_else(|| ProjectError::code("BOT_NOT_BOUND"))?;
        if !self.holds_lease(workspace_id) {
            match self.ensure_lease(workspace_id)? {
                LeaseStatus::Acquired { .. } => {}
                LeaseStatus::HeldByOther(_) => {
                    return Err(ProjectError::code("LEASE_HELD_BY_OTHER"));
                }
            }
        }
        let svc = self.obligation_service();
        let res = if confirm {
            let out = svc.confirm_grant(
                workspace_id,
                profile.agent_conversation_id.as_deref(),
                grant_id,
            )?;
            let _ = self.inbox.append(
                workspace_id,
                &[json!({
                    "eventId": format!("obl-confirm:{grant_id}"),
                    "kind": "obligation_grant_confirmed",
                    "workspaceId": workspace_id,
                    "grantId": grant_id,
                    "at": now_iso(),
                    "payload": { "grantId": grant_id, "status": "confirmed" },
                })],
            );
            out
        } else {
            svc.revoke_grant(workspace_id, grant_id)?
        };
        Ok(res)
    }

    pub fn decide_objective_proposal(
        &self,
        workspace_id: &str,
        action_id: &str,
        approve: bool,
    ) -> Result<ObjectiveActionItem, ProjectError> {
        let profile = self
            .profiles
            .read(workspace_id)
            .filter(BotProfile::is_active)
            .ok_or_else(|| ProjectError::code("BOT_NOT_BOUND"))?;
        let conv_id = profile
            .agent_conversation_id
            .clone()
            .ok_or_else(|| ProjectError::code("CONVERSATION_REQUIRED"))?;
        if !self.holds_lease(workspace_id) {
            match self.ensure_lease(workspace_id)? {
                LeaseStatus::Acquired { .. } => {}
                LeaseStatus::HeldByOther(_) => {
                    return Err(ProjectError::code("LEASE_HELD_BY_OTHER"));
                }
            }
        }
        let existing = self
            .objective_actions
            .get(workspace_id, action_id)
            .ok_or_else(|| ProjectError::code("objective_proposal_stale"))?;
        let obj = self
            .objectives
            .get(workspace_id, &existing.objective_id)?
            .ok_or_else(|| ProjectError::code("NOT_FOUND"))?;
        let ws_entry = self
            .registry
            .get(workspace_id)?
            .ok_or_else(|| ProjectError::code("WORKSPACE_NOT_FOUND"))?;
        let anchor = format!("proposal:{action_id}");
        let updated =
            self.objective_actions
                .approve(workspace_id, action_id, &obj, &anchor, !approve)?;
        if approve && updated.state == "reserved" && updated.session_id.is_none() {
            let t = &updated.input;
            let anchors: Vec<String> = t["anchorMessageIds"]
                .as_array()
                .map(|a| {
                    a.iter()
                        .filter_map(Value::as_str)
                        .map(str::to_owned)
                        .collect()
                })
                .filter(|v: &Vec<String>| !v.is_empty())
                .unwrap_or_else(|| vec![obj.origin_message_id.clone()]);
            let req_caps: Vec<String> = t["requiredCapabilities"]
                .as_array()
                .map(|a| {
                    a.iter()
                        .filter_map(Value::as_str)
                        .map(str::to_owned)
                        .collect()
                })
                .unwrap_or_default();
            let depends_on: Vec<String> = t["dependsOn"]
                .as_array()
                .map(|a| {
                    a.iter()
                        .filter_map(Value::as_str)
                        .map(str::to_owned)
                        .collect()
                })
                .unwrap_or_default();
            let criteria: Vec<SpawnCriterion> = t
                .get("successCriteria")
                .cloned()
                .and_then(|v| serde_json::from_value(v).ok())
                .unwrap_or_default();
            let spawned = self.supervisor.spawn_session(
                SpawnSessionRequest {
                    workspace_id: workspace_id.to_owned(),
                    workspace_path: PathBuf::from(ws_entry.path),
                    parent_conversation_id: conv_id,
                    anchor_message_ids: anchors,
                    input_id: format!("obj-action-{}", updated.action_id),
                    surface: "tui".into(),
                    title: t["title"].as_str().unwrap_or(&obj.title).to_owned(),
                    brief: t["brief"].as_str().unwrap_or(&obj.outcome).to_owned(),
                    kind: t["kind"].as_str().unwrap_or("other").to_owned(),
                    read_only: t["readOnly"].as_bool().unwrap_or(true),
                    resource_tags: Vec::new(),
                    required_capabilities: req_caps,
                    success_criteria: criteria,
                    priority: t["priority"].as_str().unwrap_or("normal").to_owned(),
                    depends_on,
                    supersedes: t["supersedes"].as_str().map(str::to_owned),
                    objective_id: Some(obj.objective_id),
                    isolation: t["isolation"].as_str().unwrap_or("auto").to_owned(),
                    target_repo: None,
                    base_ref: None,
                    runtime_spec: None,
                    worker_model_selection: json!({}),
                },
                true,
            )?;
            let _ = self.objective_actions.link_session(
                workspace_id,
                action_id,
                &spawned.session_id,
            )?;
            return Ok(self
                .objective_actions
                .get(workspace_id, action_id)
                .unwrap_or(updated));
        }
        Ok(updated)
    }

    /// Periodic background maintenance pass: watchdog stalls/failures -> inbox, objective watch
    /// reconciliation, daily memory maintenance, optional model-backed curator, and due digest flush.
    pub async fn run_background_maintenance(
        &self,
        workspace_id: &str,
        at_iso: &str,
        model_opt: Option<&NativeModel>,
        cancel: &CancellationToken,
    ) -> Result<MaintenanceReport, ProjectError> {
        let profile = self
            .profiles
            .read(workspace_id)
            .filter(BotProfile::is_active)
            .ok_or_else(|| ProjectError::code("BOT_NOT_BOUND"))?;
        if !self.holds_lease(workspace_id) {
            match self.ensure_lease(workspace_id)? {
                LeaseStatus::Acquired { .. } => {}
                LeaseStatus::HeldByOther(_) => {
                    return Err(ProjectError::code("LEASE_HELD_BY_OTHER"));
                }
            }
        }
        let ws_entry = self
            .registry
            .get(workspace_id)?
            .ok_or_else(|| ProjectError::code("WORKSPACE_NOT_FOUND"))?;
        let ws_path = PathBuf::from(&ws_entry.path);
        let digest_time = profile
            .extra
            .get("digestTime")
            .and_then(Value::as_str)
            .unwrap_or("09:00");

        let mut report = MaintenanceReport::default();

        let epoch = self
            .lease_epoch(workspace_id)
            .ok_or_else(|| ProjectError::code("LEASE_REQUIRED"))?;
        let mut plans = self.supervisor.workspace_maintenance_plans(workspace_id);
        report.recovered_verifications =
            self.supervisor
                .recover_orphan_verifications(workspace_id, &plans, || {
                    self.holds_lease_generation(workspace_id, &epoch)
                })?;
        if report.recovered_verifications > 0 {
            plans = self.supervisor.workspace_maintenance_plans(workspace_id);
        }

        if let Some(conversation_id) = &profile.agent_conversation_id {
            self.pump_matter_async(workspace_id, Some(conversation_id), cancel)
                .await;
            report.settled_deliveries = self
                .reconcile_deliveries(
                    workspace_id,
                    conversation_id,
                    parse_iso_ms(at_iso).unwrap_or(0),
                    true,
                    &[],
                )?
                .settled;
        }

        // 1. Watchdog & delegation facts -> inbox (deduped against supervisor terminal events)
        let wd_events = self.filter_duplicate_watchdog_events(
            workspace_id,
            self.watch_publisher
                .publish(workspace_id, &plans, at_iso, None),
        );
        if !wd_events.is_empty() {
            report.watchdog_events = wd_events.len();
            let _ = self.inbox.append(workspace_id, &wd_events)?;
        }

        // 2. Objective watches reconcile
        let watch_rep = Box::pin(self.watches.reconcile_workspace(
            workspace_id,
            &ws_path,
            at_iso,
            60_000,
            model_opt,
            cancel,
        ))
        .await?;
        report.watch_observations = watch_rep.observations_recorded;
        report.watch_signals = watch_rep.signals_emitted;

        // 3. Deterministic memory maintenance
        if let Ok((_gate, policy)) =
            crate::memory::policy::PolicyGate::open(&self.data_home, workspace_id)
        {
            crate::memory::purge::resume(&self.data_home, &ws_path, &policy)?;
            if policy.allows_curation() {
                if !self.workspace_busy(workspace_id)
                    && !self.inputs.has_pending(workspace_id)
                    && !plans.iter().any(|p| {
                        matches!(
                            p["delegationOrigin"]["phase"].as_str(),
                            Some("running" | "starting" | "verifying")
                        )
                    })
                {
                    crate::memory::consolidate::run(
                        &self.data_home,
                        &ws_path,
                        &policy,
                        parse_iso_ms(at_iso).ok_or_else(|| ProjectError::code("invalid_time"))?,
                        false,
                    )?;
                }
                if policy.allows_legacy_read() {
                    let maint = self.memory_maintenance.run_due(
                        workspace_id,
                        &ws_path,
                        at_iso,
                        digest_time,
                    )?;
                    report.memory_maintained_ids = maint.changed_ids;
                }
            }
        }

        // 4. Optional model-backed episodic memory curation
        if let Some(model) = model_opt {
            let cur = Box::pin(self.memory_curator.extract_due_with_model(
                workspace_id,
                &ws_path,
                at_iso,
                model,
                cancel,
            ))
            .await?;
            report.curator_learned_ids = cur.learned_ids;
        }

        // 5. Due digest summary
        if self.digests.pending(workspace_id) > 0 {
            report.flushed_digest = self
                .flush_due_digest(workspace_id, at_iso, digest_time)?
                .is_some();
        }

        // 6. Throttled, non-blocking automatic GC sweep for idle terminal worktrees
        if !cancel.is_cancelled()
            && !self.workspace_busy(workspace_id)
            && !self.inputs.has_pending(workspace_id)
            && self.holds_lease_generation(workspace_id, &epoch)
        {
            let gc_now_ms = parse_iso_ms(at_iso)
                .or_else(|| parse_iso_ms(&now_iso()))
                .unwrap_or_default();
            if self.claim_worktree_gc_slot(workspace_id, gc_now_ms) {
                let supervisor = Arc::clone(&self.supervisor);
                let coordination = Arc::clone(&self.coordination);
                let ws = workspace_id.to_owned();
                let lease_epoch = epoch.clone();
                let gc_cancel = cancel.child_token();
                match tokio::task::spawn_blocking(move || {
                    supervisor.sweep_reclaimable_worktrees_controlled(
                        &ws,
                        crate::DEFAULT_WORKTREE_GC_MIN_IDLE_SECS,
                        &|| coordination.holds_generation(&ws, &lease_epoch),
                        &|| gc_cancel.is_cancelled(),
                    )
                })
                .await
                {
                    Ok(Ok(gc)) => {
                        report.reclaimed_worktrees = gc.removed_worktrees.len();
                        report.trimmed_worktree_caches = gc.trimmed_build_caches.len();
                        if !gc.removed_worktrees.is_empty()
                            || !gc.trimmed_build_caches.is_empty()
                            || gc.errors > 0
                        {
                            peer_runtime::diagnostics::stderr_line(format_args!(
                                "project-host worktree-gc workspace={workspace_id} removed={} trimmed={} skipped={} errors={}",
                                gc.removed_worktrees.len(),
                                gc.trimmed_build_caches.len(),
                                gc.skipped,
                                gc.errors,
                            ));
                        }
                    }
                    Ok(Err(error)) => {
                        peer_runtime::diagnostics::stderr_line(format_args!(
                            "project-host worktree-gc failed workspace={workspace_id} code={}",
                            error.code,
                        ));
                    }
                    Err(join_error) => {
                        peer_runtime::diagnostics::stderr_line(format_args!(
                            "project-host worktree-gc task failed workspace={workspace_id}: {join_error}",
                        ));
                    }
                }
            }
        }

        Ok(report)
    }

    fn claim_worktree_gc_slot(&self, workspace_id: &str, now_ms: i64) -> bool {
        let Ok(mut guard) = self.worktree_gc_last_run.lock() else {
            return false;
        };
        if let Some(&last_ms) = guard.get(workspace_id)
            && now_ms >= last_ms
            && now_ms - last_ms < WORKTREE_GC_MIN_INTERVAL_MS
        {
            return false;
        }
        guard.insert(workspace_id.to_owned(), now_ms);
        true
    }

    pub fn read_interactive_result_summary(
        &self,
        workspace_id: &str,
        locator: &str,
    ) -> Result<InteractiveResultSummary, ProjectError> {
        let reference = InteractiveResultReference::parse(locator)
            .ok_or_else(|| ProjectError::code("interactive_reference_invalid"))?;
        if reference.owner.workspace_id != workspace_id {
            return Err(ProjectError::code("interactive_scope_denied"));
        }
        let profile = self
            .profiles
            .read(workspace_id)
            .filter(BotProfile::is_active)
            .ok_or_else(|| ProjectError::code("interactive_scope_denied"))?;
        if profile.agent_conversation_id.as_deref()
            != Some(reference.owner.conversation_id.as_str())
        {
            return Err(ProjectError::code("interactive_scope_denied"));
        }
        read_interactive_result(&self.data_home, &reference)
            .map_err(|e| ProjectError::code(e.code()))
    }

    pub fn read_task_result(
        &self,
        workspace_id: &str,
        session_id: &str,
        locator: &str,
    ) -> Result<InteractiveResultSummary, ProjectError> {
        let rep = self
            .supervisor
            .read_report(workspace_id, session_id)
            .map_err(|_| ProjectError::code("interactive_scope_denied"))?;
        let allowed = task_result_references(&rep.evidence_refs);
        if !allowed.iter().any(|r| r == locator) {
            return Err(ProjectError::code("interactive_scope_denied"));
        }
        self.read_interactive_result_summary(workspace_id, locator)
    }

    pub fn search_workspace(
        &self,
        workspace_id: &str,
        query: &str,
        limit: usize,
    ) -> Result<Vec<ConversationSearchHit>, ProjectError> {
        let mut msg_storage: Vec<(String, Value)> = Vec::new();
        if let Some(conv_id) = self
            .profiles
            .read(workspace_id)
            .filter(BotProfile::is_active)
            .and_then(|p| p.agent_conversation_id)
            && let Ok(msgs) = crate::read_full_conversation_messages(&self.conversations, &conv_id)
        {
            for m in msgs {
                msg_storage.push((workspace_id.to_owned(), m));
            }
        }
        let msg_refs: Vec<(&str, &Value)> =
            msg_storage.iter().map(|(ws, m)| (ws.as_str(), m)).collect();
        let tasks: Vec<Value> = self
            .supervisor
            .list_sessions(workspace_id)
            .into_iter()
            .filter_map(|s| serde_json::to_value(s).ok())
            .collect();
        let memories = self.memory.visible_search_items(Some(workspace_id));
        let docs = collect_conversation_search_documents(&[], &msg_refs, &tasks, &memories);
        let db_path = self
            .data_home
            .join("project-runtime")
            .join(workspace_id)
            .join("search-index.sqlite");
        let idx = ConversationSearchIndex::open(&db_path)?;
        idx.sync(&docs)?;
        idx.search(query, Some(workspace_id), None, limit)
    }

    pub fn search_all(
        &self,
        query: &str,
        limit: usize,
    ) -> Result<Vec<ConversationSearchHit>, ProjectError> {
        let bots_val = bot_list_json(self);
        let bots: Vec<Value> = bots_val
            .as_array()
            .or_else(|| bots_val["items"].as_array())
            .cloned()
            .unwrap_or_default();
        let mut msg_storage: Vec<(String, Value)> = Vec::new();
        let mut tasks: Vec<Value> = Vec::new();
        for bot in &bots {
            let Some(ws_id) = bot["workspaceId"].as_str() else {
                continue;
            };
            if let Some(conv_id) = bot["profile"]["agentConversationId"].as_str()
                && let Ok(msgs) =
                    crate::read_full_conversation_messages(&self.conversations, conv_id)
            {
                for m in msgs {
                    msg_storage.push((ws_id.to_owned(), m));
                }
            }
            for s in self.supervisor.list_sessions(ws_id) {
                if let Ok(v) = serde_json::to_value(s) {
                    tasks.push(v);
                }
            }
        }
        let msg_refs: Vec<(&str, &Value)> =
            msg_storage.iter().map(|(ws, m)| (ws.as_str(), m)).collect();
        let memories = self.memory.visible_search_items(None);
        let docs = collect_conversation_search_documents(&bots, &msg_refs, &tasks, &memories);
        let idx = ConversationSearchIndex::open_in_memory()?;
        idx.rebuild(&docs)?;
        idx.search(query, None, None, limit)
    }

    pub fn close(&self) {
        self.release_all_leases();
    }

    fn require_held_or_acquire_lease(&self, workspace_id: &str) -> Result<(), ProjectError> {
        if self.holds_lease(workspace_id) {
            return Ok(());
        }
        match self.ensure_lease(workspace_id)? {
            LeaseStatus::Acquired { .. } => Ok(()),
            LeaseStatus::HeldByOther(_) => Err(ProjectError::code("LEASE_HELD_BY_OTHER")),
        }
    }

    fn ensure_bot_anchor_message(
        &self,
        conv_id: &str,
        workspace_id: &str,
        ws_path: &str,
        display_name: &str,
        anchor_id: &str,
        content: &str,
    ) -> Result<(), ProjectError> {
        let at = now_iso();
        let exists = match self
            .conversations
            .read_committed_message(conv_id, anchor_id)
        {
            Ok(snapshot) => !snapshot.history.messages.is_empty(),
            Err(StoreError::NotFound) => {
                self.conversations.create_project_conversation(
                    &NewProjectConversation {
                        id: Some(conv_id),
                        title: display_name,
                        workspace_id,
                        workspace_path: Some(ws_path),
                        role: "project_agent",
                        parent_conversation_id: None,
                        mode: "project_agent",
                        created_at: &at,
                    },
                    None,
                    None,
                )?;
                false
            }
            Err(error) => return Err(error.into()),
        };
        if !exists {
            self.conversations.append_message_idempotent(
                conv_id,
                &json!({
                    "id": anchor_id,
                    "role": "user",
                    "kind": "user_input",
                    "content": content,
                    "createdAt": at,
                }),
                &at,
                None,
            )?;
        }
        Ok(())
    }

    /// Ensure an active Bot profile & `project_agent` conversation exist for an already registered workspace.
    pub fn ensure_bot(
        &self,
        workspace_id: &str,
        managed: bool,
        display_name: Option<&str>,
    ) -> Result<(BotProfile, bool), ProjectError> {
        let _lock = self.registry.lock()?;
        let entry = self
            .registry
            .get(workspace_id)?
            .ok_or_else(|| ProjectError::code("NOT_FOUND"))?;
        self.registry.check_project_path(Path::new(&entry.path))?;
        self.ensure_registered_bot(&entry, managed, display_name)
    }

    fn bind_logical_bot(&self, profile: BotProfile) -> Result<BotProfile, ProjectError> {
        use peer_store::matter::v10::{Error, MatterKernelV10};
        let mut k = MatterKernelV10::open_live(&self.data_home).map_err(|err| match err {
            Error::Version(0..=9) => ProjectError::code("offline_cutover_required"),
            _ => ProjectError::code("MATTER_STORE_UNAVAILABLE"),
        })?;
        let w = &profile.workspace_id;
        if let Some(bot) = &profile.registration_id {
            k.register_bot(w, bot)
                .map_err(|_| ProjectError::code("REGISTRATION_CONFLICT"))?;
            Ok(profile)
        } else {
            self.profiles.bind_installed_registration(w, &k)
        }
    }

    pub(crate) fn ensure_registered_bot(
        &self,
        entry: &ProjectRegistryEntry,
        managed: bool,
        display_name: Option<&str>,
    ) -> Result<(BotProfile, bool), ProjectError> {
        let workspace_id = &entry.workspace_id;
        if let Some(existing) = self.profiles.read(workspace_id) {
            if !existing.is_active() {
                return Err(ProjectError::code("ARCHIVED"));
            }
            return Ok((self.bind_logical_bot(existing)?, false));
        }
        let default_name = Path::new(&entry.path)
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("Project");
        let name = display_name
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(default_name);
        let at = now_iso();
        let conv = self.conversations.create_project_conversation(
            &NewProjectConversation {
                id: None,
                title: name,
                workspace_id,
                workspace_path: Some(&entry.path),
                role: "project_agent",
                parent_conversation_id: None,
                mode: "project_agent",
                created_at: &at,
            },
            None,
            None,
        )?;
        let conv_id = conv["id"]
            .as_str()
            .ok_or_else(|| ProjectError::code("CONVERSATION_CREATE_FAILED"))?;
        let (profile, created) = self.profiles.create(&CreateBotProfile {
            workspace_id,
            display_name: name,
            managed,
            agent_conversation_id: conv_id,
            avatar_salt: "",
        })?;
        let _ = PolicyStore::new(&self.data_home);
        Ok((self.bind_logical_bot(profile)?, created))
    }

    /// Accept a Bot's offered README generation task (`bot-lifecycle.mjs#acceptReadme`).
    pub fn accept_readme(
        &self,
        workspace_id: &str,
        worker_model_selection: Value,
    ) -> Result<Value, ProjectError> {
        let mut profile = self
            .profiles
            .read(workspace_id)
            .filter(BotProfile::is_active)
            .ok_or_else(|| ProjectError::code("BOT_NOT_BOUND"))?;
        if profile.is_global() {
            return Ok(json!({ "ok": false, "code": "OFFER_MISSING" }));
        }
        let Some(offer) = profile.readme_offer.as_ref() else {
            return Ok(json!({ "ok": false, "code": "OFFER_MISSING" }));
        };
        if offer["offered"] != true {
            return Ok(json!({ "ok": false, "code": "OFFER_MISSING" }));
        }
        if offer["accepted"] == true {
            return Ok(json!({ "ok": true, "reused": true, "profile": profile }));
        }
        let conv_id = profile
            .agent_conversation_id
            .clone()
            .ok_or_else(|| ProjectError::code("CONVERSATION_REQUIRED"))?;
        let ws_entry = self
            .registry
            .get(workspace_id)?
            .ok_or_else(|| ProjectError::code("NOT_FOUND"))?;
        let ws_path = PathBuf::from(&ws_entry.path);
        match self.ensure_lease(workspace_id)? {
            LeaseStatus::Acquired { .. } => {}
            LeaseStatus::HeldByOther(_) => {
                return Err(ProjectError::code("desktop_approval_required"));
            }
        }
        let responsibility = self
            .memory
            .visible_search_items(Some(workspace_id))
            .into_iter()
            .find(|m| m.scope == "project" && m.kind == "responsibility" && m.pinned)
            .map(|m| m.text.trim().to_owned())
            .unwrap_or_default();
        let display_name = if profile.display_name.trim().is_empty() {
            "这个项目"
        } else {
            profile.display_name.trim()
        };
        let brief = [
            format!("在「{display_name}」的文件夹里写一份 README，记录这个机器人的职责。"),
            if responsibility.is_empty() {
                "职责以用户刚刚说的为准。".to_owned()
            } else {
                format!("职责：{responsibility}")
            },
        ]
        .join("\n");
        let anchor_id = format!("lifecycle-readme-{workspace_id}");
        self.ensure_bot_anchor_message(
            &conv_id,
            workspace_id,
            &ws_entry.path,
            display_name,
            &anchor_id,
            &brief,
        )?;
        let summary = self.supervisor.spawn_session(
            SpawnSessionRequest {
                workspace_id: workspace_id.to_owned(),
                workspace_path: ws_path,
                parent_conversation_id: conv_id,
                anchor_message_ids: vec![anchor_id],
                input_id: format!("readme-{workspace_id}"),
                surface: match self.host_identity.surface() {
                    HostSurface::Desktop => "desktop".to_owned(),
                    HostSurface::Tui => "tui".to_owned(),
                },
                title: "写 README".to_owned(),
                brief: brief.clone(),
                kind: "docs".to_owned(),
                read_only: false,
                resource_tags: Vec::new(),
                required_capabilities: vec![
                    "local.file.write".to_owned(),
                    "local.file.read".to_owned(),
                ],
                success_criteria: vec![SpawnCriterion {
                    id: Some("c1".to_owned()),
                    kind: "model_review".to_owned(),
                    description: "README 写明这个机器人主要负责什么".to_owned(),
                    command: None,
                    path: None,
                    expect: None,
                }],
                priority: "normal".to_owned(),
                depends_on: vec![],
                supersedes: None,
                objective_id: None,
                isolation: "none".to_owned(),
                target_repo: None,
                base_ref: None,
                runtime_spec: None,
                worker_model_selection,
            },
            true,
        )?;
        profile.readme_offer = Some(json!({
            "offered": true,
            "accepted": true,
            "sessionId": summary.session_id,
        }));
        let saved = self.profiles.save(profile)?;
        Ok(json!({
            "ok": true,
            "sessionId": summary.session_id,
            "profile": saved,
            "session": summary,
        }))
    }

    /// Phase 1 of Bot deletion: validate managed confirmation, archive profile, and record
    /// pending disk cleanup metadata so the shell can trash/unregister the folder safely.
    pub fn delete_bot_prepare(
        &self,
        workspace_id: &str,
        confirm_managed: bool,
    ) -> Result<Value, ProjectError> {
        if !crate::is_valid_workspace_id(workspace_id) {
            return Ok(json!({ "ok": false, "code": "INVALID_WORKSPACE" }));
        }
        let Some(mut profile) = self.profiles.read(workspace_id) else {
            return Ok(json!({ "ok": false, "code": "NOT_FOUND" }));
        };
        if profile.is_global()
            || crate::global_bot::bootstrap_incomplete(&self.data_home, workspace_id)
        {
            return Ok(json!({ "ok": false, "code": crate::BUILTIN_GLOBAL_BOT_PROTECTED }));
        }
        if profile.status == "archived" && profile.deletion_cleanup.is_none() {
            return Ok(json!({ "ok": true, "profile": profile, "reused": true }));
        }
        if profile.managed && !confirm_managed {
            return Ok(json!({ "ok": false, "code": "CONFIRM_REQUIRED" }));
        }
        let existing_folder = profile
            .deletion_cleanup
            .as_ref()
            .and_then(|c| c["folder"].as_str())
            .map(str::to_owned);
        let folder = existing_folder
            .or_else(|| {
                self.registry
                    .get(workspace_id)
                    .ok()
                    .flatten()
                    .map(|e| e.path)
            })
            .unwrap_or_default();
        if profile.managed && folder.is_empty() {
            return Ok(json!({ "ok": false, "code": "NOT_FOUND" }));
        }
        if profile.status != "archived" {
            let mut extra = profile.extra.clone();
            extra.insert("archivedAt".to_owned(), json!(now_iso()));
            profile.status = "archived".to_owned();
            profile.extra = extra;
            profile.deletion_cleanup = Some(json!({
                "folder": folder,
                "trashPending": profile.managed,
                "removePending": !folder.is_empty(),
            }));
            profile = self.profiles.save(profile)?;
        }
        Ok(json!({
            "ok": true,
            "archived": true,
            "managed": profile.managed,
            "path": folder,
            "profile": profile,
        }))
    }

    /// Phase 2 of Bot deletion: clear or record error on `deletionCleanup` after shell trash/remove.
    pub fn delete_bot_finalize_cleanup(
        &self,
        workspace_id: &str,
        folder_removed: bool,
        cleanup_error: Option<&str>,
    ) -> Result<Value, ProjectError> {
        if !crate::is_valid_workspace_id(workspace_id) {
            return Ok(json!({ "ok": false, "code": "INVALID_WORKSPACE" }));
        }
        let Some(mut profile) = self.profiles.read(workspace_id) else {
            return Ok(json!({ "ok": false, "code": "NOT_FOUND" }));
        };
        if profile.is_global()
            || crate::global_bot::bootstrap_incomplete(&self.data_home, workspace_id)
        {
            return Ok(json!({ "ok": false, "code": crate::BUILTIN_GLOBAL_BOT_PROTECTED }));
        }
        let folder = profile
            .deletion_cleanup
            .as_ref()
            .and_then(|c| c["folder"].as_str())
            .map(str::to_owned)
            .unwrap_or_default();
        if folder_removed {
            profile.deletion_cleanup = None;
            let saved = self.profiles.save(profile)?;
            Ok(json!({
                "ok": true,
                "archived": true,
                "profile": saved,
                "removedPath": if folder.is_empty() { Value::Null } else { json!(folder) },
                "trashed": if saved.managed && !folder.is_empty() { json!(folder) } else { Value::Null },
            }))
        } else {
            let mut cleanup = profile
                .deletion_cleanup
                .take()
                .unwrap_or_else(|| json!({ "folder": folder }));
            if let Some(obj) = cleanup.as_object_mut() {
                if let Some(err) = cleanup_error {
                    obj.insert("error".to_owned(), json!(err));
                }
                obj.insert("failedAt".to_owned(), json!(now_iso()));
            }
            profile.deletion_cleanup = Some(cleanup);
            let saved = self.profiles.save(profile)?;
            Ok(json!({
                "ok": false,
                "archived": true,
                "cleanupPending": true,
                "code": cleanup_error.unwrap_or("CLEANUP_FAILED"),
                "profile": saved,
            }))
        }
    }

    /// Submit a user input with full question-state idempotency and closed-question rejection.
    pub fn submit_user_input_full(
        &self,
        req: &SubmitInputRequest<'_>,
    ) -> Result<ProjectInput, ProjectError> {
        self.submit_user_input_with_runtime(req, None)
    }

    pub fn submit_user_input_with_runtime(
        &self,
        req: &SubmitInputRequest<'_>,
        binding: Option<&peer_protocol::runtime_harness::RuntimeBinding>,
    ) -> Result<ProjectInput, ProjectError> {
        self.submit_scoped_input(req, None, binding, false)
    }

    pub fn submit_conversation_input(
        &self,
        req: &SubmitInputRequest<'_>,
        conversation: Option<&str>,
        binding: Option<&peer_protocol::runtime_harness::RuntimeBinding>,
    ) -> Result<ProjectInput, ProjectError> {
        self.submit_scoped_input(req, conversation, binding, true)
    }

    fn submit_scoped_input(
        &self,
        req: &SubmitInputRequest<'_>,
        conversation: Option<&str>,
        binding: Option<&peer_protocol::runtime_harness::RuntimeBinding>,
        probe_external: bool,
    ) -> Result<ProjectInput, ProjectError> {
        let answer_to = req.answer_to.as_deref().map(str::trim).unwrap_or("");
        if let Some(qid) = answer_to.strip_prefix("card:question:reply:") {
            if let Some(conversation) = conversation
                && self
                    .profiles
                    .read(req.workspace_id)
                    .and_then(|profile| profile.agent_conversation_id)
                    .as_deref()
                    != Some(conversation)
            {
                return Err(ProjectError::code("INVALID_INPUT"));
            }
            let existing = self.inputs.list(req.workspace_id)?;
            if existing.iter().any(|i| i.input_id == req.input_id) {
                return self.submit_locked_conversation_input(
                    req,
                    conversation,
                    binding,
                    probe_external,
                );
            }
            if existing
                .iter()
                .any(|i| i.answer_to.as_deref().map(str::trim) == Some(answer_to))
                || self.directory.question_state(req.workspace_id, qid) != Some(QuestionState::Open)
            {
                return Err(ProjectError::code("QUESTION_CLOSED"));
            }
        }
        self.submit_locked_conversation_input(req, conversation, binding, probe_external)
    }

    pub(crate) fn ensure_matter_thread(
        &self,
        workspace: &str,
        id: &str,
    ) -> Result<(), ProjectError> {
        let profile = self
            .profiles
            .read(workspace)
            .filter(BotProfile::is_active)
            .ok_or_else(|| ProjectError::code("BOT_NOT_BOUND"))?;
        let parent = profile
            .agent_conversation_id
            .as_deref()
            .ok_or_else(|| ProjectError::code("CONVERSATION_REQUIRED"))?;
        MatterService::new(&self.data_home).ensure_thread(workspace, id, parent)
    }

    pub fn act_handoff_card(&self, request: &crate::acceptance::HandoffCardRequest) -> Value {
        let ws = &request.workspace_id;
        let reject =
            |reason| json!({"ok":false,"handled":false,"status":"rejected","reason":reason});
        let Some(epoch) = self.lease_epoch(ws) else {
            return reject("LEASE_REQUIRED");
        };
        if self
            .profiles
            .read(ws)
            .filter(BotProfile::is_active)
            .is_none()
        {
            return reject("BOT_NOT_BOUND");
        }
        match self
            .supervisor
            .act_handoff_card(request, || self.holds_lease_generation(ws, &epoch))
        {
            Ok(receipt) => receipt,
            Err(err) => {
                let mut rejected = reject(err.code);
                if !err.detail.is_empty() && err.detail != err.code {
                    rejected["detail"] = json!(err.detail);
                }
                rejected
            }
        }
    }

    /// Explicit human confirmation of a `manual_dod_confirmation_required` completion review gate.
    pub fn confirm_completion_review(
        &self,
        workspace_id: &str,
        session_id: &str,
        review_token: &str,
    ) -> Result<Value, ProjectError> {
        let _ = self
            .profiles
            .read(workspace_id)
            .filter(BotProfile::is_active)
            .ok_or_else(|| ProjectError::code("BOT_NOT_BOUND"))?;
        self.require_held_or_acquire_lease(workspace_id)?;
        let token = review_token.trim();
        if token.is_empty() {
            return Ok(json!({ "ok": false, "error": "invalid_review" }));
        }
        let mut plan = self
            .supervisor
            .find_plan_by_session(workspace_id, session_id)
            .ok_or_else(|| ProjectError::code("NOT_FOUND"))?;
        let plan_id = plan["planId"]
            .as_str()
            .ok_or_else(|| ProjectError::code("INVALID_PLAN"))?
            .to_owned();
        let child_conv_id = plan["delegationOrigin"]["workerConversationId"]
            .as_str()
            .filter(|s| !s.is_empty())
            .or_else(|| plan["conversationId"].as_str())
            .unwrap_or(session_id);
        let child_msgs = self.supervisor.child_conversation_messages(child_conv_id);
        let report = build_session_report(
            &plan,
            session_id,
            plan["status"].as_str().unwrap_or(""),
            &child_msgs,
        );
        let review = project_completion_review_for_plan(&plan, &report);
        let confirmation_id = format!("completion-review:{token}");
        let previous = plan["manualConfirmations"].as_array().and_then(|arr| {
            arr.iter()
                .find(|row| row["confirmationId"].as_str() == Some(&confirmation_id))
                .cloned()
        });
        if let Some(ref prev) = previous {
            if prev["decision"] != "approve" {
                return Ok(json!({ "ok": false, "error": "stale_completion_review" }));
            }
            if plan["runner"]["status"] == "blocked"
                && plan["runner"]["blockedReason"] == "manual_dod_confirmation_required"
                && review.as_ref().and_then(|r| r["reviewToken"].as_str()) != Some(token)
            {
                return Ok(json!({ "ok": false, "error": "stale_completion_review" }));
            }
        } else {
            let Some(ref rev) = review else {
                return Ok(json!({ "ok": false, "error": "stale_completion_review" }));
            };
            if rev["reviewToken"].as_str() != Some(token) {
                return Ok(json!({ "ok": false, "error": "stale_completion_review" }));
            }
            let criterion_ids: Vec<Value> = rev["criteria"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|c| c.get("id").cloned())
                .collect();
            let at = now_iso();
            let mut confirmations = plan["manualConfirmations"]
                .as_array()
                .cloned()
                .unwrap_or_default();
            confirmations.push(json!({
                "confirmationId": confirmation_id,
                "kind": "manual_dod",
                "decision": "approve",
                "criterionIds": criterion_ids,
                "decidedBy": "local_ui",
                "decidedAt": at,
            }));
            plan["manualConfirmations"] = Value::Array(confirmations);
            plan["updatedAt"] = json!(at);
            self.supervisor.save_plan_json(&plan)?;
            plan = self.supervisor.read_plan(&plan_id)?;
        }
        let still_blocked = !matches!(plan["status"].as_str(), Some("failed" | "cancelled"))
            && plan["runner"]["status"] == "blocked"
            && plan["runner"]["blockedReason"] == "manual_dod_confirmation_required";
        if still_blocked {
            plan["runner"]["status"] = json!("running");
            plan["runner"]["phase"] = json!("verify");
            plan["runner"]["intent"] = json!("verify");
            if let Some(obj) = plan["runner"].as_object_mut() {
                obj.remove("blockedReason");
            }
            plan["delegationOrigin"]["phase"] = json!("queued");
            plan["updatedAt"] = json!(now_iso());
            self.supervisor.save_plan_json(&plan)?;
        }
        Ok(if previous.is_some() {
            json!({ "ok": true, "alreadyConfirmed": true })
        } else {
            json!({ "ok": true })
        })
    }

    /// Resume a `paused` or `superseded` delegated session with idempotent user anchor message.
    pub fn resume_session_with_anchor(
        &self,
        workspace_id: &str,
        session_id: &str,
        request_id: &str,
    ) -> Result<Value, ProjectError> {
        let profile = self
            .profiles
            .read(workspace_id)
            .filter(BotProfile::is_active)
            .ok_or_else(|| ProjectError::code("OUT_OF_SCOPE"))?;
        let conv_id = profile
            .agent_conversation_id
            .clone()
            .ok_or_else(|| ProjectError::code("OUT_OF_SCOPE"))?;
        if !self.holds_lease(workspace_id) {
            return Err(ProjectError::code("AGENT_OFFLINE"));
        }
        if request_id.is_empty()
            || request_id.len() > 100
            || !request_id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        {
            return Err(ProjectError::code("INVALID_INPUT"));
        }
        let plan = self
            .supervisor
            .find_plan_by_session(workspace_id, session_id)
            .ok_or_else(|| ProjectError::code("OUT_OF_SCOPE"))?;
        if plan["delegationOrigin"]["workspaceId"].as_str() != Some(workspace_id)
            || plan["delegationOrigin"]["parentConversationId"].as_str() != Some(conv_id.as_str())
        {
            return Err(ProjectError::code("OUT_OF_SCOPE"));
        }
        let anchor_id = format!("resume:{session_id}:{request_id}");
        if plan["delegationOrigin"]["lastResumeAnchorMessageId"].as_str() == Some(&anchor_id) {
            let projected = get_session_projected(&self.data_home, session_id, Some("report"))
                .ok_or_else(|| ProjectError::code("NOT_FOUND"))?;
            return Ok(projected);
        }
        let summary = self
            .supervisor
            .list_sessions(workspace_id)
            .into_iter()
            .find(|s| s.session_id == session_id)
            .ok_or_else(|| ProjectError::code("OUT_OF_SCOPE"))?;
        if !matches!(summary.status.as_str(), "paused" | "superseded") {
            return Err(ProjectError::code("NOT_PAUSED"));
        }
        let ws_path = self
            .registry
            .get(workspace_id)?
            .map(|e| e.path)
            .unwrap_or_default();
        self.ensure_bot_anchor_message(
            &conv_id,
            workspace_id,
            &ws_path,
            &profile.display_name,
            &anchor_id,
            &format!("恢复任务「{}」", summary.title),
        )?;
        if !self.holds_lease(workspace_id) {
            return Err(ProjectError::code("AGENT_OFFLINE"));
        }
        self.supervisor
            .resume_session_anchored(workspace_id, session_id, &anchor_id)?;
        let projected = get_session_projected(&self.data_home, session_id, Some("report"))
            .ok_or_else(|| ProjectError::code("NOT_FOUND"))?;
        Ok(projected)
    }

    /// Release only the target Matter thread after the durable claim succeeds.
    pub fn retry_finalization(
        &self,
        scope: &str,
        id: &str,
        request: &Value,
    ) -> Result<peer_store::matter::MatterCommit, crate::matter::MatterError> {
        let target = crate::matter::ConversationThreadTarget::Matter(id.to_owned());
        let commit = self
            .inputs
            .with_thread_snapshot(scope, &target, |queue| {
                let service = MatterService::new(&self.data_home);
                if queue.pending_for(&target).next().is_some() {
                    return Ok(service.pending_input_conflict(scope, id));
                }
                Ok(service.retry_finalization(scope, id, request))
            })
            .map_err(crate::matter::MatterError::RuntimeRejected)??;
        if !commit.replay {
            self.runner
                .reset_circuit_breaker_for_thread(scope, Some(id));
            self.clear_failure_hold(&format!("{scope}/matter/{id}"));
        }
        Ok(commit)
    }
    /// Retry a stopped/failed Bot turn by clearing its circuit breaker and
    /// requeuing its inputs or marking its existing durable wake batch.
    pub fn retry_turn(&self, workspace_id: &str, turn_id: &str) -> Result<Value, ProjectError> {
        let profile = self
            .profiles
            .read(workspace_id)
            .filter(BotProfile::is_active)
            .ok_or_else(|| ProjectError::code("NOT_FOUND"))?;
        let trimmed = turn_id.trim();
        if trimmed.is_empty() || trimmed.len() > 200 {
            return Err(ProjectError::code("INVALID_INPUT"));
        }
        self.require_held_or_acquire_lease(workspace_id)?;
        if let Some((id, wake)) = MatterService::new(&self.data_home)
            .failed_card(workspace_id, trimmed)
            .map_err(|e| e.project_error())?
        {
            return self
                .retry_finalization(workspace_id, &id, &wake)
                .map(|c| c.receipt)
                .map_err(|e| e.project_error());
        }
        if let Some(conv_id) = profile.agent_conversation_id.as_deref()
            && self
                .inbox
                .request_wake_retry(workspace_id, conv_id, trimmed)?
        {
            self.runner
                .reset_circuit_breaker_for_thread(workspace_id, None);
            self.clear_failure_hold(workspace_id);
            return Ok(json!({ "ok": true, "turnId": trimmed, "requeued": 0 }));
        }
        let parent = profile
            .agent_conversation_id
            .ok_or_else(|| ProjectError::code("NOT_FOUND"))?;
        let inputs = self.inputs.list(workspace_id)?;
        let mut threads: HashSet<_> = inputs
            .iter()
            .map(|input| input.thread_target.conversation(&parent))
            .collect();
        threads.insert(&parent);
        for thread in threads {
            let records = self.conversations.fold_committed(
                thread,
                || (false, false, Vec::new()),
                |(found, admission_hold, anchors), row, _| {
                    if row["turnId"] == trimmed || row["id"] == trimmed {
                        *found = true;
                        *admission_hold |= row["meta"]["inputAdmissionHeld"] == true;
                        anchors.extend(["userInputs", "replyTo"].iter().flat_map(|key| {
                            row[*key]
                                .as_array()
                                .into_iter()
                                .flatten()
                                .filter_map(|value| {
                                    value.as_str()?.strip_prefix("input-").map(str::to_owned)
                                })
                        }));
                    }
                    Ok(())
                },
            );
            let ((matched, admission_hold, anchors), _) = match records {
                Ok(value) => value,
                Err(StoreError::NotFound) => continue,
                Err(error) => return Err(error.into()),
            };
            if admission_hold {
                let pending = self
                    .inputs
                    .pending_execution(workspace_id)?
                    .iter()
                    .any(|input| {
                        input.thread_target.conversation(&parent) == thread
                            && anchors.contains(&input.input_id)
                    });
                if pending {
                    self.clear_account_admission_hold(&Self::thread_hold_key(
                        workspace_id,
                        &parent,
                        thread,
                    ));
                    return Ok(json!({ "ok": true, "turnId": trimmed, "requeued": 0 }));
                }
                return Err(ProjectError::code("STALE_TURN"));
            }
            let mut requeued = 0;
            for input in inputs.iter().filter(|input| {
                input.thread_target.conversation(&parent) == thread
                    && anchors.contains(&input.input_id)
            }) {
                if self.inputs.requeue_for_retry(
                    workspace_id,
                    &input.input_id,
                    true,
                    Some(trimmed),
                )? {
                    requeued += 1;
                }
            }
            if requeued > 0 {
                self.clear_failure_hold(&Self::thread_hold_key(workspace_id, &parent, thread));
                self.runner.reset_circuit_breaker_for_thread(
                    workspace_id,
                    (thread != parent).then_some(thread),
                );
                return Ok(json!({ "ok": true, "turnId": trimmed, "requeued": requeued }));
            }
            if matched {
                return Ok(json!({ "ok": true, "turnId": trimmed, "requeued": 0 }));
            }
        }
        if self.retry_stopped_input(workspace_id, trimmed)? {
            return Ok(json!({ "ok": true, "turnId": trimmed, "requeued": 1 }));
        }
        Err(ProjectError::code("NOT_FOUND"))
    }

    pub fn retry_input_delivery(
        &self,
        workspace_id: &str,
        thread: &ConversationThreadTarget,
    ) -> Result<(), ProjectError> {
        let parent = self
            .profiles
            .read(workspace_id)
            .filter(BotProfile::is_active)
            .and_then(|profile| profile.agent_conversation_id)
            .ok_or_else(|| ProjectError::code("NOT_FOUND"))?;
        let target = thread.conversation(&parent);
        if !thread.is_main() {
            let metadata = self.conversations.read_metadata(target)?.metadata;
            if metadata.as_ref().is_none_or(|meta| {
                meta["workspaceId"] != workspace_id || meta["role"] != "matter_thread"
            }) {
                return Err(ProjectError::code("NOT_FOUND"));
            }
        }
        // Retry schedules work through the existing lease gate. It cannot take over.
        let key = Self::thread_hold_key(workspace_id, &parent, target);
        self.clear_failure_hold(&key);
        self.clear_account_admission_hold(&key);
        if self.holds_lease(workspace_id) {
            self.runner.reset_circuit_breaker_for_thread(
                workspace_id,
                if thread.is_main() { None } else { Some(target) },
            );
        }
        Ok(())
    }

    /// Deliver a user's question answer directly to an existing delegated session when the Bot agent is offline.
    pub fn deliver_offline_answer(
        &self,
        workspace_id: &str,
        session_id: &str,
        text: &str,
    ) -> Result<Value, ProjectError> {
        let sid = session_id.trim();
        let Some(plan) = self.supervisor.find_plan_by_session(workspace_id, sid) else {
            return Ok(json!({ "ok": false, "error": "workspace_mismatch" }));
        };
        if plan["delegationOrigin"]["workspaceId"].as_str() != Some(workspace_id) {
            return Ok(json!({ "ok": false, "error": "workspace_mismatch" }));
        }
        let had_lease = self.holds_lease(workspace_id);
        if !had_lease {
            match self.ensure_lease(workspace_id)? {
                LeaseStatus::Acquired { .. } => {}
                LeaseStatus::HeldByOther(_) => {
                    return Ok(json!({ "ok": false, "error": "lease_held" }));
                }
            }
        }
        let res = self
            .supervisor
            .message_session(workspace_id, sid, text, "answer", true);
        if !had_lease {
            let _ = self.release_lease(workspace_id);
        }
        res?;
        Ok(json!({ "ok": true, "userIntervened": true }))
    }
    /// Suppress watchdog `failed` / `cancelled` transition echoes when the supervisor has already
    /// appended an authoritative `session_ended` event for the same session and terminal status.
    fn filter_duplicate_watchdog_events(
        &self,
        workspace_id: &str,
        events: Vec<Value>,
    ) -> Vec<Value> {
        if events.is_empty() {
            return events;
        }
        let has_terminal_candidates = events
            .iter()
            .any(|ev| matches!(ev["kind"].as_str(), Some("failed" | "cancelled")));
        if !has_terminal_candidates {
            return events;
        }
        let recent = self.inbox.list_recent(workspace_id, 200);
        events
            .into_iter()
            .filter(|ev| {
                let kind = ev["kind"].as_str().unwrap_or("");
                if !matches!(kind, "failed" | "cancelled") {
                    return true;
                }
                let Some(sid) = ev["sessionId"].as_str().filter(|s| !s.is_empty()) else {
                    return true;
                };
                let already_ended = recent.iter().any(|existing| {
                    existing["sessionId"].as_str() == Some(sid)
                        && ((existing["kind"].as_str() == Some("session_ended")
                            && existing["payload"]["status"].as_str() == Some(kind))
                            || existing["kind"].as_str() == Some(kind))
                });
                !already_ended
            })
            .collect()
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
    if active_referenced.is_empty() && !cancelled_referenced.is_empty() {
        return cancelled_referenced.iter().all(|sid| {
            sessions
                .iter()
                .any(|row| row.session_id == *sid && row.status == "cancelled")
        });
    }
    if sessions.iter().any(|row| {
        matches!(
            row.status.as_str(),
            "waiting_user" | "waiting_agent" | "result_ready" | "interrupted"
        )
    }) {
        return false;
    }
    active_referenced.iter().all(|sid| {
        sessions.iter().any(|row| {
            row.session_id == *sid
                && matches!(
                    row.status.as_str(),
                    "queued" | "starting" | "running" | "verifying"
                )
        })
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
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn kxt_backlog_replays_by_original_id_and_recovers_terminal_receipts() {
        use super::kxt_history::{self, AT, EXECUTED_INPUT, PENDING, TAIL_INPUT};
        let home = tempdir().unwrap();
        let workspace = tempdir().unwrap();
        let host = NativeProjectHost::new(home.path(), "0.1.0-test", None).unwrap();
        let (entry, profile) = host
            .bind_workspace(workspace.path(), Some("Kxt mirror"))
            .unwrap();
        let ws = &entry.workspace_id;
        let id = profile.agent_conversation_id.unwrap();
        let metadata = host
            .conversations
            .read_metadata(&id)
            .unwrap()
            .metadata
            .unwrap();
        host.close();
        drop(host);
        kxt_history::seed_conversation(home.path(), &id, metadata);
        kxt_history::seed_input_queue(home.path(), ws);
        let host = NativeProjectHost::new(home.path(), "0.1.0-test", None).unwrap();
        assert!(matches!(
            host.ensure_lease(ws).unwrap(),
            LeaseStatus::Acquired { .. }
        ));

        let consume = || {
            host.inputs
                .consume_with_route(ws, &host.conversations, true, |_| Ok(id.clone()))
                .unwrap()
        };
        let first = consume();
        assert_eq!(
            first
                .consumed
                .iter()
                .map(|item| item.input_id.as_str())
                .collect::<Vec<_>>(),
            PENDING
        );
        assert!(consume().consumed.is_empty());
        let cursor_file = home
            .path()
            .join("project-runtime")
            .join(ws)
            .join("input-cursor.json");
        let cursor: Value = serde_json::from_slice(&fs::read(&cursor_file).unwrap()).unwrap();
        assert_eq!(cursor["inputId"], PENDING[5]);
        assert_eq!(cursor["executedInputId"], EXECUTED_INPUT);
        assert_eq!(cursor["completedInputIds"].as_array().unwrap().len(), 15);
        let history_file = home
            .path()
            .join("conversations")
            .join(format!("{id}.jsonl"));
        let saved_body = fs::read(&history_file).unwrap();
        let mut rewound = cursor;
        rewound["inputId"] = json!(TAIL_INPUT);
        fs::write(&cursor_file, rewound.to_string()).unwrap();
        let projection = host
            .directory()
            .pending_input_projection(ws, &ConversationThreadTarget::MainChat);
        assert_eq!(
            projection["pendingInputs"],
            json!([]),
            "durable originals must win while the cursor lags {projection:?}"
        );
        assert_eq!(consume().consumed.len(), PENDING.len());
        assert_eq!(fs::read(&history_file).unwrap(), saved_body);
        for input in PENDING {
            let snapshot = host
                .conversations
                .read_committed_message(&id, &format!("input-{input}"))
                .unwrap();
            assert_eq!(snapshot.history.messages[0]["inputId"], input);
        }

        assert!(
            host.record_host_input_failure(ws, "MODEL_UNAVAILABLE")
                .unwrap()
        );
        assert!(
            !host
                .record_host_input_failure(ws, "MODEL_UNAVAILABLE")
                .unwrap()
        );
        let ((fallback_cards, fallback_turns), _) = host
            .conversations
            .fold_committed(
                &id,
                || (0, 0),
                |(cards, turns), row, _| {
                    *cards += usize::from(row["meta"]["errorCode"] == "MODEL_UNAVAILABLE");
                    *turns += usize::from(
                        row["kind"] == "agent_turn"
                            && row["id"]
                                .as_str()
                                .is_some_and(|id| id.starts_with("turn-host-failure-")),
                    );
                    Ok(())
                },
            )
            .unwrap();
        assert_eq!((fallback_cards, fallback_turns), (1, 0));
        let first_pending = first
            .pending_execution
            .iter()
            .find(|input| input.input_id == PENDING[0])
            .unwrap();
        let anchor = format!("input-{}", first_pending.input_id);
        let stopped = host.conversations.append_message_idempotent(&id, &json!({
            "id":"turn-stopped-fixture","role":"assistant","kind":"agent_turn","turnId":"turn-stopped-fixture",
            "turnKind":"user","meta":{"diagnosticTiming":{"outcome":"running"}}, "replyTo":[anchor],"createdAt":AT
        }), AT, None).unwrap();
        host.conversations
            .commit_terminal_message(
                &stopped.snapshot,
                "turn-stopped-fixture",
                &json!({
                    "meta":{"diagnosticTiming":{"outcome":"stopped"}}
                }),
                AT,
                None,
            )
            .unwrap();
        assert_eq!(
            host.settled_user_inputs(ws, &id, &first.pending_execution)
                .unwrap(),
            [PENDING[0]]
        );
        let first_page = host.directory().read_interactions(ws, 2, None).unwrap();
        assert!(
            first_page
                .messages
                .iter()
                .any(|row| row["card"] == "agent_unavailable")
        );
        let next = first_page.next_cursor.as_deref().unwrap();
        let next_page = host
            .directory()
            .read_interactions(ws, 2, Some(next))
            .unwrap();
        assert_eq!(first_page.source_version, next_page.source_version);
        assert_ne!(first_page.messages[0]["id"], next_page.messages[0]["id"]);
    }

    #[test]
    fn start_familiarize_spawns_readonly_research_session_and_is_idempotent() {
        let data_dir = tempdir().unwrap();
        let ws_dir = tempdir().unwrap();
        fs::write(ws_dir.path().join("README.md"), "# Demo repo\n").unwrap();
        fs::create_dir_all(ws_dir.path().join(".git/refs/heads")).unwrap();
        fs::write(ws_dir.path().join(".git/HEAD"), "ref: refs/heads/main\n").unwrap();
        fs::write(
            ws_dir.path().join(".git/refs/heads/main"),
            "abcdef1234567890\n",
        )
        .unwrap();

        let host = NativeProjectHost::new(data_dir.path(), "0.1.0-test", None).unwrap();
        let (entry, _) = host.bind_workspace(ws_dir.path(), Some("Demo")).unwrap();

        let page_before = host
            .directory()
            .read_interactions(&entry.workspace_id, 50, None)
            .unwrap();
        assert!(page_before.familiarize_offer.is_some());

        let first = host
            .start_familiarize(&entry.workspace_id, json!({}))
            .unwrap();
        assert!(!first.reused);
        let session_id = match first.kind {
            FamiliarizeKind::Research { session_id } => session_id.expect("session_id"),
            _ => panic!("expected research plan for non-empty repo"),
        };

        let sessions = host.supervisor().list_sessions(&entry.workspace_id);
        assert_eq!(sessions.len(), 1);
        assert_eq!(sessions[0].session_id, session_id);
        assert!(sessions[0].read_only);

        let prof = host.profiles().read(&entry.workspace_id).unwrap();
        let fam = prof.familiarize.expect("familiarize persisted");
        assert_eq!(fam["kind"], "research");
        assert_eq!(fam["dispatched"], true);
        assert!(
            fam["plan"]["task"]["brief"]
                .as_str()
                .unwrap()
                .contains("main")
        );

        let page_after = host
            .directory()
            .read_interactions(&entry.workspace_id, 50, None)
            .unwrap();
        assert!(page_after.familiarize_offer.is_none());

        let second = host
            .start_familiarize(&entry.workspace_id, json!({}))
            .unwrap();
        assert!(second.reused);
        assert_eq!(
            host.supervisor().list_sessions(&entry.workspace_id).len(),
            1
        );
    }

    #[test]
    fn start_familiarize_blank_workspace_asks_responsibility_question_without_spawning() {
        let data_dir = tempdir().unwrap();
        let ws_dir = tempdir().unwrap();
        fs::write(ws_dir.path().join(".gitkeep"), "").unwrap();

        let host = NativeProjectHost::new(data_dir.path(), "0.1.0-test", None).unwrap();
        let (entry, _) = host.bind_workspace(ws_dir.path(), Some("Blank")).unwrap();

        let res = host
            .start_familiarize(&entry.workspace_id, json!({}))
            .unwrap();
        assert!(!res.reused);
        assert_eq!(res.kind, FamiliarizeKind::Blank);
        assert_eq!(
            host.supervisor().list_sessions(&entry.workspace_id).len(),
            0
        );

        let page = host
            .directory()
            .read_interactions(&entry.workspace_id, 50, None)
            .unwrap();
        assert!(page.familiarize_offer.is_none());
        assert!(
            page.messages
                .iter()
                .any(|m| m["content"] == RESPONSIBILITY_QUESTION)
        );

        let prof = host.profiles().read(&entry.workspace_id).unwrap();
        assert_eq!(prof.familiarize.unwrap()["kind"], "blank");
    }

    #[test]
    fn desktop_host_lifecycle_readme_delete_and_question_guard() {
        let data_dir = tempdir().unwrap();
        let ws_dir = tempdir().unwrap();
        let host = NativeProjectHost::new_for_surface(
            data_dir.path(),
            HostSurface::Desktop,
            "0.1.0-test",
            None,
        )
        .unwrap();
        assert!(host.host_id().starts_with("desktop-"));
        assert_eq!(host.host_identity().surface(), HostSurface::Desktop);

        let entry = host
            .registry()
            .register(&ws_dir.path().to_string_lossy(), None)
            .unwrap();
        let (prof, created) = host
            .ensure_bot(&entry.workspace_id, true, Some("Managed Bot"))
            .unwrap();
        assert!(created);
        assert!(prof.managed);
        let (_, created_again) = host
            .ensure_bot(&entry.workspace_id, true, Some("Ignored"))
            .unwrap();
        assert!(!created_again);

        // accept_readme requires offer first
        let missing = host.accept_readme(&entry.workspace_id, json!({})).unwrap();
        assert_eq!(missing["ok"], false);
        assert_eq!(missing["code"], "OFFER_MISSING");

        let mut offered = host.profiles().read(&entry.workspace_id).unwrap();
        offered.readme_offer = Some(json!({ "offered": true }));
        host.profiles().save(offered).unwrap();
        let accepted = host.accept_readme(&entry.workspace_id, json!({})).unwrap();
        assert_eq!(accepted["ok"], true);
        let reused = host.accept_readme(&entry.workspace_id, json!({})).unwrap();
        assert_eq!(reused["ok"], true);
        assert_eq!(reused["reused"], true);

        // Question closure guard on submit_user_input_full
        let conv_id = host
            .profiles()
            .read(&entry.workspace_id)
            .unwrap()
            .agent_conversation_id
            .unwrap();
        host.conversations()
            .append_message_idempotent(
                &conv_id,
                &json!({
                    "id": "q-1",
                    "role": "assistant",
                    "kind": "agent_reply",
                    "content": "Choose?",
                    "question": { "prompt": "Choose?", "options": ["A", "B"] },
                    "createdAt": "2026-11-22T01:00:00.000Z",
                }),
                "2026-11-22T01:00:00.000Z",
                None,
            )
            .unwrap();
        let ans = host
            .submit_user_input_full(&SubmitInputRequest {
                workspace_id: &entry.workspace_id,
                input_id: "in-ans-1",
                surface: "desktop",
                text: "A",
                anchor_refs: vec![],
                quote_refs: vec![],
                task_refs: vec![],
                attachment_refs: vec![],
                attachments: vec![],
                answer_to: Some("card:question:reply:q-1".to_owned()),
                history_ref: None,
                history_snapshot_id: None,
                history_confirmed: None,
            })
            .unwrap();
        assert_eq!(ans.input_id, "in-ans-1");
        // Idempotent repeat of same input_id succeeds
        let replay = host
            .submit_user_input_full(&SubmitInputRequest {
                workspace_id: &entry.workspace_id,
                input_id: "in-ans-1",
                surface: "desktop",
                text: "A",
                anchor_refs: vec![],
                quote_refs: vec![],
                task_refs: vec![],
                attachment_refs: vec![],
                attachments: vec![],
                answer_to: Some("card:question:reply:q-1".to_owned()),
                history_ref: None,
                history_snapshot_id: None,
                history_confirmed: None,
            })
            .unwrap();
        assert_eq!(replay.input_id, "in-ans-1");
        // Different input_id for same question rejects
        let closed = host
            .submit_user_input_full(&SubmitInputRequest {
                workspace_id: &entry.workspace_id,
                input_id: "in-ans-2",
                surface: "desktop",
                text: "B",
                anchor_refs: vec![],
                quote_refs: vec![],
                task_refs: vec![],
                attachment_refs: vec![],
                attachments: vec![],
                answer_to: Some("card:question:reply:q-1".to_owned()),
                history_ref: None,
                history_snapshot_id: None,
                history_confirmed: None,
            })
            .unwrap_err();
        assert_eq!(closed.code, "QUESTION_CLOSED");

        // Managed delete prepare requires confirm_managed
        let need_confirm = host.delete_bot_prepare(&entry.workspace_id, false).unwrap();
        assert_eq!(need_confirm["ok"], false);
        assert_eq!(need_confirm["code"], "CONFIRM_REQUIRED");
        let prep = host.delete_bot_prepare(&entry.workspace_id, true).unwrap();
        assert_eq!(prep["archived"], true);
        let fin = host
            .delete_bot_finalize_cleanup(&entry.workspace_id, true, None)
            .unwrap();
        assert_eq!(fin["ok"], true);
        assert!(
            host.profiles()
                .read(&entry.workspace_id)
                .unwrap()
                .deletion_cleanup
                .is_none()
        );
    }

    #[test]
    fn retry_failure_card_keeps_safe_attempt_and_cause_retryability() {
        use peer_protocol::projection::{
            CauseCode as C, FailureFacts, FailureStage as S, FailureV1,
        };
        for (stage, cause, retryable) in [
            (S::Admission, C::AdmissionDenied, false),
            (S::Selection, C::BindingInvalid, false),
            (S::Profile, C::ProfileMissing, false),
            (S::ModelLoad, C::PreparationTimeout, true),
        ] {
            let home = tempdir().unwrap();
            let workspace = tempdir().unwrap();
            let host = NativeProjectHost::new(home.path(), "test", None).unwrap();
            let (entry, profile) = host.bind_workspace(workspace.path(), Some("Test")).unwrap();
            let ws = &entry.workspace_id;
            host.ensure_lease(ws).unwrap();
            let conv = profile.agent_conversation_id.unwrap();
            let input = host
                .submit_user_input(ws, "retry-input", "Retry", None)
                .unwrap();
            host.inputs()
                .consume(ws, &conv, host.conversations(), true)
                .unwrap();
            assert!(
                host.inputs()
                    .requeue_for_retry(ws, &input.input_id, true, Some(&"x".repeat(100)))
                    .unwrap()
            );
            let token = host
                .inputs()
                .explicit_retry_turn(ws, &input.input_id)
                .unwrap()
                .unwrap();
            assert!(token.contains('~') && token.len() > 96);
            let facts = FailureFacts::new(stage, cause);
            assert!(
                host.record_host_input_failure_with_runtime(
                    ws,
                    "MODEL_UNAVAILABLE",
                    None,
                    Some(facts)
                )
                .unwrap()
            );
            let (cards, _) = host
                .conversations()
                .fold_committed(&conv, Vec::new, |cards, row, _| {
                    if row["card"] == "agent_unavailable" {
                        cards.push(row["meta"]["failure"].clone());
                    }
                    Ok(())
                })
                .unwrap();
            assert_eq!(cards.len(), 1);
            let failure = &cards[0];
            serde_json::from_value::<FailureV1>(failure.clone()).unwrap();
            assert_eq!(
                failure["subject"]["attemptId"],
                format!("att-{}", &crate::sha256_json(&json!(token))[..32])
            );
            assert_eq!(failure["causeCode"], json!(cause));
            assert_eq!(failure["retryable"], retryable);
            assert_eq!(
                json!(bind_attempt_failure(facts, "attempt-1"))["subject"]["attemptId"],
                "attempt-1"
            );
        }
    }

    #[test]
    fn confirm_completion_review_and_retry_turn_and_resume_anchor() {
        let data_dir = tempdir().unwrap();
        let ws_dir = tempdir().unwrap();
        let host = NativeProjectHost::new(data_dir.path(), "0.1.0-test", None).unwrap();
        let (entry, profile) = host.bind_workspace(ws_dir.path(), Some("Test")).unwrap();
        let ws = &entry.workspace_id;
        assert!(matches!(
            host.ensure_lease(ws).unwrap(),
            LeaseStatus::Acquired { .. }
        ));
        assert!(host.lease_epoch(ws).is_some());
        assert_eq!(host.owned_workspaces(), vec![ws.clone()]);

        // Retry turn test
        let inp = host
            .submit_user_input(ws, "retry-inp-1", "do thing", None)
            .unwrap();
        let conv_id = profile.agent_conversation_id.unwrap();
        let consumed = host
            .inputs()
            .consume(ws, &conv_id, host.conversations(), true)
            .unwrap();
        assert_eq!(consumed.pending_execution.len(), 1);
        host.inputs()
            .mark_executed(ws, std::slice::from_ref(&inp.input_id), &[], true)
            .unwrap();
        host.conversations()
            .append_message_idempotent(
                &conv_id,
                &json!({
                    "id": "turn-failed-1",
                    "role": "assistant",
                    "kind": "agent_turn",
                    "turnId": "turn-failed-1",
                    "userInputs": [format!("input-{}", inp.input_id)],
                    "replyTo": [format!("input-{}", inp.input_id)],
                    "createdAt": "2026-11-22T01:05:00.000Z",
                }),
                "2026-11-22T01:05:00.000Z",
                None,
            )
            .unwrap();
        let ret = host.retry_turn(ws, "turn-failed-1").unwrap();
        assert_eq!(ret["ok"], true);
        assert_eq!(ret["requeued"], 1);
        assert!(host.inputs().has_pending(ws));

        // Spawn session for completion review + pause/resume anchor test
        let summary = host
            .supervisor()
            .spawn_session(
                SpawnSessionRequest {
                    workspace_id: ws.clone(),
                    workspace_path: ws_dir.path().to_path_buf(),
                    parent_conversation_id: conv_id.clone(),
                    anchor_message_ids: vec![format!("input-{}", inp.input_id)],
                    input_id: inp.input_id.clone(),
                    surface: "desktop".to_owned(),
                    title: "Manual Review Task".to_owned(),
                    brief: "Do manual task".to_owned(),
                    kind: "implement".to_owned(),
                    read_only: false,
                    resource_tags: Vec::new(),
                    required_capabilities: vec![],
                    success_criteria: vec![SpawnCriterion {
                        id: Some("m1".to_owned()),
                        kind: "manual".to_owned(),
                        description: "User approves result".to_owned(),
                        command: None,
                        path: None,
                        expect: None,
                    }],
                    priority: "normal".to_owned(),
                    depends_on: vec![],
                    supersedes: None,
                    objective_id: None,
                    isolation: "none".to_owned(),
                    target_repo: None,
                    base_ref: None,
                    runtime_spec: None,
                    worker_model_selection: json!({}),
                },
                true,
            )
            .unwrap();
        host.conversations()
            .append_message_idempotent(
                &summary.session_id,
                &json!({
                    "id": "rep-1",
                    "role": "assistant",
                    "content": "Finished manual work summary",
                    "createdAt": "2026-11-22T01:06:00.000Z",
                }),
                "2026-11-22T01:06:00.000Z",
                None,
            )
            .unwrap();
        let mut plan = host.supervisor().read_plan(&summary.plan_id).unwrap();
        plan["delegationOrigin"]["phase"] = json!("running");
        plan["runner"] = json!({
            "enabled": true,
            "status": "blocked",
            "blockedReason": "manual_dod_confirmation_required",
        });
        host.supervisor().save_plan_json(&plan).unwrap();

        let child_msgs = host
            .supervisor()
            .child_conversation_messages(&summary.conversation_id);
        let report = build_session_report(
            &plan,
            &summary.session_id,
            plan["status"].as_str().unwrap_or(""),
            &child_msgs,
        );
        let review = project_completion_review_for_plan(&plan, &report).unwrap();
        let token = review["reviewToken"].as_str().unwrap().to_owned();
        let conf = host
            .confirm_completion_review(ws, &summary.session_id, &token)
            .unwrap();
        assert_eq!(conf["ok"], true);
        let updated_plan = host.supervisor().read_plan(&summary.plan_id).unwrap();
        assert_eq!(updated_plan["delegationOrigin"]["phase"], "queued");
        assert_eq!(updated_plan["runner"]["status"], "running");

        // Pause + resume with anchor
        host.supervisor()
            .control_session(ws, &summary.session_id, "pause", "user_pause", true)
            .unwrap();
        let resumed = host
            .resume_session_with_anchor(ws, &summary.session_id, "req-123")
            .unwrap();
        assert_eq!(resumed["status"], "queued");
        let resumed_idem = host
            .resume_session_with_anchor(ws, &summary.session_id, "req-123")
            .unwrap();
        assert_eq!(resumed_idem["sessionId"], summary.session_id);
    }

    #[test]
    fn routine_host_wake_wait_absorbs_agent_cancelled_events_but_keeps_failures() {
        let cancelled_session = crate::WorkSessionSummary {
            session_id: "sess-1".to_owned(),
            workspace_id: "ws-1".to_owned(),
            conversation_id: "sess-1".to_owned(),
            plan_id: "plan-1".to_owned(),
            title: "熟悉项目".to_owned(),
            status: "cancelled".to_owned(),
            phase: "cancelled".to_owned(),
            read_only: true,
            priority: "normal".to_owned(),
            updated_at: "2026-11-24T12:13:16.000Z".to_owned(),
            accepted: false,
            result_accepted_at: None,
            matter_id: None,
            accepted_by: None,
            worktree_path: None,
            approval_id: None,
            handoff_status: None,
            anchor_message_ids: vec![],
            follow_up_epoch: None,
        };
        let agent_cancel = vec![json!({
            "kind": "session_ended",
            "sessionId": "sess-1",
            "payload": { "status": "cancelled", "initiatedBy": "project_agent" }
        })];
        assert!(is_routine_host_wake_wait(
            &agent_cancel,
            std::slice::from_ref(&cancelled_session)
        ));

        let duplicate_cancelled = vec![json!({
            "kind": "cancelled",
            "sessionId": "sess-1",
            "payload": { "status": "cancelled" }
        })];
        assert!(is_routine_host_wake_wait(
            &duplicate_cancelled,
            std::slice::from_ref(&cancelled_session)
        ));

        let failed_event = vec![json!({
            "kind": "session_ended",
            "sessionId": "sess-1",
            "payload": { "status": "failed" }
        })];
        assert!(!is_routine_host_wake_wait(
            &failed_event,
            std::slice::from_ref(&cancelled_session)
        ));

        let external_cancel = vec![json!({
            "kind": "session_ended",
            "sessionId": "sess-1",
            "payload": { "status": "cancelled" }
        })];
        assert!(!is_routine_host_wake_wait(
            &external_cancel,
            std::slice::from_ref(&cancelled_session)
        ));

        // Pure self-initiated cancellation still absorbs even when an unrelated older session is result_ready.
        let unrelated_ready = crate::WorkSessionSummary {
            session_id: "sess-old".to_owned(),
            status: "result_ready".to_owned(),
            phase: "result_ready".to_owned(),
            ..cancelled_session.clone()
        };
        assert!(is_routine_host_wake_wait(
            &agent_cancel,
            &[cancelled_session, unrelated_ready]
        ));
    }

    #[test]
    fn filter_duplicate_watchdog_events_suppresses_echo_after_session_ended() {
        let dir = tempdir().unwrap();
        let host = NativeProjectHost::new(dir.path(), "0.1.0-test", None).unwrap();
        let ws = "ws-dedup";
        host.inbox
            .append(
                ws,
                &[json!({
                    "eventId": "ev-ended-1",
                    "kind": "session_ended",
                    "sessionId": "sess-1",
                    "payload": { "status": "failed" }
                })],
            )
            .unwrap();

        let filtered = host.filter_duplicate_watchdog_events(
            ws,
            vec![
                json!({ "kind": "failed", "sessionId": "sess-1" }),
                json!({ "kind": "failed", "sessionId": "sess-2" }),
                json!({ "kind": "result_ready", "sessionId": "sess-1" }),
            ],
        );
        assert_eq!(filtered.len(), 2);
        assert_eq!(filtered[0]["sessionId"], "sess-2");
        assert_eq!(filtered[1]["kind"], "result_ready");
    }

    #[test]
    fn legacy_matter_question_never_selects_a_physical_thread() {
        let f = crate::supervisor::parent_coordination::thread_tests::Fixture::new();
        f.ask();
        let host = &f.host;
        let batch = host.inbox().take_batch(&f.scope, i64::MAX, true);
        host.inbox()
            .commit_batch(&f.scope, batch.through_seq, true)
            .unwrap();
        let parent = host
            .profiles()
            .read(&f.scope)
            .unwrap()
            .agent_conversation_id
            .unwrap();
        let busy = host
            .admit_conversation(&f.scope, &f.id, None)
            .unwrap()
            .unwrap();
        assert_eq!(
            host.pending_wake_target(&f.scope, Some(&parent)),
            Some(parent.clone())
        );
        assert!(!host.supervisor().has_due_coordination_wakes(&f.scope, 100));
        drop(busy);
        assert_eq!(
            host.pending_wake_target(&f.scope, Some(&parent)),
            Some(parent)
        );
        assert!(
            host.conversations()
                .read_metadata(&f.id)
                .unwrap()
                .metadata
                .is_none()
        );
    }

    #[tokio::test]
    async fn matter_thread_wake_failures_back_off_15s_60s_exhausted_via_maybe_run_wake_turn() {
        use crate::matter::{Brief, MatterService};
        use peer_store::matter::{MATTER_DATABASE, MatterStore, MatterStoreResult};

        let home = tempdir().unwrap();
        let workspace = tempdir().unwrap();
        let host = NativeProjectHost::new(home.path(), "0.1.0-test", Some(1)).unwrap();
        let (entry, profile) = host
            .bind_workspace(workspace.path(), Some("MatterWakeBackoff"))
            .unwrap();
        let scope = &entry.workspace_id;
        let main_conv = profile.agent_conversation_id.unwrap();
        host.ensure_lease(scope).unwrap();

        let service = MatterService::new(home.path());
        let brief: Brief = serde_json::from_value(json!({
            "title": "Matter wake backoff",
            "goal": "Ensure failed matter wakes back off via maybe_run_wake_turn",
            "constraints": [],
            "doneMeans": "15s -> 60s -> exhausted"
        }))
        .unwrap();
        let opened = service
            .create_user(scope, "create-matter-wake-backoff", brief)
            .unwrap();
        let matter_id = opened.receipt["matterId"].as_str().unwrap().to_owned();
        let at = "2026-12-10T02:00:00.000Z";
        MatterStore::new(home.path())
            .write(scope, |tx| -> MatterStoreResult<()> {
                tx.activity(
                    &matter_id,
                    &mut peer_store::matter::Activity {
                        activity_id: "act-host-wake-backoff".into(),
                        seq: 0,
                        kind: "status_changed".into(),
                        actor_kind: "host".into(),
                        body: String::new(),
                        payload: json!({}),
                        operation_id: "op-host-wake-backoff".into(),
                        created_at: at.into(),
                    },
                )?;
                tx.enqueue(
                    &matter_id,
                    "act-host-wake-backoff",
                    "wake_matter_thread",
                    &json!({"sessionId": "sess-1", "wakeKind": "session_ended"}),
                )?;
                Ok(())
            })
            .unwrap();

        let cancel = CancellationToken::new();
        let db_path = home.path().join(MATTER_DATABASE);
        let read_retry = || {
            let conn = rusqlite::Connection::open(&db_path).unwrap();
            let raw: String = conn
                .query_row(
                    "SELECT payload_json FROM matter_outbox WHERE activity_id='act-host-wake-backoff'",
                    [],
                    |row| row.get(0),
                )
                .unwrap();
            serde_json::from_str::<Value>(&raw).unwrap()["wakeRetry"].clone()
        };
        let rewind_backoff_due = || {
            let conn = rusqlite::Connection::open(&db_path).unwrap();
            let raw: String = conn
                .query_row(
                    "SELECT payload_json FROM matter_outbox WHERE activity_id='act-host-wake-backoff'",
                    [],
                    |row| row.get(0),
                )
                .unwrap();
            let mut payload: Value = serde_json::from_str(&raw).unwrap();
            payload["wakeRetry"]["nextAttemptMs"] = json!(1);
            conn.execute(
                "UPDATE matter_outbox SET payload_json=?1 WHERE activity_id='act-host-wake-backoff'",
                rusqlite::params![payload.to_string()],
            )
            .unwrap();
        };

        // Attempt 1: Peer Core without model -> Err(MODEL_UNAVAILABLE) -> 15s backoff
        let err1 = host
            .maybe_run_wake_turn(
                scope,
                workspace.path(),
                &main_conv,
                (None, None),
                Value::Null,
                &cancel,
                true,
            )
            .await
            .unwrap_err();
        assert_eq!(err1.code, "MODEL_UNAVAILABLE");
        let r1 = read_retry();
        assert_eq!(r1["attempts"], 1);
        assert_eq!(r1["status"], "backoff");
        assert_eq!(
            r1["nextAttemptMs"].as_i64().unwrap() - r1["lastAttemptMs"].as_i64().unwrap(),
            15_000
        );
        // Immediately re-calling must NOT spin-loop!
        assert!(
            host.maybe_run_wake_turn(
                scope,
                workspace.path(),
                &main_conv,
                (None, None),
                Value::Null,
                &cancel,
                true,
            )
            .await
            .unwrap()
            .is_none(),
            "backed-off matter wake must not re-fire before 15s"
        );

        // Attempt 2 (after 15s backoff expires): Err(MODEL_UNAVAILABLE) -> 60s backoff
        rewind_backoff_due();
        let err2 = host
            .maybe_run_wake_turn(
                scope,
                workspace.path(),
                &main_conv,
                (None, None),
                Value::Null,
                &cancel,
                true,
            )
            .await
            .unwrap_err();
        assert_eq!(err2.code, "MODEL_UNAVAILABLE");
        let r2 = read_retry();
        assert_eq!(r2["attempts"], 2);
        assert_eq!(r2["status"], "backoff");
        assert_eq!(
            r2["nextAttemptMs"].as_i64().unwrap() - r2["lastAttemptMs"].as_i64().unwrap(),
            60_000
        );

        // Attempt 3 (after 60s backoff expires): Err(MODEL_UNAVAILABLE) -> exhausted
        rewind_backoff_due();
        let err3 = host
            .maybe_run_wake_turn(
                scope,
                workspace.path(),
                &main_conv,
                (None, None),
                Value::Null,
                &cancel,
                true,
            )
            .await
            .unwrap_err();
        assert_eq!(err3.code, "MODEL_UNAVAILABLE");
        let r3 = read_retry();
        assert_eq!(r3["attempts"], 3);
        assert_eq!(r3["exhausted"], true);
        assert_eq!(r3["status"], "exhausted");
        assert!(!service.has_work(scope));
    }
}

#[cfg(test)]
mod failure_hold_tests;
#[cfg(test)]
mod wake_retry_tests;

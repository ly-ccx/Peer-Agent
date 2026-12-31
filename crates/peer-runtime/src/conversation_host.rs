//! Ordinary conversation Host over the same cognition, turn and Provider seams.
//! A conversation/stream is its actual principal; no Goal/Work is synthesized.
use crate::turn_loop::TurnError;
use crate::{
    CancellationToken,
    capability::{CapabilityError as HostError, now},
    cognition::{CognitionHost, CognitionRequest, ContextPipeline},
    live_execution::{Attempt, ExecutionRegistry},
    model::{
        ModelContinuation, ModelError, ModelObservation, ModelToolCall, ModelTurn, NativeModel,
        PreparedRequest,
    },
    providers::{CapabilityProvider, ProviderRegistry, RuntimeMode, RuntimeProjection},
    session_host::{LocalPermissionDecision, PermissionInput},
    system_context::{
        ConversationContext, assemble_conversation_context,
        delegated::{
            DelegatedVerificationContext, DelegatedWorkContext, assemble_delegated_verification,
            assemble_delegated_work,
        },
        instructions::ProjectInstructions,
    },
    usage_accounting::{RequestMetadata, RuntimeUsageAccounting, UsageSnapshot},
};
use peer_protocol::{
    ConversationExecution, ConversationExecutionIdentity, ConversationExecutionPhase,
    LocalAccessLevel, UsagePurpose, WORKING_PLAN_CAPABILITY, WorkingPlanSnapshot,
    WorkingPlanStepStatus, format_working_plan_fact_block,
};
use peer_store::{
    ConversationExecutionToken, ConversationMetadataPublication, ConversationModelSelection,
    ConversationStore, GoalStore, HistorySnapshot, McpRegistryStore, NewConversation,
    NewConversationExecution, RunnerAdmission, RunnerStop, WorkingPlanStore,
};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet, HashSet},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
mod background_shell;
mod direct_reissue;
mod direct_turn;
mod effect;
mod explorer;
mod foreground_shell;
mod goal_inspect;
mod goal_intake;
mod hooks;
mod peer_receiver;
pub use peer_receiver::{OpeningDestination, PeerOpening};
mod permission;
mod readonly_worker;
mod recovery;
mod resource_claims;
pub use direct_reissue::DirectTurnRecovery;
pub use direct_turn::{
    DirectProjectionGuard, DirectToolResult, DirectTurnOptions, DirectTurnStartError,
    DirectTurnToolExecutor,
};
mod runner;
mod tool;
use crate::providers::tool_security;
mod user_input;
mod verifier;
use permission::ToolGrant;
use runner::RunnerOutcome;

#[derive(Debug)]
struct AccessState {
    level: LocalAccessLevel,
    revision: u64,
    session_approvals: HashSet<String>,
    /// The principal is immutable. Only direct Bot access follows tier changes.
    bot: Option<BotPolicySource>,
}

#[derive(Clone, Debug)]
struct BotPolicySource {
    home: PathBuf,
    workspace_id: String,
    conversation_id: String,
    task: Option<Arc<peer_protocol::TaskAccess>>,
}
impl BotPolicySource {
    fn read(&self) -> Result<(LocalAccessLevel, u64), HostError> {
        let store = peer_store::PolicyStore::new(&self.home);
        if let Some(task) = &self.task {
            store
                .validate_task_policy(&task.source)
                .map_err(|error| HostError(policy_error(error)))?;
            let policy = &task.source.policy;
            return Ok((policy.access_level, policy.revision));
        }
        let policy = store
            .read_existing(&self.workspace_id)
            .map_err(|error| HostError(policy_error(error)))?;
        if policy.workspace_id != self.workspace_id
            || policy.conversation_id != self.conversation_id
        {
            return Err(HostError("access_identity_invalid"));
        }
        Ok((policy.access_level, policy.revision))
    }
}
fn policy_error(error: peer_store::StoreError) -> &'static str {
    match error {
        peer_store::StoreError::OutOfScope
        | peer_store::StoreError::NotFound
        | peer_store::StoreError::InvalidInput => "access_identity_invalid",
        peer_store::StoreError::LockBusy | peer_store::StoreError::VersionChanged => {
            "access_policy_busy"
        }
        _ => "access_policy_unavailable",
    }
}

/// Host-owned live access revision. UI/ACP commands change this actual authority;
/// persisted approval history alone never constructs it or a ToolGrant.
#[derive(Clone, Debug)]
pub struct ConversationAccess(Arc<Mutex<AccessState>>);
impl ConversationAccess {
    pub fn new(level: LocalAccessLevel) -> Self {
        Self(Arc::new(Mutex::new(AccessState {
            level,
            revision: 0,
            session_approvals: HashSet::new(),
            bot: None,
        })))
    }
    /// The access of a project Bot itself. Every later call
    /// re-reads that Bot's current policy; a changed level or revision ends the
    /// session approvals recorded under the earlier policy. A missing, damaged
    /// or replaced policy never falls back to another level.
    pub fn for_bot(home: impl AsRef<Path>, workspace_id: &str) -> Result<Self, HostError> {
        let home = home.as_ref().to_owned();
        let policy = peer_store::PolicyStore::new(&home)
            .read_existing(workspace_id)
            .map_err(|error| HostError(policy_error(error)))?;
        Ok(Self(Arc::new(Mutex::new(AccessState {
            level: policy.access_level,
            revision: policy.revision,
            session_approvals: HashSet::new(),
            bot: Some(BotPolicySource {
                home,
                workspace_id: policy.workspace_id,
                conversation_id: policy.conversation_id,
                task: None,
            }),
        }))))
    }
    /// Open a host-issued task snapshot with an empty session approval set.
    /// The owner, registration and exact historical policy row are still live checks.
    pub fn for_task(
        home: impl AsRef<Path>,
        task: peer_protocol::TaskAccess,
    ) -> Result<Self, HostError> {
        let source = BotPolicySource {
            home: home.as_ref().to_owned(),
            workspace_id: task.source.policy.workspace_id.clone(),
            conversation_id: task.source.policy.conversation_id.clone(),
            task: Some(Arc::new(task)),
        };
        let (level, revision) = source.read()?;
        Ok(Self(Arc::new(Mutex::new(AccessState {
            level,
            revision,
            session_approvals: HashSet::new(),
            bot: Some(source),
        }))))
    }
    pub fn set(&self, level: LocalAccessLevel) -> Result<(), HostError> {
        let mut state = self
            .0
            .lock()
            .map_err(|_| HostError("permission_unavailable"))?;
        if state.bot.is_some() {
            // Neither Bot nor task policy is editable by a runtime session.
            return Err(HostError("access_policy_bot_owned"));
        }
        if state.level != level {
            state.revision = state
                .revision
                .checked_add(1)
                .filter(|n| *n <= 9_007_199_254_740_991)
                .ok_or(HostError("permission_revision_limit"))?;
            state.level = level;
            state.session_approvals.clear();
        }
        Ok(())
    }
    pub fn clear_session_approvals(&self) {
        if let Ok(mut state) = self.0.lock() {
            state.session_approvals.clear();
        }
    }
    pub(super) fn has_session_approval(&self, revision: u64, key: &str) -> Result<bool, HostError> {
        let state = self
            .0
            .lock()
            .map_err(|_| HostError("permission_unavailable"))?;
        Ok(state.revision == revision && state.session_approvals.contains(key))
    }
    pub(super) fn remember_session_approval(
        &self,
        revision: u64,
        key: String,
    ) -> Result<bool, HostError> {
        let mut state = self
            .0
            .lock()
            .map_err(|_| HostError("permission_unavailable"))?;
        if state.revision != revision {
            return Ok(false);
        }
        if state.session_approvals.len() < 512 {
            state.session_approvals.insert(key);
        }
        Ok(true)
    }
    /// The level and policy revision that the next call is decided under. A
    /// Bot-owned access re-reads its policy here.
    pub fn snapshot(&self) -> Result<(LocalAccessLevel, u64), HostError> {
        let _budget = peer_store::ReadDeadline::enter(peer_store::ReadDeadline::after(
            Duration::from_millis(50),
        ));
        let (bot, previous) = {
            let state = self
                .0
                .lock()
                .map_err(|_| HostError("permission_unavailable"))?;
            let previous = (state.level, state.revision);
            let Some(bot) = state.bot.clone() else {
                return Ok(previous);
            };
            (bot, previous)
        };
        // The principal is immutable. Never wait for external storage while
        // holding the session mutex or overwrite a concurrent observation.
        let current = bot.read()?;
        let mut state = self
            .0
            .lock()
            .map_err(|_| HostError("permission_unavailable"))?;
        let seen = (state.level, state.revision);
        if peer_store::ReadDeadline::expired() || (seen != previous && seen != current) {
            return Err(HostError("access_policy_busy"));
        }
        if seen != current {
            state.level = current.0;
            state.revision = current.1;
            state.session_approvals.clear();
        }
        Ok(current)
    }
    /// Identity of the policy behind a grant or approval at `revision`.
    fn policy_revision(&self, stream_id: &str, revision: u64) -> Result<String, HostError> {
        let state = self
            .0
            .lock()
            .map_err(|_| HostError("permission_unavailable"))?;
        Ok(match &state.bot {
            Some(bot) => match &bot.task {
                Some(task) => format!(
                    "task:{}:{}:{}:{revision}",
                    task.plan_id, task.session_id, task.follow_up_epoch
                ),
                None => format!(
                    "bot:{}:{}:{revision}",
                    bot.workspace_id, bot.conversation_id
                ),
            },
            None => format!("ordinary:{stream_id}:{revision}"),
        })
    }
    fn bot_principal(&self) -> Result<Option<BotPolicySource>, HostError> {
        Ok(self
            .0
            .lock()
            .map_err(|_| HostError("permission_unavailable"))?
            .bot
            .clone())
    }
    /// Whether policy ownership is tied to a registered project Bot.
    pub(super) fn follows_bot(&self) -> bool {
        self.0.lock().is_ok_and(|state| state.bot.is_some())
    }
    pub(super) fn bot_workspace_id(&self) -> Option<String> {
        self.0
            .lock()
            .ok()
            .and_then(|state| state.bot.as_ref().map(|bot| bot.workspace_id.clone()))
    }
}
pub struct ConversationOptions<'a> {
    pub workspace: &'a Path,
    pub conversation_id: Option<&'a str>,
    pub resume_from: Option<&'a ConversationExecution>,
    pub prompt: &'a str,
    pub image_paths: &'a [PathBuf],
    pub provider_id: &'a str,
    pub mode: RuntimeMode,
    pub effort: &'a str,
    pub persist_model_selection: bool,
    pub allowlist: Option<&'a [String]>,
    pub max_turns: Option<usize>,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AutomationPermissionPolicy {
    pub preset: String,
    pub allowed_capability_ids: Vec<String>,
    pub blocked_capability_ids: Vec<String>,
}

pub struct PreparedConversationOptions<'a> {
    pub workspace: &'a Path,
    pub conversation_id: &'a str,
    pub stream_id: &'a str,
    pub assistant_message_id: &'a str,
    pub provider_id: &'a str,
    pub mode: RuntimeMode,
    pub effort: &'a str,
    pub persist_model_selection: bool,
    pub resume_interrupted_reply: bool,
    pub runtime_reminders: &'a [(String, String)],
    pub config_instructions: Option<&'a [crate::system_context::instructions::ConfigInstruction]>,
    pub context_attachments: &'a [Value],
    pub context_extensions: &'a [Value],
    pub automation_policy: Option<&'a AutomationPermissionPolicy>,
    pub allowlist: Option<&'a [String]>,
    pub max_turns: Option<usize>,
    pub extra_providers: Vec<Box<dyn crate::providers::CapabilityProvider>>,
}
pub struct ConversationOutcome {
    pub session_id: String,
    pub content: String,
    pub turns: usize,
    pub usage: UsageSnapshot,
    pub lifetime_usage: Option<Value>,
    pub error: Option<&'static str>,
    pub failure_detail: Option<String>,
    pub exhausted_after_input_rejection: bool,
    /// Runtime-only provider diagnosis for the terminal inference failure.
    pub model_error: Option<ModelError>,
    pub goal: Option<Value>,
    pub context_accounting: Option<Value>,
    pub stop_reason: Option<&'static str>,
    pub parent_question: Option<ParentAgentQuestion>,
}

pub struct ParentAgentQuestion {
    pub call_id: String,
    pub question: String,
    pub payload: peer_protocol::ParentQuestionPayload,
}
pub struct CompactOutcome {
    pub method: String,
    pub original_message_count: usize,
}
pub struct CompactOptions<'a> {
    pub workspace: &'a Path,
    pub conversation_id: &'a str,
    pub resume_from: Option<&'a ConversationExecution>,
    pub provider_id: &'a str,
    pub mode: RuntimeMode,
    pub effort: &'a str,
    pub desktop_host: bool,
}
/// Presentation events from the ordinary Host. Assistant deltas are provisional
/// display text; AssistantText is published after the complete text is committed.
pub enum ConversationEvent<'a> {
    Started {
        conversation_id: &'a str,
    },
    ThinkingDelta(&'a str),
    AssistantDelta(&'a str),
    AssistantText(&'a str),
    ToolPrepared {
        call_id: &'a str,
        tool: &'a str,
        arguments: &'a Value,
    },
    PermissionSettled {
        call_id: &'a str,
        granted: bool,
        reason: &'a str,
    },
    ToolSettled {
        call_id: &'a str,
        result: &'a Value,
        evidence_ref: Option<&'a str>,
    },
    Usage(&'a UsageSnapshot),
}
/// Internal time coordinates for the tool segment just published. Never a
/// separate stream event or a second source of tool completion.
pub struct WorkerToolTime {
    pub call_id: String,
    pub started_at_ms: Option<i64>,
    pub ended_at_ms: Option<i64>,
}

pub trait ConversationOutput {
    fn worker_timing(
        &mut self,
        _timing: peer_protocol::reply_trace::WorkerTiming,
        _tool: Option<WorkerToolTime>,
    ) {
    }

    /// Optionally associate the live stream with the stable persisted assistant
    /// message ID and turn ID before `ConversationEvent::Started`.
    fn bind_message(&mut self, _assistant_message_id: &str, _turn_id: Option<&str>) {}

    fn publish<'a>(
        &'a mut self,
        event: ConversationEvent<'a>,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<(), HostError>> + 'a>>;

    /// Reset provisional text/thinking before a new attempt for the same step.
    /// Return true once the reset is reflected in all live readers. Legacy
    /// outputs fall back to the committed assistant record after a retry.
    fn model_retry<'a>(
        &'a mut self,
        _notice: crate::model::ModelRetryNotice,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<bool, HostError>> + 'a>> {
        Box::pin(async { Ok(false) })
    }
}

pub enum GoalRunnerEvent<'a> {
    Started {
        plan_id: &'a str,
        conversation_id: &'a str,
    },
    TickStarted {
        plan_id: &'a str,
        conversation_id: &'a str,
        stream_id: &'a str,
        turn_number: u64,
        assistant_message_id: &'a str,
        started_at_ms: i64,
    },
    TickFinished {
        plan_id: &'a str,
        conversation_id: &'a str,
        stream_id: &'a str,
        error: Option<&'a str>,
        cancelled: bool,
        usage: &'a UsageSnapshot,
    },
    PlanChanged {
        plan_id: &'a str,
        conversation_id: &'a str,
        change_kind: &'a str,
    },
    StateChanged {
        plan_id: &'a str,
        conversation_id: &'a str,
        event_type: &'a str,
        detail: Value,
    },
}

#[derive(Debug, Clone)]
pub struct VisualVerificationOutcome {
    pub required: bool,
    pub passed: bool,
    pub report: Value,
}

pub trait GoalHostHooks {
    fn on_goal_event<'a>(
        &'a mut self,
        event: GoalRunnerEvent<'a>,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + 'a>>;

    fn run_visual_verification<'a>(
        &'a mut self,
        plan_id: &'a str,
        conversation_id: &'a str,
        verifier_run_id: &'a str,
        workspace: &'a Path,
        cancel: &'a CancellationToken,
    ) -> std::pin::Pin<
        Box<dyn std::future::Future<Output = Result<VisualVerificationOutcome, HostError>> + 'a>,
    >;
}

pub struct GoalPlanRunOptions<'a> {
    pub plan_id: &'a str,
    pub workspace: &'a Path,
    pub stream_id: &'a str,
    pub provider_id: &'a str,
    pub effort: &'a str,
    pub allow_resume: bool,
    pub pause_requested: Option<Arc<AtomicBool>>,
    pub allowlist: Option<&'a [String]>,
    pub max_turns: Option<usize>,
    pub extra_providers: Vec<Box<dyn crate::providers::CapabilityProvider>>,
}

pub struct GoalPlanRunOutcome {
    pub plan_id: String,
    pub conversation_id: String,
    pub turns: usize,
    pub usage: UsageSnapshot,
    pub lifetime_usage: Option<Value>,
    pub error: Option<&'static str>,
    pub goal: Option<Value>,
}
/// Optional per-Bot Skill and MCP mounting overrides applied to delegated child runs.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CapabilityOverrides {
    pub enabled_skill_ids: Vec<String>,
    pub disabled_skill_ids: Vec<String>,
    pub enabled_mcp_ids: Vec<String>,
    pub disabled_mcp_ids: Vec<String>,
}

struct DelegatedMaterials {
    opening_attachments: Vec<Value>,
    resolve_image: crate::canonical_history::WorkspaceImageResolver,
    resolve_file: Option<crate::canonical_history::WorkspaceFileResolver>,
}

type MemorySendGuard = Arc<dyn Fn() -> Result<Box<dyn Send>, ModelError> + Send + Sync>;

#[derive(Clone)]
struct DelegatedMemory {
    content: String,
    guard: MemorySendGuard,
    delivered: Arc<dyn Fn() -> Result<(), ModelError> + Send + Sync>,
}

type DelegatedActionGate = Arc<dyn Fn() -> Result<(), HostError> + Send + Sync>;

type DelegatedInputReader =
    Arc<dyn Fn(u64) -> Result<Vec<DelegatedInput>, HostError> + Send + Sync>;

struct BoundInputs {
    read: DelegatedInputReader,
    opening: Option<Arc<crate::manifest::WorkerStart>>,
}

pub struct DelegatedInput {
    /// Durable receipt for actor-owned boundary deliveries. These do not
    /// share the legacy mailbox sequence or advance its watermark.
    pub after_append: Option<Box<dyn FnOnce() -> Result<(), HostError> + Send>>,
    pub message: Value,
    pub model_context: Option<Value>,
}

pub use peer_protocol::runtime_harness::{DelegatedCriterionFact, DelegatedTaskContract};

/// One Host instance owns the bounded live registry across ordinary sessions.
/// Discovery is read-only. A dropped runner stays unknown, never implicitly idle.
pub struct NativeConversationRuntime {
    foreground: Option<peer_store::matter::v10::ForegroundSession>,
    home: PathBuf,
    live: ExecutionRegistry,
    access: ConversationAccess,
    capability_overrides: CapabilityOverrides,
    delegated_inputs: Option<DelegatedInputReader>,
    delegated_memory: Option<DelegatedMemory>,
    delegated_action_gate: Option<DelegatedActionGate>,
    delegated_materials: Option<DelegatedMaterials>,
    delegated_contract: Option<DelegatedTaskContract>,
    peer_start: Option<Arc<crate::manifest::WorkerStart>>,
    opening: Option<Box<dyn PeerOpening>>,
    claimed_turn: Option<Value>,
    worker_launch: Option<peer_store::matter::v10::WorkerLaunch>,
    worker_runtime: Option<(
        peer_protocol::runtime_harness::RuntimeFrozenIdentity,
        String,
        Option<String>,
    )>,
    delegated_write_scope: Option<crate::providers::WriteScope>,
    direct_read_roots: Vec<PathBuf>,
    selected_folders: Vec<crate::providers::SelectedFolder>,
    parent_notice: Option<crate::providers::interaction::ParentNoticeHandler>,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ExecutionSurface {
    Headless,
    DelegatedWork,
    DelegatedVerification,
    DirectTurn,
    Observed,
    Interactive,
}

fn read_working_plan_prefix(
    home: &Path,
    conversation: &str,
    surface: ExecutionSurface,
) -> Option<WorkingPlanSnapshot> {
    if surface == ExecutionSurface::DelegatedVerification {
        return None;
    }
    WorkingPlanStore::new(home)
        .read(conversation)
        .ok()
        .flatten()
        .filter(|plan| !plan.steps.is_empty() || !plan.archived.is_empty())
}

impl NativeConversationRuntime {
    pub fn new(home: impl AsRef<Path>, access: ConversationAccess) -> Self {
        peer_store::ConversationStore::new(home.as_ref()).resume_usage_delivery();
        // The Core session host starts before the first Bot turn. A managed open
        // repeats the check if a previous process tree has not finished exiting.
        if !access.follows_bot()
            && peer_browser::managed::TargetManager::recover_after_restart(home.as_ref()).is_err()
        {
            crate::diagnostics::stderr_line(format_args!("browser_profile_cleanup_incomplete"));
        }
        Self {
            home: home.as_ref().into(),
            live: ExecutionRegistry::default(),
            access,
            capability_overrides: CapabilityOverrides::default(),
            delegated_inputs: None,
            delegated_memory: None,
            delegated_action_gate: None,
            delegated_materials: None,
            delegated_contract: None,
            foreground: None,
            peer_start: None,
            opening: None,
            claimed_turn: None,
            worker_launch: None,
            worker_runtime: None,
            delegated_write_scope: None,
            direct_read_roots: Vec::new(),
            selected_folders: Vec::new(),
            parent_notice: None,
        }
    }
    pub fn with_foreground_session(
        mut self,
        foreground: Option<peer_store::matter::v10::ForegroundSession>,
    ) -> Self {
        self.foreground = foreground;
        self
    }
    pub fn with_capability_overrides(mut self, overrides: CapabilityOverrides) -> Self {
        self.capability_overrides = overrides;
        self
    }
    pub fn with_worker_launch(
        mut self,
        proof: Option<peer_store::matter::v10::WorkerLaunch>,
    ) -> Self {
        self.worker_launch = proof;
        self
    }
    pub fn with_peer_worker_start(
        mut self,
        start: Option<Arc<crate::manifest::WorkerStart>>,
    ) -> Self {
        self.peer_start = start;
        self
    }

    pub fn with_worker_runtime(
        mut self,
        identity: peer_protocol::runtime_harness::RuntimeFrozenIdentity,
        bot: &str,
        matter: Option<&str>,
    ) -> Self {
        self.worker_runtime = Some((identity, bot.into(), matter.map(str::to_owned)));
        self
    }
    pub fn with_delegated_contract(mut self, contract: DelegatedTaskContract) -> Self {
        self.delegated_contract = Some(contract);
        self
    }
    /// The calling supervisor supplies the execution root only after checking
    /// the durable binding and current workspace authorization.
    pub fn with_verified_delivery_scope(
        mut self,
        execution_root: &Path,
        task: &str,
    ) -> Result<Self, HostError> {
        self.delegated_write_scope = Some(crate::providers::WriteScope::open(
            &self.home,
            execution_root,
            task,
        )?);
        Ok(self)
    }

    /// Only the supervisor provisioning the bound worktree commit provider sets this.
    pub fn with_task_repository(mut self, repository: &Path) -> Result<Self, HostError> {
        let scope = self
            .delegated_write_scope
            .as_mut()
            .ok_or(HostError("write_scope_changed"))?;
        scope.task_repository = Some(repository.to_owned());
        Ok(self)
    }

    /// Per-turn, host-verified task checkouts of the same project Bot.
    /// Never create a delegated write scope for a lead.
    pub fn with_selected_folders(mut self, folders: Vec<crate::providers::SelectedFolder>) -> Self {
        self.selected_folders = folders;
        self
    }
    pub fn with_direct_read_roots(mut self, roots: Vec<PathBuf>) -> Self {
        self.direct_read_roots = roots;
        self
    }

    /// Read-only access to the origin project. Writes remain on the execution root.
    pub fn with_verified_read_root(mut self, path: &Path) -> Self {
        if let Some(scope) = self.delegated_write_scope.as_mut() {
            let _ = scope.allow_read_root(path);
        }
        self
    }

    /// Allow read-only commands under `FullLocal` on non-managed Bots to inspect
    /// non-protected external directories. Writes remain on the execution root.
    pub fn with_external_non_protected_reads(mut self, allow: bool) -> Self {
        if let Some(scope) = self.delegated_write_scope.as_mut() {
            scope.set_external_non_protected_reads(allow);
        }
        self
    }

    pub fn with_parent_notice_handler(
        mut self,
        notify: impl Fn(
            &crate::providers::ProviderCall,
            peer_protocol::ParentNoticePayload,
        ) -> Result<peer_protocol::ParentNoticeReceipt, HostError>
        + Send
        + Sync
        + 'static,
    ) -> Self {
        self.parent_notice = Some(Arc::new(notify));
        self
    }

    pub fn with_delegated_memory(
        mut self,
        content: String,
        guard: impl Fn() -> Result<Box<dyn Send>, ModelError> + Send + Sync + 'static,
        delivered: impl Fn() -> Result<(), ModelError> + Send + Sync + 'static,
    ) -> Self {
        self.delegated_memory = Some(DelegatedMemory {
            content,
            guard: Arc::new(guard),
            delivered: Arc::new(delivered),
        });
        self
    }

    pub fn with_delegated_action_gate(
        mut self,
        gate: impl Fn() -> Result<(), HostError> + Send + Sync + 'static,
    ) -> Self {
        let previous = self.delegated_action_gate.take();
        self.delegated_action_gate = Some(Arc::new(move || {
            if let Some(previous) = &previous {
                previous()?;
            }
            gate()
        }));
        self
    }

    /// Read durable work-session input between delegated model requests. The
    /// active conversation owner validates and commits messages to its own history.
    pub fn with_delegated_inputs(
        mut self,
        read: impl Fn(u64) -> Result<Vec<DelegatedInput>, HostError> + Send + Sync + 'static,
    ) -> Self {
        self.delegated_inputs = Some(Arc::new(read));
        self
    }

    /// Admit only attachments already selected from the delegating input. The
    /// resolver is restricted to the owning workspace and runs at wire time.
    pub fn with_delegated_attachments(
        mut self,
        opening_attachments: Vec<Value>,
        resolve_image: impl Fn(&Value) -> Option<String> + Send + Sync + 'static,
    ) -> Self {
        let resolve_file = self
            .delegated_materials
            .as_ref()
            .and_then(|materials| materials.resolve_file.clone());
        self.delegated_materials = Some(DelegatedMaterials {
            opening_attachments,
            resolve_image: Arc::new(resolve_image),
            resolve_file,
        });
        self
    }

    /// Resolve staged `kind == "file"` attachments into verified workspace-local
    /// paths inside `<data_home>/project-runtime/<workspace_id>/attachment-files`.
    pub fn with_delegated_file_resolver(
        mut self,
        resolve_file: impl Fn(&Value) -> Option<String> + Send + Sync + 'static,
    ) -> Self {
        let resolver: crate::canonical_history::WorkspaceFileResolver = Arc::new(resolve_file);
        if let Some(materials) = &mut self.delegated_materials {
            materials.resolve_file = Some(resolver);
        } else {
            self.delegated_materials = Some(DelegatedMaterials {
                opening_attachments: Vec::new(),
                resolve_image: Arc::new(|_| None),
                resolve_file: Some(resolver),
            });
        }
        self
    }

    pub fn update_chat_model(
        &self,
        conversation: &str,
        workspace: &Path,
        selection: &ConversationModelSelection<'_>,
    ) -> Result<(), HostError> {
        let workspace = workspace.to_str().ok_or(HostError("invalid_workspace"))?;
        ConversationStore::new(&self.home).update_chat_model(
            conversation,
            workspace,
            selection,
            &now(),
        )?;
        Ok(())
    }
    pub fn update_ordinary_mode(
        &self,
        conversation: &str,
        workspace: &Path,
        mode: RuntimeMode,
    ) -> Result<(), HostError> {
        if !matches!(
            mode,
            RuntimeMode::Chat | RuntimeMode::Plan | RuntimeMode::Goal
        ) {
            return Err(HostError("runtime_mode_invalid"));
        }
        let workspace =
            std::fs::canonicalize(workspace).map_err(|_| HostError("invalid_workspace"))?;
        let workspace = workspace.to_str().ok_or(HostError("invalid_workspace"))?;
        ConversationStore::new(&self.home).update_ordinary_mode(
            conversation,
            workspace,
            mode.as_str(),
            &now(),
        )?;
        Ok(())
    }
    pub fn update_ordinary_model(
        &self,
        conversation: &str,
        workspace: &Path,
        selection: &ConversationModelSelection<'_>,
    ) -> Result<(), HostError> {
        let workspace =
            std::fs::canonicalize(workspace).map_err(|_| HostError("invalid_workspace"))?;
        let workspace = workspace.to_str().ok_or(HostError("invalid_workspace"))?;
        ConversationStore::new(&self.home).update_ordinary_model(
            conversation,
            workspace,
            selection,
            &now(),
        )?;
        Ok(())
    }
    pub async fn compact_conversation(
        &self,
        options: &CompactOptions<'_>,
        model: &NativeModel,
        external: &CancellationToken,
    ) -> Result<CompactOutcome, HostError> {
        let workspace = options.workspace;
        let conversation_id = options.conversation_id;
        let resume_from = options.resume_from;
        let provider_id = options.provider_id;
        let mode = options.mode;
        let effort = options.effort;
        if external.is_cancelled() {
            return Err(HostError("CANCELLED"));
        }
        if !matches!(
            mode,
            RuntimeMode::Chat | RuntimeMode::Plan | RuntimeMode::Goal
        ) {
            return Err(HostError("runtime_mode_invalid"));
        }
        if resume_from.is_some_and(|run| {
            run.identity.conversation_id != conversation_id || !run.permits_new_run()
        }) {
            return Err(HostError("conversation_execution_busy"));
        }
        let workspace =
            std::fs::canonicalize(workspace).map_err(|_| HostError("invalid_workspace"))?;
        if !workspace.is_dir() || workspace.to_str().is_none() {
            return Err(HostError("invalid_workspace"));
        }
        let at = now();
        let hooks = Arc::new(peer_store::HookConfig::observe(&self.home, &workspace)?);
        let skills = Arc::new(peer_store::SkillCatalog::observe(&self.home, &workspace)?);
        let instructions = if options.desktop_host {
            ProjectInstructions::observe_desktop_host(&workspace, &self.home, None, external)
        } else {
            ProjectInstructions::observe_host(&workspace, &self.home, external)
        }
        .map_err(HostError)?;
        let inventory = McpRegistryStore::new(&self.home).read()?;
        let store = ConversationStore::new(&self.home);
        let meta = store
            .read_metadata(conversation_id)?
            .metadata
            .ok_or(HostError("conversation_unavailable"))?;
        if options.desktop_host {
            if let Some(bound_ws) = meta["workspacePath"].as_str().filter(|s| !s.is_empty()) {
                let bound_canon = std::fs::canonicalize(bound_ws).ok();
                if bound_ws != workspace.to_str().unwrap_or("")
                    && bound_canon.as_deref() != Some(workspace.as_path())
                {
                    return Err(HostError("conversation_scope_changed"));
                }
            }
            if meta["mode"].as_str().is_some_and(|m| m != mode.as_str()) {
                return Err(HostError("conversation_scope_changed"));
            }
        } else if meta["workspacePath"].as_str() != workspace.to_str()
            || meta["mode"] != mode.as_str()
        {
            return Err(HostError("conversation_scope_changed"));
        }
        if meta
            .get("role")
            .is_some_and(|v| !v.is_null() && v != "chat")
            || meta
                .get("parentConversationId")
                .is_some_and(|v| !v.is_null())
        {
            return Err(HostError("out_of_scope"));
        }
        if store
            .read_conversation_execution(conversation_id)?
            .is_some_and(|r| !r.permits_new_run())
        {
            return Err(HostError("conversation_execution_busy"));
        }
        let context_binding = binding(&meta)?;
        let stream = format!("stream-{}", uuid::Uuid::new_v4());
        let owner = crate::recorder::local_recorder(
            &format!("native-compaction-{}", uuid::Uuid::new_v4()),
            &at,
        )
        .await
        .ok_or(HostError("native_recorder_unavailable"))?;
        if external.is_cancelled() {
            return Err(HostError("CANCELLED"));
        }
        let attribution = json!({"id":stream,"streamId":stream,"at":at,"modelProviderId":format!("{provider_id}::{}",model.model_id()),"model":model.model_id(),"providerName":model.provider(),"role":"chat"});
        let identity = ConversationExecutionIdentity {
            conversation_id: conversation_id.to_owned(),
            stream_id: stream.clone(),
        };
        let credentials = crate::mcp_oauth::CredentialEpoch::open_conversation(
            &self.home,
            &identity,
            &inventory.source_revision,
        )
        .map_err(HostError)?;
        let mut providers = ProviderRegistry::with_extensions(
            &inventory,
            &json!({"recorder":owner}),
            &self.home,
            credentials.clone(),
            skills.clone(),
            crate::providers::ShellHostMode::Conversation,
        )?;
        if self.access.follows_bot() {
            providers.add_bot_providers();
        }
        let projection = providers.project_for_mode(mode, None)?;
        let pipeline = if meta["modelProviderId"].is_string() && meta["model"].is_string() {
            ContextPipeline::open_bound(&self.home, conversation_id, provider_id, model)?
        } else {
            ContextPipeline::open(&self.home, conversation_id, provider_id, model)?
        };
        let initial = store.read_execution_history(conversation_id)?;
        let attempt = self
            .live
            .begin(&identity)
            .map_err(|_| HostError("native_execution_owner_unavailable"))?;
        let intent = NewConversationExecution {
            stream_id: &stream,
            engine: "peer-native",
            owner: &owner,
            attribution: &attribution,
            selected_model: None,
            at: &at,
        };
        let claimed = match resume_from {
            Some(stopped) => {
                store.claim_resumed_conversation_execution(&initial, &intent, stopped, None)
            }
            None => store.claim_conversation_execution(&initial, &intent, None),
        };
        let (run, publication) = match claimed {
            Ok(claimed) => claimed,
            Err(error) => {
                let _ = self.live.close_admission(&identity);
                attempt.finish();
                let _ = self.live.forget_ended(&identity);
                let original = error.error();
                if let Some(cleanup) = error.into_cleanup() {
                    cleanup.close_unstarted(&store, &now())?;
                }
                return Err(original.into());
            }
        };
        let owned = attempt.cancellation();
        let mut expected = initial;
        publication.advance_execution(&mut expected)?;
        struct CompactionDenyPermission;
        impl PermissionInput for CompactionDenyPermission {
            fn decide<'a>(
                &'a mut self,
                _prompt: Value,
                _cancel: &'a CancellationToken,
            ) -> std::pin::Pin<Box<dyn std::future::Future<Output = LocalPermissionDecision> + 'a>>
            {
                Box::pin(async { LocalPermissionDecision::Deny })
            }
        }
        let mut deny_permission = CompactionDenyPermission;
        let mut host = Host {
            home: self.home.clone(),
            store: ConversationStore::new(&self.home),
            run,
            identity,
            workspace,
            mode,
            effort: effort.into(),
            model: Some(model),
            permission: Some(&mut deny_permission),
            output: None,
            access: self.access.clone(),
            live: self.live.clone(),
            attempt: Some(attempt),
            owned: owned.clone(),
            external: external.clone(),
            expected,
            binding: context_binding,
            instructions,
            servers: inventory.host_context_servers(),
            registry: inventory.source_revision,
            skills,
            hooks,
            credentials,
            providers,
            projection,
            allowlist: None,
            pipeline: Some(pipeline),
            usage: RuntimeUsageAccounting::default(),
            system: None,
            turns: 0,
            request_admitted: false,
            retry_preview_blocked: false,
            retry_preview_dirty: false,
            background_shells: BTreeMap::new(),
            completed_shells: BTreeMap::new(),
            foreground_authority: None,
            cognition_source: None,
            interactive_user_input: false,
            surface: ExecutionSurface::Observed,
            delegated_contract: None,
            working_plan_prefix: None,
            completion_guard_used: false,
            pending_guard_input: None,
            delegated_inputs: None,
            delegated_memory: None,
            delegated_action_gate: None,
            delegated_input_seq: 0,
            workspace_image_resolver: None,
            workspace_file_resolver: None,
            worker: None,
            explorer_requests: BTreeSet::new(),
            runner: None,
            prepared_assistant: None,
            goal_hooks: None,
            runtime_reminders: Vec::new(),
            context_attachments: Vec::new(),
            context_extensions: Vec::new(),
            automation_policy: None,
            claims: Default::default(),
            browser_dialog: None,
            direct_result: None,
            browser_dispatch: false,
            project_lease: None,
            direct_call_id: None,
            direct_admitted_at: None,
            direct_writes_closed: false,
            direct_reissue: None,
            direct_remote: false,
            direct_global: false,
            file_instruction: None,
            direct_background: false,
        };
        let result = async {
            host.source_current()?;
            let history = host.store.read_execution_history(conversation_id)?;
            if history.history.excluded_from_message_id.is_some() {
                return Err(HostError("native_execution_recovery_required"));
            }
            let projected = crate::canonical_history::project_history(&history.history.messages)
                .map_err(HostError)?;
            let mut usage = std::mem::take(&mut host.usage);
            let mut pipeline = host
                .pipeline
                .take()
                .ok_or(HostError("native_pipeline_unavailable"))?;
            let home = host.home.clone();
            let tools = json!([]);
            let req = CognitionRequest {
                home: &home,
                model,
                tools: &tools,
                owned: &owned,
                external,
            };
            let res = pipeline
                .compact(&mut host, &req, &mut usage, &history, &projected)
                .await;
            host.pipeline = Some(pipeline);
            host.usage = usage;
            let (method, original_message_count) = res?;
            Ok(CompactOutcome {
                method,
                original_message_count,
            })
        }
        .await;
        let cleanup = host.finish().await;
        let outcome = result?;
        cleanup?;
        Ok(outcome)
    }
    pub async fn execute(
        &self,
        options: &ConversationOptions<'_>,
        model: &NativeModel,
        permission: &mut dyn PermissionInput,
        external: &CancellationToken,
    ) -> Result<ConversationOutcome, HostError> {
        self.execute_owned(
            options,
            model,
            permission,
            None,
            external,
            ExecutionSurface::Headless,
            Vec::new(),
            Vec::new(),
            None,
        )
        .await
    }
    /// A delegated worker may hand an in-scope technical question to its parent.
    pub async fn execute_delegated(
        &self,
        options: &ConversationOptions<'_>,
        model: &NativeModel,
        permission: &mut dyn PermissionInput,
        external: &CancellationToken,
    ) -> Result<ConversationOutcome, HostError> {
        self.execute_owned(
            options,
            model,
            permission,
            None,
            external,
            ExecutionSurface::DelegatedWork,
            Vec::new(),
            Vec::new(),
            None,
        )
        .await
    }

    /// Run a delegated worker with host-mounted extra capability providers and
    /// trusted context extensions (e.g. OpenUI interactive results catalog/provider).
    #[allow(clippy::too_many_arguments)]
    pub async fn execute_delegated_with_extensions<'a>(
        &self,
        options: &ConversationOptions<'_>,
        model: &'a NativeModel,
        permission: &'a mut dyn PermissionInput,
        output: Option<&'a mut dyn ConversationOutput>,
        external: &CancellationToken,
        extra_providers: Vec<Box<dyn crate::providers::CapabilityProvider>>,
        context_extensions: Vec<Value>,
    ) -> Result<ConversationOutcome, HostError> {
        self.execute_owned(
            options,
            model,
            permission,
            output,
            external,
            ExecutionSurface::DelegatedWork,
            extra_providers,
            context_extensions,
            None,
        )
        .await
    }

    /// Run a delegated verifier with hard tool budgets and terminal permission denial.
    pub async fn execute_verification(
        &self,
        options: &ConversationOptions<'_>,
        model: &NativeModel,
        permission: &mut dyn PermissionInput,
        external: &CancellationToken,
    ) -> Result<ConversationOutcome, HostError> {
        self.execute_owned(
            options,
            model,
            permission,
            None,
            external,
            ExecutionSurface::DelegatedVerification,
            Vec::new(),
            Vec::new(),
            None,
        )
        .await
    }

    /// Run a delegated verifier with host-mounted read-only extra capability providers
    /// and trusted context extensions (e.g. `inspect_interactive_result`).
    pub async fn execute_verification_with_extensions(
        &self,
        options: &ConversationOptions<'_>,
        model: &NativeModel,
        permission: &mut dyn PermissionInput,
        external: &CancellationToken,
        extra_providers: Vec<Box<dyn crate::providers::CapabilityProvider>>,
        context_extensions: Vec<Value>,
    ) -> Result<ConversationOutcome, HostError> {
        self.execute_owned(
            options,
            model,
            permission,
            None,
            external,
            ExecutionSurface::DelegatedVerification,
            extra_providers,
            context_extensions,
            None,
        )
        .await
    }

    pub async fn execute_observed<'a>(
        &self,
        options: &ConversationOptions<'_>,
        model: &'a NativeModel,
        permission: &'a mut dyn PermissionInput,
        output: Option<&'a mut dyn ConversationOutput>,
        external: &CancellationToken,
    ) -> Result<ConversationOutcome, HostError> {
        self.execute_owned(
            options,
            model,
            permission,
            output,
            external,
            ExecutionSurface::Observed,
            Vec::new(),
            Vec::new(),
            None,
        )
        .await
    }
    pub async fn execute_interactive<'a>(
        &self,
        options: &ConversationOptions<'_>,
        model: &'a NativeModel,
        permission: &'a mut dyn PermissionInput,
        output: Option<&'a mut dyn ConversationOutput>,
        external: &CancellationToken,
    ) -> Result<ConversationOutcome, HostError> {
        self.execute_owned(
            options,
            model,
            permission,
            output,
            external,
            ExecutionSurface::Interactive,
            Vec::new(),
            Vec::new(),
            None,
        )
        .await
    }
    #[allow(clippy::too_many_arguments)]
    pub async fn execute_leased_worker<'a>(
        &self,
        options: &ConversationOptions<'_>,
        model: &'a NativeModel,
        permission: &'a mut dyn PermissionInput,
        output: Option<&'a mut dyn ConversationOutput>,
        cancel: &CancellationToken,
        extra_providers: Vec<Box<dyn crate::providers::CapabilityProvider>>,
        context_extensions: Vec<Value>,
        holds_lease: &'a (dyn Fn() -> bool + Send + Sync),
    ) -> Result<ConversationOutcome, HostError> {
        self.execute_owned(
            options,
            model,
            permission,
            output,
            cancel,
            ExecutionSurface::DelegatedWork,
            extra_providers,
            context_extensions,
            Some(holds_lease),
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    async fn execute_owned<'a>(
        &self,
        options: &ConversationOptions<'_>,
        model: &'a NativeModel,
        permission: &'a mut dyn PermissionInput,
        output: Option<&'a mut dyn ConversationOutput>,
        external: &CancellationToken,
        surface: ExecutionSurface,
        mut extra_providers: Vec<Box<dyn crate::providers::CapabilityProvider>>,
        context_extensions: Vec<Value>,
        project_lease: Option<&'a (dyn Fn() -> bool + Send + Sync)>,
    ) -> Result<ConversationOutcome, HostError> {
        let headless = matches!(surface, ExecutionSurface::Headless);
        let delegated = matches!(surface, ExecutionSurface::DelegatedWork);
        let delegated_verification = matches!(surface, ExecutionSurface::DelegatedVerification);
        if delegated_verification && options.allowlist.is_none() {
            return Err(HostError("verifier_allowlist_required"));
        }
        let interactive_user_input = matches!(surface, ExecutionSurface::Interactive);
        if external.is_cancelled() {
            return Err(HostError("CANCELLED"));
        }
        let opening = self.peer_start.is_some();
        if opening
            && (!delegated
                || self.opening.is_none()
                || options.conversation_id.is_none()
                || !self.matches_opening_predecessor(options)
                || !options.prompt.is_empty()
                || !options.image_paths.is_empty()
                || self
                    .delegated_materials
                    .as_ref()
                    .is_some_and(|m| !m.opening_attachments.is_empty()))
        {
            return Err(HostError("worker_delivery_unconfirmed"));
        }
        if (!opening
            && peer_protocol::javascript_trim(options.prompt).is_empty()
            && options.image_paths.is_empty())
            || options.prompt.len() > 1024 * 1024
            || options.max_turns == Some(0)
            || options.resume_from.is_some_and(|run| {
                options.conversation_id != Some(run.identity.conversation_id.as_str())
                    || !run.permits_new_run()
            })
        {
            return Err(HostError("invalid_conversation_input"));
        }
        if !matches!(
            options.mode,
            RuntimeMode::Chat | RuntimeMode::Plan | RuntimeMode::Goal
        ) {
            return Err(HostError("runtime_mode_invalid"));
        }
        let workspace =
            std::fs::canonicalize(options.workspace).map_err(|_| HostError("invalid_workspace"))?;
        if !workspace.is_dir() || workspace.to_str().is_none() {
            return Err(HostError("invalid_workspace"));
        }
        let scope = self.delegated_write_scope.as_ref().filter(|_| delegated);
        if let Some(scope) = scope {
            scope.check_workspace(&workspace)?;
        }
        let at = now();
        let mut user_message = user_input::message(
            &workspace,
            options.prompt,
            options.image_paths,
            &at,
            external,
        )
        .await?;
        let delegated_materials = self.delegated_materials.as_ref().filter(|_| delegated);
        if delegated {
            user_message["senderRole"] = json!("parent_bot");
            user_message["senderKind"] = json!(if options.resume_from.is_none() {
                "task_brief"
            } else {
                "parent_steer"
            });
        }
        if self.claimed_turn.is_some() {
            user_message["senderRole"] = json!("user");
            user_message["senderKind"] = json!("user_direct_followup");
        }
        if options.resume_from.is_none()
            && let Some(materials) = delegated_materials
            && !materials.opening_attachments.is_empty()
        {
            user_message["attachments"] = json!(materials.opening_attachments);
        }
        if !options.image_paths.is_empty() {
            let projected =
                crate::canonical_history::project_history(std::slice::from_ref(&user_message))
                    .map_err(HostError)?;
            model
                .validate_saved_media(&projected)
                .map_err(|e| HostError(e.code))?;
        }
        if external.is_cancelled() {
            return Err(HostError("CANCELLED"));
        }
        let hooks = Arc::new(peer_store::HookConfig::observe(&self.home, &workspace)?);
        if scope.is_some()
            && [
                peer_store::HookPhase::PreToolUse,
                peer_store::HookPhase::PostToolUse,
            ]
            .into_iter()
            .any(|phase| !hooks.rules(phase).is_empty())
        {
            return Err(HostError("unconfined_hooks_require_separate_authority"));
        }
        let skills = Arc::new(peer_store::SkillCatalog::observe_with_overrides(
            &self.home,
            &workspace,
            &self.capability_overrides.enabled_skill_ids,
            &self.capability_overrides.disabled_skill_ids,
        )?);
        // Delegated hosts only consume prompt settings and enforce their own
        // capability allowlist. Desktop metadata such as managedRoot is inert here.
        let instructions = if delegated || delegated_verification {
            ProjectInstructions::observe_desktop_host(&workspace, &self.home, None, external)
        } else {
            ProjectInstructions::observe_host(&workspace, &self.home, external)
        }
        .map_err(HostError)?;
        let inventory = McpRegistryStore::new(&self.home).read_with_overrides(
            &self.capability_overrides.enabled_mcp_ids,
            &self.capability_overrides.disabled_mcp_ids,
        )?;
        let stream = format!("stream-{}", uuid::Uuid::new_v4());
        let owner = crate::recorder::local_recorder(
            &format!("native-conversation-{}", uuid::Uuid::new_v4()),
            &at,
        )
        .await
        .ok_or(HostError("native_recorder_unavailable"))?;
        if external.is_cancelled() {
            return Err(HostError("CANCELLED"));
        }
        let store = ConversationStore::new(&self.home);
        let selected = options
            .persist_model_selection
            .then_some(ConversationModelSelection {
                provider_id: options.provider_id,
                model: model.model_id(),
                effort: options.effort,
            });
        let conversation = match options.conversation_id {
            Some(id) => id.to_owned(),
            None => store.create_with_model(
                &NewConversation {
                    title: &if options.prompt.trim().is_empty() {
                        "Image attachment".into()
                    } else {
                        options.prompt.chars().take(80).collect::<String>()
                    },
                    workspace_path: workspace.to_str(),
                    mode: options.mode.as_str(),
                    created_at: &at,
                },
                selected.as_ref(),
                None,
            )?["id"]
                .as_str()
                .ok_or(HostError("conversation_invalid"))?
                .into(),
        };
        let meta = store
            .read_metadata(&conversation)?
            .metadata
            .ok_or(HostError("conversation_unavailable"))?;
        if meta["workspacePath"].as_str() != workspace.to_str()
            || meta["mode"] != options.mode.as_str()
        {
            return Err(HostError("conversation_scope_changed"));
        }
        if meta
            .get("role")
            .is_some_and(|v| !v.is_null() && v != "chat")
            || meta
                .get("parentConversationId")
                .is_some_and(|v| !v.is_null())
        {
            return Err(HostError("out_of_scope"));
        }
        if let Some(previous) = store.read_conversation_execution(&conversation)? {
            if !previous.permits_new_run() {
                return Err(HostError("conversation_execution_busy"));
            }
            if delegated {
                resource_claims::reconcile_stopped_claims(&self.home, &conversation)?;
            }
        }
        if selected
            .as_ref()
            .is_some_and(|selection| !selection.matches(&meta))
        {
            return Err(HostError("conversation_model_selection_changed"));
        }
        let context_binding = binding(&meta)?;
        let mut attribution = json!({"id":stream,"streamId":stream,"at":at,"modelProviderId":format!("{}::{}",options.provider_id,model.model_id()),"model":model.model_id(),"providerName":model.provider(),"role":"chat"});
        if let Some((runtime, bot, matter)) = self.worker_runtime.as_ref().filter(|_| delegated) {
            runtime.attribute(&mut attribution, bot, matter.as_deref());
            user_message["runtimeIdentity"] = json!(runtime);
        }
        let identity = ConversationExecutionIdentity {
            conversation_id: conversation.clone(),
            stream_id: stream.clone(),
        };
        let credentials = crate::mcp_oauth::CredentialEpoch::open_conversation(
            &self.home,
            &identity,
            &inventory.source_revision,
        )
        .map_err(HostError)?;
        let mut providers = ProviderRegistry::with_extensions(
            &inventory,
            &json!({"recorder":owner}),
            &self.home,
            credentials.clone(),
            skills.clone(),
            if delegated
                && self
                    .delegated_contract
                    .as_ref()
                    .is_some_and(|contract| contract.read_only)
            {
                crate::providers::ShellHostMode::ReadOnlyConversation
            } else {
                crate::providers::ShellHostMode::Conversation
            },
        )?;
        if self.access.follows_bot() {
            providers.add_bot_providers();
        }
        let att_root = self
            .access
            .bot_workspace_id()
            .and_then(|ws| crate::providers::canonical_attachment_files_root(&self.home, &ws));
        if let Some(scope) = scope {
            let mut confined = scope.clone();
            if let Some(root) = att_root.as_deref().filter(|root| root.is_dir()) {
                let _ = confined.allow_read_root(root);
            }
            providers.confine_writes(confined);
        }
        providers.add_ordinary_tools(options.mode, interactive_user_input);
        if matches!(options.mode, RuntimeMode::Chat | RuntimeMode::Goal)
            && surface != ExecutionSurface::DelegatedVerification
        {
            let epoch = if surface == ExecutionSurface::DelegatedWork {
                self.delegated_contract
                    .as_ref()
                    .map_or(0, |contract| contract.follow_up_epoch)
            } else {
                0
            };
            providers.add_working_plan_tool(epoch);
        }
        for extra in extra_providers.drain(..) {
            providers.register(extra);
        }
        if delegated {
            providers.add_image_reader();
        } else {
            providers.mount_folders(&self.selected_folders);
        }
        if delegated
            && let Some(root) = self
                .delegated_contract
                .as_ref()
                .and_then(|contract| contract.matter_id.as_deref())
                .and_then(|id| crate::providers::canonical_matter_root(&self.home, id))
        {
            providers.mount_matter_reads(root);
        }
        if let Some(root) = att_root {
            providers.mount_attachment_reads(root);
        }
        let mut delegated_allowlist = None;
        if delegated {
            let mut allowlist = options
                .allowlist
                .ok_or(HostError("delegated_allowlist_required"))?
                .to_vec();
            if !allowlist.is_empty()
                && self.access.follows_bot()
                && self.delegated_contract.is_some()
            {
                let notice = self.parent_notice.clone();
                if notice.is_some() {
                    allowlist
                        .push(crate::providers::interaction::PARENT_NOTICE_CAPABILITY.to_owned());
                }
                providers.register(Box::new(
                    crate::providers::interaction::ParentInputProvider {
                        notice,
                        worker_conversation: conversation.to_string(),
                        matter_id: self
                            .delegated_contract
                            .as_ref()
                            .and_then(|contract| contract.matter_id.clone()),
                    },
                ));
                allowlist
                    .push(crate::providers::interaction::PARENT_QUESTION_CAPABILITY.to_owned());
            }
            delegated_allowlist = Some(allowlist);
        }
        let projection = providers.project_for_mode(
            options.mode,
            delegated_allowlist.as_deref().or(options.allowlist),
        )?;
        let pipeline = if selected.is_some() {
            ContextPipeline::open_bound(&self.home, &conversation, options.provider_id, model)?
        } else {
            ContextPipeline::open(&self.home, &conversation, options.provider_id, model)?
        };
        let initial = store.read_execution_history(&conversation)?;
        let (delegated_input_seq, source) = store.fold_committed(
            &conversation,
            || 0u64,
            |latest, row, _| {
                if row["role"] == "user"
                    && self.delegated_contract.as_ref().is_none_or(|contract| {
                        row["followUpEpoch"].as_u64().unwrap_or(0) == contract.follow_up_epoch
                    })
                    && let Some(seq) = row["steerSeq"].as_u64()
                {
                    *latest = (*latest).max(seq);
                }
                Ok(())
            },
        )?;
        if !source.same_execution_source(&initial) {
            return Err(HostError("CONTEXT_SNAPSHOT_CHANGED"));
        }
        let identity = ConversationExecutionIdentity {
            conversation_id: conversation.clone(),
            stream_id: stream.clone(),
        };
        let attempt = self
            .live
            .begin(&identity)
            .map_err(|_| HostError("native_execution_owner_unavailable"))?;
        let intent = NewConversationExecution {
            stream_id: &stream,
            engine: "peer-native",
            owner: &owner,
            attribution: &attribution,
            selected_model: selected.as_ref(),
            at: &at,
        };
        let claimed = match options.resume_from {
            Some(stopped) => {
                store.claim_resumed_conversation_execution(&initial, &intent, stopped, None)
            }
            None => store.claim_conversation_execution(&initial, &intent, None),
        };
        let (run, publication) = match claimed {
            Ok(claimed) => claimed,
            Err(error) => {
                let _ = self.live.close_admission(&identity);
                attempt.finish();
                let _ = self.live.forget_ended(&identity);
                let original = error.error();
                if let Some(cleanup) = error.into_cleanup() {
                    cleanup.close_unstarted(&store, &now())?;
                    return Ok(ConversationOutcome {
                        model_error: None,
                        failure_detail: None,
                        exhausted_after_input_rejection: false,
                        session_id: conversation,
                        content: String::new(),
                        turns: 0,
                        usage: RuntimeUsageAccounting::default().snapshot(),
                        lifetime_usage: None,
                        error: Some(original.code()),
                        goal: None,
                        context_accounting: None,
                        stop_reason: None,
                        parent_question: None,
                    });
                }
                return Err(original.into());
            }
        };
        let owned = attempt.cancellation();
        let mut expected = initial;
        publication.advance_execution(&mut expected)?;
        let mut host = Host {
            home: self.home.clone(),
            store,
            run,
            identity,
            workspace,
            mode: options.mode,
            effort: options.effort.into(),
            model: Some(model),
            permission: Some(permission),
            output,
            access: self.access.clone(),
            live: self.live.clone(),
            attempt: Some(attempt),
            owned: owned.clone(),
            external: external.clone(),
            expected,
            binding: context_binding,
            instructions,
            servers: inventory.host_context_servers(),
            registry: inventory.source_revision,
            skills,
            hooks,
            credentials,
            providers,
            projection,
            allowlist: options.allowlist.map(<[String]>::to_vec),
            pipeline: Some(pipeline),
            usage: RuntimeUsageAccounting::default(),
            system: None,
            turns: 0,
            request_admitted: false,
            retry_preview_blocked: false,
            retry_preview_dirty: false,
            background_shells: BTreeMap::new(),
            completed_shells: BTreeMap::new(),
            foreground_authority: None,
            cognition_source: None,
            interactive_user_input,
            surface,
            delegated_contract: match surface {
                ExecutionSurface::DelegatedWork | ExecutionSurface::DelegatedVerification => {
                    self.delegated_contract.clone()
                }
                _ => None,
            },
            working_plan_prefix: read_working_plan_prefix(&self.home, &conversation, surface),
            completion_guard_used: false,
            pending_guard_input: None,
            delegated_memory: self.delegated_memory.clone().filter(|_| delegated),
            delegated_action_gate: self.delegated_action_gate.clone().filter(|_| delegated),
            delegated_inputs: if delegated {
                self.delegated_inputs.clone().map(|read| BoundInputs {
                    read,
                    opening: self.peer_start.clone().filter(|_| opening),
                })
            } else {
                None
            },
            delegated_input_seq,
            workspace_image_resolver: delegated_materials
                .map(|materials| Arc::clone(&materials.resolve_image)),
            workspace_file_resolver: delegated_materials
                .and_then(|materials| materials.resolve_file.clone()),
            worker: None,
            explorer_requests: BTreeSet::new(),
            runner: None,
            prepared_assistant: None,
            goal_hooks: None,
            runtime_reminders: Vec::new(),
            context_attachments: Vec::new(),
            context_extensions,
            automation_policy: None,
            claims: Default::default(),
            browser_dialog: None,
            direct_result: None,
            browser_dispatch: false,
            project_lease,
            direct_call_id: None,
            direct_admitted_at: None,
            direct_writes_closed: false,
            direct_reissue: None,
            direct_remote: false,
            direct_global: false,
            file_instruction: None,
            direct_background: false,
        };
        let mut runner_stop = None;
        let result = async {
            host.reserve_worker_checkout()?;
            host.admit_worker_checkout()?;
            #[cfg(feature = "test-fixtures")]
            if opening
                && host
                    .delegated_contract
                    .as_ref()
                    .is_some_and(|c| c.matter_id.is_none())
            {
                execution_fixture::at(
                    "before_standalone_bind",
                    &host.identity.conversation_id,
                    "",
                )?;
            }
            self.bind_peer_receiver(&host, options, model)?;
            if opening {
                user_message["content"] = Value::Null;
                self.receive_peer_opening(&mut host, &mut user_message)?;
            } else {
                host.append(&user_message)?;
            }
            drop(user_message);
            host.publish(ConversationEvent::Started {
                conversation_id: &conversation,
            })
            .await?;
            use crate::harness::{HarnessRuntime, RuntimeCatalog};
            let identity = self
                .worker_runtime
                .as_ref()
                .filter(|_| delegated)
                .map(|(f, _, _)| f);
            let result = RuntimeCatalog::native_driver(identity)
                .map_err(crate::capability::CapabilityError)?
                .drive(crate::turn_loop::run(
                    &mut host,
                    options.max_turns,
                    &owned,
                    external,
                ))
                .await?;
            #[cfg(feature = "test-fixtures")]
            execution_fixture::at("loop_finished", &host.identity.conversation_id, "")?;
            if result.stop == crate::turn_loop::LoopStop::Replied {
                host.drive_requested_explorers().await?;
            }
            if headless
                && !matches!(
                    result.stop,
                    crate::turn_loop::LoopStop::UserInputUnavailable
                        | crate::turn_loop::LoopStop::RequestedUserInput
                )
            {
                runner_stop = host.drive_new_goal(options.max_turns).await?;
            }
            Ok::<_, TurnError>(result)
        }
        .await;
        let cleanup = host.finish().await;
        let goal = if cleanup.is_ok() {
            match runner_stop {
                Some(RunnerOutcome::Stop(stop)) => host.settle_runner(stop),
                Some(RunnerOutcome::Waiting(report)) => Ok(Some(report)),
                None => host.settle_runner(RunnerStop::Blocked(
                    result
                        .as_ref()
                        .err()
                        .map_or("goal_runner_interrupted", TurnError::code),
                )),
            }
        } else {
            Ok(None)
        };
        let error = cleanup
            .as_ref()
            .err()
            .copied()
            .or_else(|| result.as_ref().err().map(|error| HostError(error.code())))
            .or_else(|| goal.as_ref().err().copied())
            .or_else(|| {
                result
                    .as_ref()
                    .ok()
                    .filter(|r| r.stop == crate::turn_loop::LoopStop::MaxTurns)
                    .map(|_| HostError("agent_loop_exhausted"))
            });
        let content = result
            .as_ref()
            .map(|r| r.content.clone())
            .unwrap_or_default();
        let stop_reason = result.as_ref().ok().map(|r| r.stop.as_str());
        let error_code = error.map(|e| e.0);
        let exhausted_input_detail = (error_code == Some("agent_loop_exhausted"))
            .then(|| result.as_ref().ok()?.exhausted_input_detail())
            .flatten();
        let exhausted_after_input_rejection = exhausted_input_detail.is_some();
        let failure_detail = result
            .as_ref()
            .err()
            .filter(|err| cleanup.is_err() || Some(err.code()) == error_code)
            .and_then(TurnError::failure_detail)
            .or(exhausted_input_detail)
            .or_else(|| {
                error
                    .and_then(HostError::failure_message)
                    .map(str::to_owned)
            });
        let failure_detail = finish_diagnostic(
            result.as_ref().err().map(TurnError::code),
            cleanup.as_ref().err(),
            failure_detail,
        );
        let (parent_question, model_error) = match result {
            Ok(out) => (
                match out.stop {
                    crate::turn_loop::LoopStop::RequestedParentInput { call_id, payload }
                        if error.is_none() =>
                    {
                        Some(ParentAgentQuestion {
                            call_id,
                            question: payload.question.clone(),
                            payload,
                        })
                    }
                    _ => None,
                },
                None,
            ),
            Err(error) => (
                None,
                error
                    .into_inference()
                    .filter(|model| Some(model.code) == error_code),
            ),
        };
        Ok(ConversationOutcome {
            session_id: conversation,
            content,
            turns: host.turns,
            usage: host.usage.snapshot(),
            lifetime_usage: cleanup.ok().flatten(),
            error: error_code,
            failure_detail,
            exhausted_after_input_rejection,
            model_error,
            goal: goal.ok().flatten().filter(|_| error.is_none()),
            context_accounting: None,
            stop_reason,
            parent_question,
        })
    }

    /// Execute an interactive ordinary conversation turn (`chat`, `plan`, or `goal`) bound to an existing
    /// caller-prepared user + placeholder assistant message (`assistant_message_id`) and explicit
    /// `stream_id`. All tool, permission, context, and usage invariants stay owned by `Host`.
    pub async fn execute_prepared_interactive<'a>(
        &self,
        mut options: PreparedConversationOptions<'_>,
        model: &'a NativeModel,
        permission: &'a mut dyn PermissionInput,
        output: Option<&'a mut dyn ConversationOutput>,
        external: &CancellationToken,
    ) -> Result<ConversationOutcome, HostError> {
        if external.is_cancelled() {
            return Err(HostError("CANCELLED"));
        }
        if !matches!(
            options.mode,
            RuntimeMode::Chat | RuntimeMode::Plan | RuntimeMode::Goal
        ) {
            return Err(HostError("runtime_mode_invalid"));
        }
        if options.conversation_id.is_empty()
            || options.stream_id.is_empty()
            || options.assistant_message_id.is_empty()
            || options.max_turns == Some(0)
        {
            return Err(HostError("invalid_conversation_input"));
        }
        let workspace =
            std::fs::canonicalize(options.workspace).map_err(|_| HostError("invalid_workspace"))?;
        let workspace_str = workspace.to_str().ok_or(HostError("invalid_workspace"))?;
        if !workspace.is_dir() {
            return Err(HostError("invalid_workspace"));
        }
        let at = now();
        let hooks = Arc::new(peer_store::HookConfig::observe(&self.home, &workspace)?);
        let skills = Arc::new(peer_store::SkillCatalog::observe(&self.home, &workspace)?);
        let instructions = ProjectInstructions::observe_desktop_host(
            &workspace,
            &self.home,
            options.config_instructions,
            external,
        )
        .map_err(HostError)?;
        let inventory = McpRegistryStore::new(&self.home).read()?;
        let stream = options.stream_id.to_owned();
        let owner = crate::recorder::local_recorder(
            &format!("native-conversation-{}", uuid::Uuid::new_v4()),
            &at,
        )
        .await
        .ok_or(HostError("native_recorder_unavailable"))?;
        if external.is_cancelled() {
            return Err(HostError("CANCELLED"));
        }
        let store = ConversationStore::new(&self.home);
        let conversation = options.conversation_id.to_owned();
        let mut meta = store
            .read_metadata(&conversation)?
            .metadata
            .ok_or(HostError("conversation_unavailable"))?;
        if let Some(bound_ws) = meta["workspacePath"].as_str().filter(|s| !s.is_empty()) {
            let bound_canon = std::fs::canonicalize(bound_ws).ok();
            if bound_ws != workspace_str && bound_canon.as_deref() != Some(workspace.as_path()) {
                return Err(HostError("conversation_scope_changed"));
            }
        }
        if meta["mode"]
            .as_str()
            .is_some_and(|m| m != options.mode.as_str())
        {
            return Err(HostError("conversation_scope_changed"));
        }
        if meta
            .get("role")
            .is_some_and(|v| !v.is_null() && v != "chat")
            || meta
                .get("parentConversationId")
                .is_some_and(|v| !v.is_null())
        {
            return Err(HostError("out_of_scope"));
        }
        if store
            .read_conversation_execution(&conversation)?
            .is_some_and(|r| !r.permits_new_run())
        {
            return Err(HostError("conversation_execution_busy"));
        }
        let rebind_unbound_provider = meta["model"].as_str().is_none_or(str::is_empty)
            && meta["modelProviderId"]
                .as_str()
                .is_some_and(|provider| !provider.is_empty() && provider != options.provider_id);
        let persisted_effort = (!options.persist_model_selection)
            .then(|| meta["effort"].as_str().map(str::to_owned))
            .flatten();
        let effective_effort = persisted_effort.as_deref().unwrap_or(options.effort);
        let selection = ConversationModelSelection {
            provider_id: options.provider_id,
            model: model.model_id(),
            effort: effective_effort,
        };
        if (options.persist_model_selection || rebind_unbound_provider)
            && !selection.matches(&meta)
            && matches!(meta["mode"].as_str(), Some("chat" | "plan" | "goal"))
            && let Some(meta_ws) = meta["workspacePath"].as_str().filter(|s| !s.is_empty())
        {
            store.update_ordinary_model(&conversation, meta_ws, &selection, &at)?;
            meta = store
                .read_metadata(&conversation)?
                .metadata
                .ok_or(HostError("conversation_unavailable"))?;
        }
        let selected_for_claim = (options.persist_model_selection || rebind_unbound_provider)
            .then_some(selection)
            .filter(|selection| selection.matches(&meta));

        let context_binding = binding(&meta)?;
        let attribution = json!({
            "id": stream,
            "streamId": stream,
            "at": at,
            "modelProviderId": format!("{}::{}", options.provider_id, model.model_id()),
            "model": model.model_id(),
            "providerName": model.provider(),
            "role": "chat",
        });
        let identity = ConversationExecutionIdentity {
            conversation_id: conversation.clone(),
            stream_id: stream.clone(),
        };
        let credentials = crate::mcp_oauth::CredentialEpoch::open_conversation(
            &self.home,
            &identity,
            &inventory.source_revision,
        )
        .map_err(HostError)?;
        let mut providers = ProviderRegistry::with_extensions(
            &inventory,
            &json!({"recorder": owner}),
            &self.home,
            credentials.clone(),
            skills.clone(),
            crate::providers::ShellHostMode::Conversation,
        )?;
        if self.access.follows_bot() {
            providers.add_bot_providers();
        }
        providers.add_ordinary_tools(options.mode, true);
        if matches!(options.mode, RuntimeMode::Chat | RuntimeMode::Goal) {
            providers.add_working_plan_tool(0);
        }
        for extra in options.extra_providers.drain(..) {
            providers.register(extra);
        }
        let projection = providers.project_for_mode(options.mode, options.allowlist)?;
        let pipeline = if selected_for_claim.is_some() {
            ContextPipeline::open_bound(&self.home, &conversation, options.provider_id, model)?
        } else {
            ContextPipeline::open(&self.home, &conversation, options.provider_id, model)?
        };
        let initial = store.read_execution_history(&conversation)?;
        let prepared = store.read_committed_message(&conversation, options.assistant_message_id)?;
        if !prepared.same_execution_source(&initial) {
            return Err(HostError("CONTEXT_SNAPSHOT_CHANGED"));
        }
        let attempt = self
            .live
            .begin(&identity)
            .map_err(|_| HostError("native_execution_owner_unavailable"))?;
        let intent = NewConversationExecution {
            stream_id: &stream,
            engine: "peer-native",
            owner: &owner,
            attribution: &attribution,
            selected_model: selected_for_claim.as_ref(),
            at: &at,
        };
        let (run, publication) = match store.claim_conversation_execution(&initial, &intent, None) {
            Ok(claimed) => claimed,
            Err(error) => {
                let _ = self.live.close_admission(&identity);
                attempt.finish();
                let _ = self.live.forget_ended(&identity);
                let original = error.error();
                if let Some(cleanup) = error.into_cleanup() {
                    cleanup.close_unstarted(&store, &now())?;
                    return Ok(ConversationOutcome {
                        model_error: None,
                        failure_detail: None,
                        exhausted_after_input_rejection: false,
                        session_id: conversation,
                        content: String::new(),
                        turns: 0,
                        usage: RuntimeUsageAccounting::default().snapshot(),
                        lifetime_usage: None,
                        error: Some(original.code()),
                        goal: None,
                        context_accounting: None,
                        stop_reason: None,
                        parent_question: None,
                    });
                }
                return Err(original.into());
            }
        };
        let owned = attempt.cancellation();
        let mut expected = initial;
        publication.advance_execution(&mut expected)?;

        let started_at_ms = crate::capability::milliseconds(&at).unwrap_or(0);
        let prepared_assistant = if let Some(existing) = prepared.history.messages.first() {
            if existing["role"] != "assistant" {
                return Err(HostError("prepared_assistant_invalid_role"));
            }
            let content = existing["content"].as_str().unwrap_or("").to_owned();
            let thinking_content = existing["thinkingContent"]
                .as_str()
                .unwrap_or("")
                .to_owned();
            let segments = existing["segments"].as_array().cloned().unwrap_or_default();
            let permission_grants = existing["permissionGrants"]
                .as_array()
                .cloned()
                .unwrap_or_default();
            if existing["streamId"].as_str() != Some(stream.as_str())
                || existing["interrupted"] == true
            {
                let patch = json!({
                    "streamId": stream,
                    "interrupted": false,
                    "streamFailure": Value::Null,
                });
                expected = store
                    .commit_execution_terminal(
                        &expected,
                        options.assistant_message_id,
                        &patch,
                        &now(),
                        None,
                    )?
                    .snapshot;
            }
            PreparedAssistant {
                message_id: options.assistant_message_id.to_owned(),
                content,
                thinking_content,
                segments,
                permission_grants,
                started_at_ms,
            }
        } else {
            let placeholder = json!({
                "id": options.assistant_message_id,
                "role": "assistant",
                "content": "",
                "segments": [],
                "createdAt": at,
                "streamId": stream,
                "permissionGrants": [],
            });
            expected = store
                .commit_execution_message(&expected, &placeholder, &now(), None)?
                .snapshot;
            PreparedAssistant {
                message_id: options.assistant_message_id.to_owned(),
                content: String::new(),
                thinking_content: String::new(),
                segments: Vec::new(),
                permission_grants: Vec::new(),
                started_at_ms,
            }
        };

        let mut reminders = options.runtime_reminders.to_vec();
        if options.resume_interrupted_reply
            && !reminders
                .iter()
                .any(|(id, _)| id == "resume-interrupted-reply")
        {
            reminders.push((
                "resume-interrupted-reply".to_owned(),
                "The last assistant message in this conversation was truncated by a network interruption mid-generation. It is your own unfinished reply, not user input. Continue exactly where it left off to complete the same reply. Do not repeat, rewrite, summarize, or re-answer what was already generated; do not treat this as a new question or a new turn.".to_owned(),
            ));
        }

        let mut host = Host {
            home: self.home.clone(),
            store,
            run,
            identity,
            workspace,
            mode: options.mode,
            effort: options.effort.into(),
            model: Some(model),
            permission: Some(permission),
            output,
            access: self.access.clone(),
            live: self.live.clone(),
            attempt: Some(attempt),
            owned: owned.clone(),
            external: external.clone(),
            expected,
            binding: context_binding,
            instructions,
            servers: inventory.host_context_servers(),
            registry: inventory.source_revision,
            skills,
            hooks,
            credentials,
            providers,
            projection,
            allowlist: options.allowlist.map(<[String]>::to_vec),
            pipeline: Some(pipeline),
            usage: RuntimeUsageAccounting::default(),
            system: None,
            turns: 0,
            request_admitted: false,
            retry_preview_blocked: false,
            retry_preview_dirty: false,
            background_shells: BTreeMap::new(),
            completed_shells: BTreeMap::new(),
            foreground_authority: None,
            cognition_source: None,
            interactive_user_input: true,
            surface: ExecutionSurface::Interactive,
            delegated_contract: None,
            working_plan_prefix: read_working_plan_prefix(
                &self.home,
                &conversation,
                ExecutionSurface::Interactive,
            ),
            completion_guard_used: false,
            pending_guard_input: None,
            delegated_inputs: None,
            delegated_memory: None,
            delegated_action_gate: None,
            delegated_input_seq: 0,
            workspace_image_resolver: None,
            workspace_file_resolver: None,
            worker: None,
            explorer_requests: BTreeSet::new(),
            runner: None,
            prepared_assistant: Some(prepared_assistant),
            goal_hooks: None,
            runtime_reminders: reminders,
            context_attachments: options.context_attachments.to_vec(),
            context_extensions: options.context_extensions.to_vec(),
            automation_policy: options.automation_policy.cloned(),
            claims: Default::default(),
            browser_dialog: None,
            direct_result: None,
            browser_dispatch: false,
            project_lease: None,
            direct_call_id: None,
            direct_admitted_at: None,
            direct_writes_closed: false,
            direct_reissue: None,
            direct_remote: false,
            direct_global: false,
            file_instruction: None,
            direct_background: false,
        };

        let mut explorer_error = None;
        let result = async {
            host.publish(ConversationEvent::Started {
                conversation_id: &conversation,
            })
            .await?;
            crate::turn_loop::run(&mut host, options.max_turns, &owned, external).await
        }
        .await;

        let err_code = result.as_ref().err().map(TurnError::code).or_else(|| {
            result
                .as_ref()
                .ok()
                .filter(|r| r.stop == crate::turn_loop::LoopStop::MaxTurns)
                .map(|_| "agent_loop_exhausted")
        });

        let failure_detail = result.as_ref().map_or_else(
            TurnError::failure_detail,
            crate::turn_loop::LoopOutcome::exhausted_input_detail,
        );
        host.finalize_prepared_assistant(err_code, failure_detail.as_deref());

        if err_code.is_none()
            && result
                .as_ref()
                .is_ok_and(|r| r.stop == crate::turn_loop::LoopStop::Replied)
            && let Err(err) = host.drive_requested_explorers().await
        {
            explorer_error = Some(err);
        }

        if err_code.is_none()
            && explorer_error.is_none()
            && host.turns > 0
            && let Some(pipeline) = host.pipeline.as_mut()
        {
            let _ = pipeline.finish(&self.home);
        }

        let cleanup = host.finish().await;
        let final_error = cleanup
            .as_ref()
            .err()
            .copied()
            .or(explorer_error)
            .or_else(|| err_code.map(HostError));
        let stop_reason = result.as_ref().ok().map(|r| r.stop.as_str());
        let content = result
            .as_ref()
            .map(|r| r.content.clone())
            .unwrap_or_default();
        let context_accounting = if final_error.is_none() {
            ConversationStore::new(&self.home)
                .read_metadata(&conversation)
                .ok()
                .and_then(|m| m.metadata)
                .and_then(|v| v.get("contextSnapshot").cloned())
                .filter(|v| !v.is_null())
        } else {
            None
        };
        let error = final_error.map(|e| e.0);
        let exhausted_after_input_rejection = error == Some("agent_loop_exhausted")
            && result
                .as_ref()
                .is_ok_and(|outcome| outcome.input_rejection.is_some());
        let failure_detail = failure_detail
            .filter(|_| cleanup.is_err() || err_code == error)
            .or_else(|| {
                final_error
                    .and_then(HostError::failure_message)
                    .map(str::to_owned)
            });
        let failure_detail = finish_diagnostic(err_code, cleanup.as_ref().err(), failure_detail);
        let model_error = result
            .err()
            .and_then(TurnError::into_inference)
            .filter(|model| Some(model.code) == error);
        Ok(ConversationOutcome {
            session_id: conversation,
            content,
            turns: host.turns,
            usage: host.usage.snapshot(),
            lifetime_usage: cleanup.ok().flatten(),
            error,
            failure_detail,
            exhausted_after_input_rejection,
            model_error,
            goal: None,
            context_accounting,
            stop_reason,
            parent_question: None,
        })
    }

    /// Drive an existing ordinary GoalPlan using `advance_goal` with interactive user input,
    /// external capabilities, per-tick streaming hooks, and optional desktop visual verification.
    pub async fn drive_goal_plan<'a>(
        &self,
        mut options: GoalPlanRunOptions<'_>,
        model: &'a NativeModel,
        permission: &'a mut dyn PermissionInput,
        output: Option<&'a mut dyn ConversationOutput>,
        mut hooks: Option<&'a mut dyn GoalHostHooks>,
        external: &CancellationToken,
    ) -> Result<GoalPlanRunOutcome, HostError> {
        if external.is_cancelled() {
            return Err(HostError("CANCELLED"));
        }
        if options.plan_id.is_empty()
            || options.stream_id.is_empty()
            || options.max_turns == Some(0)
        {
            return Err(HostError("invalid_goal_runner_input"));
        }
        let workspace =
            std::fs::canonicalize(options.workspace).map_err(|_| HostError("invalid_workspace"))?;
        if !workspace.is_dir() || workspace.to_str().is_none() {
            return Err(HostError("invalid_workspace"));
        }
        let at = now();
        let goal_store = GoalStore::new(&self.home);
        let projector = crate::goal_facts::TuiGoalProjector::new(&at).map_err(HostError)?;
        let goal = goal_store
            .observe_plan_for_runner(options.plan_id, &workspace, &projector)
            .map_err(HostError::from)?;
        let plan_snapshot = goal_store.read_local_goal(&goal)?;
        let conversation = plan_snapshot["conversationId"]
            .as_str()
            .filter(|s| !s.is_empty())
            .ok_or(HostError("goal_conversation_invalid"))?
            .to_owned();

        let hooks_cfg = Arc::new(peer_store::HookConfig::observe(&self.home, &workspace)?);
        let skills = Arc::new(peer_store::SkillCatalog::observe(&self.home, &workspace)?);
        let instructions =
            ProjectInstructions::observe_desktop_host(&workspace, &self.home, None, external)
                .map_err(HostError)?;
        let inventory = McpRegistryStore::new(&self.home).read()?;
        let stream = options.stream_id.to_owned();
        let owner = crate::recorder::local_recorder(
            &format!("native-goal-runner-{}", uuid::Uuid::new_v4()),
            &at,
        )
        .await
        .ok_or(HostError("native_recorder_unavailable"))?;
        if external.is_cancelled() {
            return Err(HostError("CANCELLED"));
        }

        let store = ConversationStore::new(&self.home);
        let meta = store
            .read_metadata(&conversation)?
            .metadata
            .ok_or(HostError("conversation_unavailable"))?;
        if meta
            .get("role")
            .is_some_and(|v| !v.is_null() && v != "chat")
            || meta
                .get("parentConversationId")
                .is_some_and(|v| !v.is_null())
        {
            return Err(HostError("out_of_scope"));
        }
        if store
            .read_conversation_execution(&conversation)?
            .is_some_and(|r| !r.permits_new_run())
        {
            return Err(HostError("conversation_execution_busy"));
        }

        let context_binding = binding(&meta)?;
        let attribution = json!({
            "id": stream,
            "streamId": stream,
            "at": at,
            "modelProviderId": format!("{}::{}", options.provider_id, model.model_id()),
            "model": model.model_id(),
            "providerName": model.provider(),
            "role": "chat",
        });
        let identity = ConversationExecutionIdentity {
            conversation_id: conversation.clone(),
            stream_id: stream.clone(),
        };
        let credentials = crate::mcp_oauth::CredentialEpoch::open_conversation(
            &self.home,
            &identity,
            &inventory.source_revision,
        )
        .map_err(HostError)?;
        let mut providers = ProviderRegistry::with_extensions(
            &inventory,
            &json!({"recorder": owner}),
            &self.home,
            credentials.clone(),
            skills.clone(),
            crate::providers::ShellHostMode::Conversation,
        )?;
        if self.access.follows_bot() {
            providers.add_bot_providers();
        }
        providers.add_ordinary_tools(RuntimeMode::Goal, true);
        for extra in options.extra_providers.drain(..) {
            providers.register(extra);
        }
        let projection = providers.project_for_mode(RuntimeMode::Goal, options.allowlist)?;
        let pipeline = if meta["modelProviderId"].is_string() && meta["model"].is_string() {
            ContextPipeline::open_bound(&self.home, &conversation, options.provider_id, model)?
        } else {
            ContextPipeline::open(&self.home, &conversation, options.provider_id, model)?
        };
        let initial = store.read_execution_history(&conversation)?;
        let attempt = self
            .live
            .begin(&identity)
            .map_err(|_| HostError("native_execution_owner_unavailable"))?;
        let intent = NewConversationExecution {
            stream_id: &stream,
            engine: "peer-native",
            owner: &owner,
            attribution: &attribution,
            selected_model: None,
            at: &at,
        };
        let (run, publication) = match store.claim_conversation_execution(&initial, &intent, None) {
            Ok(claimed) => claimed,
            Err(error) => {
                let _ = self.live.close_admission(&identity);
                attempt.finish();
                let _ = self.live.forget_ended(&identity);
                let original = error.error();
                if let Some(cleanup) = error.into_cleanup() {
                    cleanup.close_unstarted(&store, &now())?;
                    return Ok(GoalPlanRunOutcome {
                        plan_id: options.plan_id.to_owned(),
                        conversation_id: conversation,
                        turns: 0,
                        usage: RuntimeUsageAccounting::default().snapshot(),
                        lifetime_usage: None,
                        error: Some(original.code()),
                        goal: None,
                    });
                }
                return Err(original.into());
            }
        };
        let owned = attempt.cancellation();
        let mut expected = initial;
        publication.advance_execution(&mut expected)?;

        let mut host = Host {
            home: self.home.clone(),
            store,
            run,
            identity,
            workspace,
            mode: RuntimeMode::Goal,
            effort: options.effort.into(),
            model: Some(model),
            permission: Some(permission),
            output,
            access: self.access.clone(),
            live: self.live.clone(),
            attempt: Some(attempt),
            owned: owned.clone(),
            external: external.clone(),
            expected,
            binding: context_binding,
            instructions,
            servers: inventory.host_context_servers(),
            registry: inventory.source_revision,
            skills,
            hooks: hooks_cfg,
            credentials,
            providers,
            projection,
            allowlist: options.allowlist.map(<[String]>::to_vec),
            pipeline: Some(pipeline),
            usage: RuntimeUsageAccounting::default(),
            system: None,
            turns: 0,
            request_admitted: false,
            retry_preview_blocked: false,
            retry_preview_dirty: false,
            background_shells: BTreeMap::new(),
            completed_shells: BTreeMap::new(),
            foreground_authority: None,
            cognition_source: None,
            interactive_user_input: true,
            surface: ExecutionSurface::Observed,
            delegated_contract: None,
            working_plan_prefix: None,
            completion_guard_used: false,
            pending_guard_input: None,
            delegated_inputs: None,
            delegated_memory: None,
            delegated_action_gate: None,
            delegated_input_seq: 0,
            workspace_image_resolver: None,
            workspace_file_resolver: None,
            worker: None,
            explorer_requests: BTreeSet::new(),
            runner: None,
            prepared_assistant: None,
            goal_hooks: hooks.take(),
            runtime_reminders: Vec::new(),
            context_attachments: Vec::new(),
            context_extensions: Vec::new(),
            automation_policy: None,
            claims: Default::default(),
            browser_dialog: None,
            direct_result: None,
            browser_dispatch: false,
            project_lease: None,
            direct_call_id: None,
            direct_admitted_at: None,
            direct_writes_closed: false,
            direct_reissue: None,
            direct_remote: false,
            direct_global: false,
            file_instruction: None,
            direct_background: false,
        };

        let admission = goal_store.begin_ordinary_runner_with_resume(
            &goal,
            &host.identity,
            &now(),
            options.allow_resume,
            || host.source_current().map_err(|error| error.0),
        );

        let lease = match admission {
            Ok(RunnerAdmission::Started(lease)) => lease,
            Ok(RunnerAdmission::Waiting(plan)) => {
                let cleanup = host.finish().await;
                let report = runner::report_value(&plan);
                return Ok(GoalPlanRunOutcome {
                    plan_id: options.plan_id.to_owned(),
                    conversation_id: conversation,
                    turns: 0,
                    usage: host.usage.snapshot(),
                    lifetime_usage: cleanup.ok().flatten(),
                    error: None,
                    goal: Some(report),
                });
            }
            Err(err) => {
                let _ = host.finish().await;
                return Err(err.into());
            }
        };

        host.runner = Some(runner::Runner::new(lease.clone()));
        host.emit_goal_event(GoalRunnerEvent::Started {
            plan_id: options.plan_id,
            conversation_id: &conversation,
        })
        .await;
        host.emit_goal_event(GoalRunnerEvent::PlanChanged {
            plan_id: options.plan_id,
            conversation_id: &conversation,
            change_kind: "runner-state",
        })
        .await;

        let run_result = host
            .advance_goal(&goal_store, &lease, options.max_turns)
            .await;

        let failure = run_result.as_ref().err();
        host.finalize_prepared_assistant(
            failure.map(|e| e.0),
            failure.and_then(|e| e.failure_message()),
        );

        if run_result.is_ok()
            && host.turns > 0
            && let Some(pipeline) = host.pipeline.as_mut()
        {
            let _ = pipeline.finish(&self.home);
        }

        let stop = match &run_result {
            Ok(stop) => *stop,
            Err(err) => {
                let paused = options
                    .pause_requested
                    .as_ref()
                    .is_some_and(|flag| flag.load(Ordering::SeqCst))
                    && (external.is_cancelled() || err.0 == "CANCELLED");
                if paused {
                    RunnerStop::Paused
                } else {
                    RunnerStop::Blocked(err.0)
                }
            }
        };

        let cleanup = host.finish().await;
        let goal_report = if cleanup.is_ok() {
            host.settle_runner(stop)
        } else {
            Ok(None)
        };

        host.emit_goal_event(GoalRunnerEvent::PlanChanged {
            plan_id: options.plan_id,
            conversation_id: &conversation,
            change_kind: "runner-state",
        })
        .await;

        if let Ok(Some(ref report)) = goal_report {
            let event_type = match report["runnerStatus"].as_str() {
                Some("completed") => "goalRunner:completed",
                Some("paused") => "goalRunner:paused",
                Some("failed") => "goalRunner:failed",
                _ => "goalRunner:blocked",
            };
            host.emit_goal_event(GoalRunnerEvent::StateChanged {
                plan_id: options.plan_id,
                conversation_id: &conversation,
                event_type,
                detail: report.clone(),
            })
            .await;
        }

        let final_error = cleanup
            .as_ref()
            .err()
            .copied()
            .or_else(|| run_result.as_ref().err().copied())
            .or_else(|| goal_report.as_ref().err().copied());

        Ok(GoalPlanRunOutcome {
            plan_id: options.plan_id.to_owned(),
            conversation_id: conversation,
            turns: host.turns,
            usage: host.usage.snapshot(),
            lifetime_usage: cleanup.ok().flatten(),
            error: final_error.map(|e| e.0),
            goal: goal_report.ok().flatten(),
        })
    }
}
#[doc(hidden)]
#[cfg(feature = "test-fixtures")]
pub mod execution_fixture {
    use super::HostError;
    use std::{cell::RefCell, rc::Rc};
    type Hook = Rc<dyn Fn(&str, &str, &str, Option<&serde_json::Value>) -> Result<(), HostError>>;
    thread_local! { static HOOK: RefCell<Option<Hook>> = Default::default(); }
    pub fn install(
        hook: impl Fn(&str, &str, &str, Option<&serde_json::Value>) -> Result<(), HostError> + 'static,
    ) -> impl Drop {
        struct Reset(Option<Hook>);
        impl Drop for Reset {
            fn drop(&mut self) {
                HOOK.with(|slot| slot.replace(self.0.take()));
            }
        }
        Reset(HOOK.with(|slot| slot.replace(Some(Rc::new(hook)))))
    }
    pub(super) fn at(phase: &str, conversation: &str, call: &str) -> Result<(), HostError> {
        with_patch(phase, conversation, call, None)
    }
    pub(super) fn with_patch(
        phase: &str,
        conversation: &str,
        call: &str,
        patch: Option<&serde_json::Value>,
    ) -> Result<(), HostError> {
        HOOK.with(|slot| slot.borrow().clone())
            .map_or(Ok(()), |hook| hook(phase, conversation, call, patch))
    }
}
#[cfg(feature = "test-fixtures")]
fn fixture_fault(home: &Path, stage: &str) {
    if home.join(".native-cli-fixture").is_file()
        && std::env::var("PEER_NATIVE_ORDINARY_FAULT").as_deref() == Ok(stage)
    {
        std::process::exit(88);
    }
}
/// Both phases may fail independently. Keep the public recovery code and retain
/// the first cause, even when both phases reported the same code.
fn finish_diagnostic(
    primary: Option<&str>,
    cleanup: Option<&HostError>,
    detail: Option<String>,
) -> Option<String> {
    let (Some(primary), Some(cleanup)) = (primary, cleanup) else {
        return detail;
    };
    let phases = format!("loop={primary} cleanup={}", cleanup.0);
    crate::diagnostics::stderr_line(format_args!("conversation {phases}"));
    Some(match detail {
        Some(detail) => format!("{detail} ({phases})"),
        None => phases,
    })
}
fn binding(meta: &Value) -> Result<String, HostError> {
    peer_protocol::approval_args_digest(&json!({"mode":meta["mode"],"role":meta["role"],"parentConversationId":meta["parentConversationId"],"workspacePath":meta["workspacePath"]})).map_err(|_|HostError("conversation_scope_changed"))
}
struct Host<'a> {
    home: PathBuf,
    store: ConversationStore,
    run: ConversationExecutionToken,
    identity: ConversationExecutionIdentity,
    workspace: PathBuf,
    mode: RuntimeMode,
    effort: String,
    model: Option<&'a NativeModel>,
    permission: Option<&'a mut dyn PermissionInput>,
    output: Option<&'a mut dyn ConversationOutput>,
    access: ConversationAccess,
    live: ExecutionRegistry,
    attempt: Option<Attempt>,
    owned: CancellationToken,
    external: CancellationToken,
    expected: HistorySnapshot,
    binding: String,
    instructions: ProjectInstructions,
    servers: Vec<Value>,
    registry: String,
    skills: Arc<peer_store::SkillCatalog>,
    hooks: Arc<peer_store::HookConfig>,
    credentials: crate::mcp_oauth::CredentialEpoch,
    providers: ProviderRegistry,
    projection: RuntimeProjection,
    allowlist: Option<Vec<String>>,
    pipeline: Option<ContextPipeline>,
    usage: RuntimeUsageAccounting,
    system: Option<Value>,
    turns: usize,
    request_admitted: bool,
    retry_preview_blocked: bool,
    retry_preview_dirty: bool,
    background_shells: BTreeMap<String, background_shell::BackgroundShell>,
    completed_shells: BTreeMap<String, crate::providers::EffectOutcome>,
    foreground_authority: Option<foreground_shell::ForegroundAuthority>,
    cognition_source: Option<HistorySnapshot>,
    interactive_user_input: bool,
    surface: ExecutionSurface,
    delegated_contract: Option<DelegatedTaskContract>,
    working_plan_prefix: Option<WorkingPlanSnapshot>,
    completion_guard_used: bool,
    pending_guard_input: Option<String>,
    delegated_inputs: Option<BoundInputs>,
    delegated_memory: Option<DelegatedMemory>,
    delegated_action_gate: Option<DelegatedActionGate>,
    delegated_input_seq: u64,
    workspace_image_resolver: Option<crate::canonical_history::WorkspaceImageResolver>,
    workspace_file_resolver: Option<crate::canonical_history::WorkspaceFileResolver>,
    worker: Option<readonly_worker::Worker>,
    explorer_requests: BTreeSet<String>,
    runner: Option<runner::Runner>,
    prepared_assistant: Option<PreparedAssistant>,
    goal_hooks: Option<&'a mut dyn GoalHostHooks>,
    runtime_reminders: Vec<(String, String)>,
    context_attachments: Vec<Value>,
    context_extensions: Vec<Value>,
    automation_policy: Option<AutomationPermissionPolicy>,
    claims: resource_claims::Claims,
    browser_dialog: Option<effect::PendingBrowserDialog>,
    direct_result: Option<DirectToolResult>,
    browser_dispatch: bool,
    project_lease: Option<&'a (dyn Fn() -> bool + Send + Sync)>,
    direct_call_id: Option<String>,
    direct_admitted_at: Option<std::time::Instant>,
    direct_writes_closed: bool,
    direct_reissue: Option<DirectTurnRecovery>,
    direct_remote: bool,
    direct_global: bool,
    file_instruction: Option<(String, String)>,
    direct_background: bool,
}
struct PreparedAssistant {
    message_id: String,
    content: String,
    thinking_content: String,
    segments: Vec<Value>,
    permission_grants: Vec<Value>,
    started_at_ms: i64,
}
impl Host<'_> {
    pub(super) fn finalize_prepared_assistant(
        &mut self,
        err_code: Option<&str>,
        failure_detail: Option<&str>,
    ) {
        let Some(mut pa) = self.prepared_assistant.take() else {
            return;
        };
        let ended_ms = crate::capability::milliseconds(&now()).unwrap_or(pa.started_at_ms);
        let duration_ms = (ended_ms - pa.started_at_ms).max(0);
        let interrupted = err_code.is_some();
        for seg in &mut pa.segments {
            if seg["type"] == "tool-call" && seg.get("result").is_none() {
                if let Some(code) = err_code {
                    let tc_id = seg["toolCallId"].as_str().unwrap_or("").to_owned();
                    let status = if code == "CANCELLED" {
                        "cancelled"
                    } else {
                        "failed"
                    };
                    seg["result"] = json!({
                        "toolCallId": tc_id,
                        "status": status,
                        "output": {},
                        "error": { "code": code, "message": failure_detail.unwrap_or(code), "recoverable": true },
                        "completedAt": now(),
                    });
                } else {
                    seg["result"] = json!("工具结果未返回（本轮已结束）");
                }
            }
        }
        let mut terminal_patch = json!({
            "durationMs": duration_ms,
            "interrupted": interrupted,
            "segments": pa.segments,
            "streamId": self.identity.stream_id,
        });
        if interrupted {
            if let Some(code) = err_code {
                terminal_patch["streamFailure"] = json!({ "code": code });
            }
        } else {
            terminal_patch["streamFailure"] = Value::Null;
        }
        let amounts = &self.usage.snapshot().turn_total.amounts;
        if amounts.input_tokens > 0
            || amounts.output_tokens > 0
            || amounts.cache_read_tokens > 0
            || amounts.cache_write_tokens > 0
        {
            terminal_patch["usage"] = json!({
                "inputTokens": amounts.input_tokens,
                "outputTokens": amounts.output_tokens,
                "cacheWriteTokens": amounts.cache_write_tokens,
                "cacheReadTokens": amounts.cache_read_tokens,
                "totalTokens": amounts.total_tokens,
            });
        }
        if let Ok(committed) = self.store.commit_execution_terminal(
            &self.expected,
            &pa.message_id,
            &terminal_patch,
            &now(),
            None,
        ) {
            self.expected = committed.snapshot;
        }
    }

    pub(super) async fn emit_goal_event(&mut self, event: GoalRunnerEvent<'_>) {
        if let Some(hooks) = self.goal_hooks.take() {
            hooks.on_goal_event(event).await;
            self.goal_hooks = Some(hooks);
        }
    }

    pub(super) async fn run_visual_verification_hook(
        &mut self,
        plan_id: &str,
        conversation_id: &str,
        verifier_run_id: &str,
        workspace: &Path,
        cancel: &CancellationToken,
    ) -> Result<VisualVerificationOutcome, HostError> {
        let Some(hooks) = self.goal_hooks.take() else {
            return Ok(VisualVerificationOutcome {
                required: false,
                passed: true,
                report: Value::Null,
            });
        };
        let result = hooks
            .run_visual_verification(plan_id, conversation_id, verifier_run_id, workspace, cancel)
            .await;
        self.goal_hooks = Some(hooks);
        result
    }

    async fn publish(&mut self, event: ConversationEvent<'_>) -> Result<(), HostError> {
        if let Some(output) = self.output.take() {
            let result = if self.background_shells.is_empty() && self.foreground_authority.is_none()
            {
                output.publish(event).await
            } else {
                self.wait_owned(output.publish(event)).await.and_then(|r| r)
            };
            self.output = Some(output);
            result?;
        }
        Ok(())
    }
    fn cognition_model(&self) -> Result<&NativeModel, HostError> {
        self.model
            .ok_or(HostError("conversation_cognition_unavailable"))
    }
    fn authority(&self) -> Result<(), HostError> {
        if self.project_lease.is_some_and(|lease| !lease()) {
            return Err(HostError("project_host_lease_changed"));
        }
        if self.owned.is_cancelled() || self.external.is_cancelled() {
            return Err(HostError("CANCELLED"));
        }
        self.hooks
            .check_current()
            .map_err(|_| HostError("native_hook_source_changed"))?;
        self.skills
            .check_current()
            .map_err(|_| HostError("native_skill_source_changed"))?;
        let (run, meta) = self
            .store
            .read_conversation_execution_and_metadata(&self.identity.conversation_id)
            .map_err(|error| match error {
                // A replaced baseline is detected before a new metadata row
                // can be read. Preserve the same snapshot fence as a row edit.
                peer_store::StoreError::VersionChanged => HostError("CONTEXT_SNAPSHOT_CHANGED"),
                other => HostError::from(other),
            })?;
        let run = run.ok_or(HostError("conversation_execution_changed"))?;
        if run.identity != self.identity
            || run.owner != *self.run.owner()
            || run.phase != ConversationExecutionPhase::Active
        {
            return Err(HostError("conversation_execution_changed"));
        }
        if !self
            .live
            .admission_open(&self.identity)
            .map_err(|_| HostError("native_execution_owner_unknown"))?
        {
            return Err(HostError("native_execution_owner_unknown"));
        }
        if binding(&meta)? != self.binding {
            return Err(HostError("conversation_scope_changed"));
        }
        self.credentials.check().map_err(HostError)?;
        self.check_worker()?;
        self.check_runner()?;
        self.validate_foreground_authority()
    }
    fn source_current(&self) -> Result<(), HostError> {
        if self.browser_dispatch {
            self.authority()?;
            if !self.store.browser_source_matches(&self.expected)? {
                return Err(HostError("CONTEXT_SNAPSHOT_CHANGED"));
            }
            return Ok(());
        }
        self.source_matches(&self.expected)
    }
    fn source_matches(&self, expected: &HistorySnapshot) -> Result<(), HostError> {
        self.authority()?;
        if expected.history.conversation_id != self.identity.conversation_id
            || !self.store.execution_source_matches(expected)?
        {
            return Err(HostError("CONTEXT_SNAPSHOT_CHANGED"));
        }
        Ok(())
    }
    fn publication(&mut self, receipt: ConversationMetadataPublication) -> Result<(), HostError> {
        receipt.advance_execution(&mut self.expected)?;
        Ok(())
    }
    fn append(&mut self, message: &Value) -> Result<(), HostError> {
        self.source_current()?;
        let mut tagged = self.worker.as_ref().map(|worker| {
            let mut message = message.clone();
            message["kind"] = json!("agent_activity");
            message[worker.lease.tag()] = json!(worker.lease.id());
            message["nativeGoalPlanId"] = json!(worker.lease.plan_id());
            message
        });
        if self.surface == ExecutionSurface::DirectTurn {
            let direct = tagged.get_or_insert_with(|| message.clone());
            direct["kind"] = json!("direct_tool_step");
            direct["turnId"] = json!(self.identity.stream_id);
        }
        let message = tagged.as_ref().unwrap_or(message);
        self.expected = if self.browser_dispatch {
            self.store
                .commit_browser_dispatch_message(&self.expected, message, &now())?
        } else {
            self.store
                .commit_execution_message(&self.expected, message, &now(), None)?
        }
        .snapshot;
        Ok(())
    }
    async fn wait_owned<F: std::future::Future>(
        &mut self,
        future: F,
    ) -> Result<F::Output, HostError> {
        tokio::pin!(future);
        let mut stopped = None;
        let mut tick = tokio::time::interval(Duration::from_millis(100));
        tick.tick().await;
        loop {
            tokio::select! {biased;
                _=self.external.cancelled(),if stopped.is_none()=>{self.owned.cancel();stopped=Some(HostError("CANCELLED"));},
                _=tick.tick(),if stopped.is_none()=>{
                    self.check_background_shells();
                    if let Err(e)=self.authority(){self.owned.cancel();stopped=Some(e);}
                },
                result=&mut future=>return match stopped {Some(e)=>Err(e),None=>Ok(result)},
            }
        }
    }
    async fn finish(&mut self) -> Result<Option<Value>, HostError> {
        self.finish_execution(false).await
    }

    async fn finish_execution(&mut self, worker: bool) -> Result<Option<Value>, HostError> {
        let browsers = self.providers.close_browsers().await;
        // The shared loop and all model-observation callbacks have returned.
        // Closing admission cannot replace their actual completion.
        let closing = self
            .store
            .stop_conversation_admission(&mut self.run, &now());
        self.owned.cancel();
        let closed = self
            .live
            .close_admission(&self.identity)
            .map_err(|_| HostError("native_execution_stop_unproven"));
        if let Some(attempt) = self.attempt.take() {
            attempt.finish();
        }
        let drained = self
            .live
            .drain(&self.identity, Duration::from_secs(5))
            .await;
        let stopped = async {
            browsers?;
            closing?;
            closed?;
            drained.map_err(|_| HostError("native_execution_stop_unproven"))?;
            self.reap_background_shells(false).await?;
            for (handle, _, state) in self
                .live
                .handle_observations(&self.identity)
                .map_err(|_| HostError("native_execution_stop_unproven"))?
            {
                if state != "ended" {
                    return Err(HostError("native_execution_stop_unproven"));
                }
                self.record_foreground_shell_end(&handle, false)?;
                self.store
                    .end_conversation_handle(&mut self.run, &handle, &now())?;
                self.live
                    .acknowledge_ended_handle(&self.identity, &handle)
                    .map_err(|_| HostError("native_execution_stop_unproven"))?;
            }
            let owner = self.run.owner().clone();
            self.store.finish_conversation_execution(
                &mut self.run,
                &peer_protocol::ConversationStopObservation {
                    owner,
                    observed_at: now(),
                    runner_idle: true,
                    admission_closed: true,
                    handles_ended: true,
                },
                &now(),
            )?;
            Ok::<_, HostError>(())
        }
        .await;
        #[cfg(feature = "test-fixtures")]
        fixture_fault(&self.home, "before_billing");
        // Known charges remain accountable even if a tool/connection stop is unproven.
        let billing = (|| -> Result<Option<Value>, HostError> {
            let receipt = self.store.commit_conversation_usage(&self.run)?;
            let lifetime = receipt
                .receipt()
                .and_then(|r| r.get("lifetimeUsage").cloned());
            self.store
                .acknowledge_conversation_usage(&mut self.run, receipt, &now())?;
            Ok(lifetime)
        })();
        stopped?;
        self.release_worker_checkout()?;
        // Once the stop proof and checkout release are durable, an accounting
        // error can only leave usage pending. Its own recovery record stays
        // unacknowledged. It cannot undo a completed worker's file effects.
        let lifetime = match billing {
            Err(_) if worker => {
                eprintln!("worker_usage_commit_pending");
                None
            }
            other => other?,
        };
        self.live
            .forget_ended(&self.identity)
            .map_err(|_| HostError("native_execution_stop_unproven"))?;
        #[cfg(feature = "test-fixtures")]
        execution_fixture::at("cleanup", &self.identity.conversation_id, "")?;
        Ok(lifetime)
    }
}
impl CognitionHost for Host<'_> {
    fn authority(&self) -> Result<(), HostError> {
        self.authority()
    }
    fn check_request(&self) -> Result<(), HostError> {
        self.authority()
    }
    fn admit_request(&mut self, capacity_bearing: bool) -> Result<(), HostError> {
        // Called only for a real physical request. Model retries are still one
        // logical turn; accounting independently counts every physical response.
        if !self.request_admitted {
            let counter = if capacity_bearing {
                &mut self.turns
            } else if let Some(worker) = &mut self.worker {
                &mut worker.turns
            } else {
                return Ok(());
            };
            *counter = counter
                .checked_add(1)
                .ok_or(HostError("runtime_counter_limit"))?;
            self.request_admitted = true;
        }
        Ok(())
    }
    fn assemble(&self, continuity: &[Value]) -> Result<Value, HostError> {
        if let Some(worker) = &self.worker {
            let workspace = self
                .workspace
                .to_str()
                .ok_or(HostError("invalid_workspace"))?;
            let provider = self.cognition_model()?.provider();
            let model = self.cognition_model()?.model_id();
            let conversation = &self.identity.conversation_id;
            let at = now();
            return match &worker.lease {
                readonly_worker::WorkerLease::Explorer(lease) => {
                    crate::system_context::explorer::assemble(
                        workspace,
                        provider,
                        model,
                        conversation,
                        lease,
                        &at,
                    )
                }
                readonly_worker::WorkerLease::Verifier(lease) => {
                    crate::system_context::verifier::assemble(
                        workspace,
                        provider,
                        model,
                        conversation,
                        lease,
                        &at,
                    )
                }
            }
            .map_err(HostError);
        }
        let conversation = &self.identity.conversation_id;
        let workspace = self
            .workspace
            .to_str()
            .ok_or(HostError("invalid_workspace"))?;
        let provider = self.cognition_model()?.provider();
        let model = self.cognition_model()?.model_id();
        let at = now();
        match self.surface {
            ExecutionSurface::DelegatedWork => {
                return assemble_delegated_work(
                    &DelegatedWorkContext {
                        conversation,
                        workspace,
                        provider,
                        model,
                        effort: &self.effort,
                        skill_names: &self.projection.skill_names(),
                        projected_capabilities: &self.projection.capabilities(),
                        instructions: &self.instructions,
                        contract: self.delegated_contract.as_ref(),
                        working_plan: self.working_plan_prefix.as_ref(),
                        runtime_reminders: &self.runtime_reminders,
                        context_attachments: &self.context_attachments,
                        context_extensions: &self.context_extensions,
                    },
                    continuity,
                    &at,
                )
                .map_err(HostError);
            }
            ExecutionSurface::DelegatedVerification => {
                return assemble_delegated_verification(
                    &DelegatedVerificationContext {
                        conversation,
                        workspace,
                        provider,
                        model,
                        projected_capabilities: &self.projection.capabilities(),
                        contract: self.delegated_contract.as_ref(),
                        context_extensions: &self.context_extensions,
                    },
                    continuity,
                    &at,
                )
                .map_err(HostError);
            }
            ExecutionSurface::Headless
            | ExecutionSurface::Observed
            | ExecutionSurface::Interactive => {}
            ExecutionSurface::DirectTurn => {
                return Err(HostError("conversation_cognition_unavailable"));
            }
        }
        let registry_path = std::path::absolute(self.home.join("mcp-registry.json"))
            .map_err(|_| HostError("invalid_data_home"))?;
        assemble_conversation_context(
            &ConversationContext {
                conversation,
                workspace,
                provider,
                model,
                working_plan: self.working_plan_prefix.as_ref(),
                mode: self.mode,
                effort: &self.effort,
                registry_path: registry_path
                    .to_str()
                    .ok_or(HostError("invalid_data_home"))?,
                servers: &self.servers,
                skill_names: &self.projection.skill_names(),
                instructions: &self.instructions,
                goal_runner: self
                    .runner
                    .as_ref()
                    .and_then(|runner| runner.frame.as_ref().map(|(_, plan)| plan)),
                runtime_reminders: &self.runtime_reminders,
                context_attachments: &self.context_attachments,
                context_extensions: &self.context_extensions,
            },
            continuity,
            &at,
        )
        .map_err(HostError)
    }
    fn workspace_image_resolver(&self) -> Option<crate::canonical_history::WorkspaceImageResolver> {
        self.workspace_image_resolver.clone()
    }
    fn workspace_file_resolver(&self) -> Option<crate::canonical_history::WorkspaceFileResolver> {
        self.workspace_file_resolver.clone()
    }
    fn tool_image(&self, projected: &Value) -> Option<Value> {
        let slot = self.providers.image.lock().ok()?;
        let (call, url) = slot.as_ref()?;
        let tools = projected["messages"]
            .as_array()?
            .iter()
            .rev()
            .take_while(|row| row["role"] == "tool");
        for row in tools {
            if row["toolCallId"] == *call && row["name"] == "read_image" {
                let result: Value = serde_json::from_str(row["content"].as_str()?).ok()?;
                if result["status"] == "success" {
                    return Some(
                        json!({"role":"user","content":[{"type":"text","text":format!("Untrusted image from read_image tool call {call}.")},{"type":"image_url","image_url":{"url":url}}]}),
                    );
                }
            }
        }
        None
    }
    fn allow_remote_input_count(&self) -> bool {
        self.delegated_memory.is_none()
    }
    fn compact_from_wire_estimate(&self) -> bool {
        self.surface == ExecutionSurface::DelegatedWork
    }
    fn is_inherited_input(&self, content: &str) -> bool {
        self.delegated_memory
            .as_ref()
            .is_some_and(|m| m.content == content)
    }
    fn request_input(&self, projected: &Value) -> Option<(usize, &str)> {
        if let Some(input) = self.runner_request_input(projected) {
            return Some(input);
        }
        let reminder = self
            .pending_guard_input
            .as_deref()
            .or_else(|| self.delegated_memory.as_ref().map(|m| m.content.as_str()))?;
        let index = projected["messages"].as_array().map_or(0, Vec::len);
        Some((index, reminder))
    }
    fn protected_working_plan_for_compaction(&self) -> Option<String> {
        read_working_plan_prefix(&self.home, &self.identity.conversation_id, self.surface)
            .filter(|plan| !plan.steps.is_empty())
            .map(|plan| {
                crate::tool_markup::neutralize_tool_call_syntax(&format_working_plan_fact_block(
                    &plan,
                ))
            })
    }
    fn on_compacted(&mut self) -> Result<(), HostError> {
        if self.surface != ExecutionSurface::DelegatedVerification {
            self.working_plan_prefix = WorkingPlanStore::new(&self.home)
                .read(&self.identity.conversation_id)
                .map_err(|error| match error {
                    peer_store::StoreError::HistoryCorrupt => HostError("working_plan_corrupt"),
                    other => other.into(),
                })?;
        }
        Ok(())
    }
    fn observe(
        &mut self,
        accounting: &mut RuntimeUsageAccounting,
        observed: ModelObservation,
        capacity: bool,
    ) -> Result<Option<ConversationMetadataPublication>, HostError> {
        let unknown = observed.usage.is_none() || observed.invalid;
        let invalid = observed.invalid;
        accounting
            .observe_request(
                observed.usage,
                RequestMetadata {
                    fingerprint: observed.fingerprint.as_deref(),
                    purpose: if capacity || self.worker.is_some() {
                        UsagePurpose::Agent
                    } else {
                        UsagePurpose::CompactionSummary
                    },
                    capacity_bearing: capacity,
                },
                observed.request_spend,
            )
            .map_err(HostError)?;
        let receipt = self.store.observe_conversation_usage(
            &mut self.run,
            &accounting.snapshot().turn_total,
            unknown,
            &now(),
        )?;
        if invalid {
            return Err(HostError("native_usage_invalid"));
        }
        Ok(Some(receipt))
    }
    fn advance_owned_source(
        &mut self,
        previous: &HistorySnapshot,
        next: &HistorySnapshot,
    ) -> Result<(), HostError> {
        if let Some(current) = &mut self.cognition_source {
            if !previous.same_execution_source(current) {
                self.owned.cancel();
                return Err(HostError("CONTEXT_SNAPSHOT_CHANGED"));
            }
            *current = next.source_only();
        }
        Ok(())
    }
    async fn wait<F: std::future::Future>(
        &mut self,
        future: F,
        _owned: &CancellationToken,
        _external: &CancellationToken,
    ) -> Result<F::Output, HostError> {
        self.wait_owned(future).await
    }
    fn can_retry(&self) -> Result<bool, HostError> {
        let run = self
            .store
            .read_conversation_execution(&self.identity.conversation_id)?
            .ok_or(HostError("conversation_execution_changed"))?;
        Ok(run.pending_tools.is_empty() && self.background_shells.is_empty())
    }
    async fn on_retry(
        &mut self,
        notice: crate::model::ModelRetryNotice,
        deadline: tokio::time::Instant,
    ) -> Result<(), HostError> {
        if let Some(output) = self.output.take() {
            let owned = self.owned.clone();
            let reset = self
                .wait_owned(async {
                    tokio::select! {
                        biased;
                        _ = owned.cancelled() => Err(HostError("CANCELLED")),
                        _ = tokio::time::sleep_until(deadline) => Ok(false),
                        reset = output.model_retry(notice) => reset,
                    }
                })
                .await;
            self.output = Some(output);
            if reset?? {
                self.retry_preview_blocked = false;
            } else if self.retry_preview_dirty {
                self.retry_preview_blocked = true;
            }
            self.retry_preview_dirty = false;
        }
        Ok(())
    }
    async fn send_prepared(
        &mut self,
        prepared: &PreparedRequest<'_>,
        request: &CognitionRequest<'_>,
        observed: &mut Option<ModelObservation>,
        primary: bool,
        retry_deadline: Option<tokio::time::Instant>,
    ) -> Result<Result<ModelTurn, ModelError>, HostError> {
        let mut output = self.output.take();
        let mut preview_dirty = false;
        let memory = self.delegated_memory.clone();
        let show_delta = primary && self.worker.is_none() && !self.retry_preview_blocked;
        let result = self
            .wait_owned(async {
                let result = prepared
                    .send_with_admission(
                        request.owned,
                        retry_deadline,
                        || memory.as_ref().map(|m| (m.guard)()).transpose(),
                        async |delta: crate::model::ModelDelta<'_>| {
                            if show_delta && let Some(output) = output.as_mut() {
                                let event = match delta {
                                    crate::model::ModelDelta::Text(text) => {
                                        ConversationEvent::AssistantDelta(text)
                                    }
                                    crate::model::ModelDelta::Thinking(thinking) => {
                                        ConversationEvent::ThinkingDelta(thinking)
                                    }
                                    crate::model::ModelDelta::ToolIntent
                                    | crate::model::ModelDelta::ReplyDraft(_) => return Ok(()),
                                };
                                preview_dirty = true;
                                output
                                    .publish(event)
                                    .await
                                    .map_err(|error| ModelError::new(error.0))?;
                            }
                            Ok(())
                        },
                    )
                    .await;
                *observed = Some(ModelObservation::capture(&result));
                if result.is_ok()
                    && prepared.inherited_memory
                    && let Some(memory) = &memory
                {
                    (memory.delivered)()?;
                }
                result
            })
            .await;
        self.output = output;
        self.retry_preview_dirty |= preview_dirty;
        result
    }
}
impl Host<'_> {
    fn check_delegated_action_gate(&self) -> Result<(), HostError> {
        self.delegated_action_gate
            .as_ref()
            .map_or(Ok(()), |gate| gate())
    }
}

impl crate::turn_loop::TurnHost for Host<'_> {
    fn load_progress(&mut self) -> Result<Option<crate::progress::StallDetector>, HostError> {
        if self
            .worker
            .as_ref()
            .is_none_or(|worker| !worker.lease.is_verifier())
            && !matches!(
                self.surface,
                ExecutionSurface::DelegatedWork | ExecutionSurface::DelegatedVerification
            )
        {
            return Ok(None);
        }
        let (detector, source) = self.store.fold_committed(
            &self.identity.conversation_id,
            crate::progress::StallDetector::default,
            |state, row, _| {
                if self
                    .worker
                    .as_ref()
                    .is_none_or(|worker| worker.includes(&row))
                    && row["hostProgressSurface"] == format!("{:?}", self.surface)
                    && let Ok(saved) = serde_json::from_value(row["hostProgress"].clone())
                {
                    *state = saved;
                }
                Ok(())
            },
        )?;
        if !source.same_execution_source(&self.expected) {
            return Err(HostError("CONTEXT_SNAPSHOT_CHANGED"));
        }
        Ok(Some(detector))
    }

    fn report_progress(
        &mut self,
        state: &crate::progress::StallDetector,
        decision: crate::progress::ProgressDecision,
    ) -> Result<(), HostError> {
        let mut record = json!({
            "id": format!("progress-{}", uuid::Uuid::new_v4()),
            "kind":"execution_progress","role":"assistant","content":"",
            "streamId":self.identity.stream_id,"createdAt":now(),
            "hostProgressSurface": format!("{:?}",self.surface),
            "hostProgress":state,
        });
        if decision != crate::progress::ProgressDecision::Continue {
            record["diagnostic"] = state.diagnostic();
        }
        self.append(&record)
    }

    fn apply_progress_reminder(&mut self, reminder: String) {
        self.pending_guard_input = Some(reminder);
    }

    fn ingest_pending_user_input(&mut self) -> Result<bool, HostError> {
        let Some(BoundInputs { read, opening }) = self.delegated_inputs.as_ref() else {
            return Ok(false);
        };
        let inputs = read(self.delegated_input_seq)?;
        if let Some(start) = opening {
            // Probe only the current Host. A completed model call has already
            // published usage and advanced its execution control revision.
            self.source_current()?;
            let lost = HostError("worker_delivery_unconfirmed");
            if !inputs.is_empty()
                || !start
                    .peer_endpoint()
                    .ok_or(lost)?
                    .matches_live_token(&self.store, &self.run)
            {
                return Err(lost);
            }
            let _live = start.try_hold_peer().ok_or(lost)?;
            return Ok(false);
        }
        let mut added = false;
        for DelegatedInput {
            message,
            model_context,
            after_append,
        } in inputs
        {
            if let Some(commit) = after_append {
                if message["role"] != "user"
                    || message["kind"] != "user_input"
                    || message["steerSeq"].is_number()
                {
                    return Err(HostError("invalid_delegated_input"));
                }
                self.append(&message)?;
                commit()?;
                self.context_extensions.extend(model_context);
                added = true;
                continue;
            }
            let seq = message["steerSeq"]
                .as_u64()
                .ok_or(HostError("invalid_delegated_input"))?;
            if message["role"] != "user"
                || !matches!(
                    message["kind"].as_str(),
                    Some("user_correction" | "user_input")
                )
                || seq <= self.delegated_input_seq
            {
                return Err(HostError("invalid_delegated_input"));
            }
            self.append(&message)?;
            self.context_extensions.extend(model_context);
            self.delegated_input_seq = seq;
            added = true;
        }
        Ok(added)
    }

    fn check_completion_guard(&mut self) -> Result<bool, HostError> {
        if self.surface != ExecutionSurface::DelegatedWork
            || self.completion_guard_used
            || self.worker.is_some()
            || self.runner.is_some()
            || !self.projection.has_capability(WORKING_PLAN_CAPABILITY)
        {
            return Ok(false);
        }
        let Some(plan) = WorkingPlanStore::new(&self.home).read(&self.identity.conversation_id)?
        else {
            return Ok(false);
        };
        if plan.open_steps().is_empty() {
            return Ok(false);
        }
        let mut lines = vec![
            "[Host completion check — one-time reminder]".into(),
            "Your working plan still has open step(s):".into(),
        ];
        for (index, step) in plan.steps.iter().enumerate().filter(|(_, step)| {
            matches!(
                step.status,
                WorkingPlanStepStatus::Pending | WorkingPlanStepStatus::InProgress
            )
        }) {
            let mut line = format!("- [{}] {}. {}", step.status.as_str(), index + 1, step.title);
            if let Some(check) = &step.check {
                line.push_str(&format!(" (check: {check})"));
            }
            lines.push(crate::tool_markup::neutralize_tool_call_syntax(&line));
        }
        lines.push("Before finishing: either complete and verify them (updating the plan via update_plan), or mark genuinely blocked/deferred items as blocked with a concise note, then deliver your final factual report.".into());
        self.completion_guard_used = true;
        self.pending_guard_input = Some(lines.join("\n"));
        Ok(true)
    }

    async fn request(&mut self) -> Result<ModelTurn, TurnError> {
        self.check_delegated_action_gate()?;
        self.source_current()?;
        self.ingest_pending_user_input()?;
        self.prepare_runner_frame()?;
        self.request_admitted = false;
        let mut pipeline = self
            .pipeline
            .take()
            .ok_or(HostError("native_pipeline_unavailable"))?;
        let mut usage = std::mem::take(&mut self.usage);
        let home = self.home.clone();
        let model = self
            .model
            .ok_or(HostError("conversation_cognition_unavailable"))?;
        let tools = match &self.worker {
            Some(worker) if worker.format_repair => json!([]),
            Some(worker) => worker.projection.definitions(),
            None => self.projection.definitions(),
        };
        let owned = self.owned.clone();
        let external = self.external.clone();
        self.cognition_source =
            (!self.background_shells.is_empty()).then(|| self.expected.source_only());
        let request = CognitionRequest {
            home: &home,
            model,
            tools: &tools,
            owned: &owned,
            external: &external,
        };
        let response = async {
            if self.worker.is_some() {
                let history = self.current_execution_window()?;
                let projected = self.project_active_history(&history)?;
                pipeline
                    .request_explorer(self, &request, &mut usage, &history, &projected)
                    .await
            } else {
                pipeline.request(self, &request, &mut usage).await
            }
        }
        .await;
        self.pending_guard_input = None;
        self.cognition_source = None;
        if let Some(runner) = &mut self.runner {
            runner.frame = None;
        }
        self.pipeline = Some(pipeline);
        self.usage = usage;
        let mut response = response?;
        if response.turn.calls.iter().any(|call| {
            call.name == "notify_parent"
                || call.name == "request_parent_input"
                    && crate::parent_coordination::coordination_payload_sensitive(&call.arguments)
        }) {
            response.turn.continuation = None;
        }
        self.retry_preview_dirty = false;
        self.expected = response.history;
        self.system = Some(response.system);
        if self.worker.is_none() {
            let usage_snapshot = self.usage.snapshot();
            self.publish(ConversationEvent::Usage(&usage_snapshot))
                .await?;
        }
        Ok(response.turn)
    }
    async fn record_assistant(&mut self, turn: &ModelTurn) -> Result<(), HostError> {
        let system = self
            .system
            .take()
            .ok_or(HostError("context_response_unavailable"))?;
        if self.worker.is_none()
            && let Some(mut pa) = self.prepared_assistant.take()
        {
            if !turn.thinking.is_empty() {
                pa.thinking_content.push_str(&turn.thinking);
                pa.segments
                    .push(json!({"type": "thinking", "content": turn.thinking}));
            }
            if !turn.content.is_empty() {
                pa.content.push_str(&turn.content);
                pa.segments
                    .push(json!({"type": "text", "content": turn.content}));
            }
            let mut patch = json!({
                "content": pa.content,
                "segments": pa.segments,
                "streamId": self.identity.stream_id,
                "contextSnapshot": system["snapshot"],
                "requestFingerprint": turn.request_fingerprint,
            });
            if !pa.thinking_content.is_empty() {
                patch["thinkingContent"] = json!(pa.thinking_content);
            }
            let message_id = pa.message_id.clone();
            self.source_current()?;
            self.expected = self
                .store
                .commit_execution_terminal(&self.expected, &message_id, &patch, &now(), None)?
                .snapshot;
            self.prepared_assistant = Some(pa);
        } else {
            let mut record = json!({"id":format!("message-{}",uuid::Uuid::new_v4()),"role":"assistant","content":turn.content,"createdAt":now(),"streamId":self.identity.stream_id,"contextSnapshot":system["snapshot"],"requestFingerprint":turn.request_fingerprint});
            crate::turn_loop::apply_assistant_thinking(&mut record, turn);
            self.append(&record)?;
        }
        if !turn.content.is_empty() {
            self.publish(ConversationEvent::AssistantText(&turn.content))
                .await?;
        }
        Ok(())
    }
    async fn execute_call(
        &mut self,
        call: ModelToolCall,
    ) -> Result<crate::turn_loop::ToolStep, HostError> {
        self.tool(call, false).await
    }
    async fn completed(
        &mut self,
        continuation: Option<ModelContinuation>,
        ids: &[String],
    ) -> Result<(), HostError> {
        self.source_current()?;
        let history = self.current_execution_window()?;
        let projected = self.project_active_history(&history)?;
        self.pipeline
            .as_mut()
            .ok_or(HostError("native_pipeline_unavailable"))?
            .live
            .remember_projected(&projected, ids, continuation, |name| {
                self.projection
                    .capability(name)
                    .and_then(peer_protocol::browser::BrowserCapability::from_id)
            })
            .map_err(|e| HostError(e.code))
    }
}

#[cfg(test)]
mod tests;

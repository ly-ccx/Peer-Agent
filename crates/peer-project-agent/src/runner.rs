//! Single-threaded per-workspace ProjectAgentRunner actor (ADR 80, ADR 85, ADR 88, ADR 94).
//!
//! Runs main Bot cognition turns through `peer_runtime::model::NativeModel` and
//! the governed native direct-turn executor,
//! enforces persistent per-provider circuit breaker (`circuit-breaker.json`), retries
//! transient provider errors with bounded backoff, compacts oversized history with
//! canonical `_compaction` markers, streams live activity deltas, persists durable
//! `agent_turn` / `agent_unavailable` records, and freezes terminal usage for background delivery.

mod acp;
mod claude;
mod codex;
mod direct_projection;
mod direct_quote;
mod direct_recovery;
mod dispatch;
pub(crate) mod driver_kernel;
mod external_settlement;
mod prompt_compiler;
pub(crate) fn non_chat_delivery(id: &str) -> bool {
    matches!(id, "suppressed" | "silent") || id.starts_with("digest:")
}
pub(crate) mod logical;
pub use logical::LogicalInputTurn;
pub(crate) mod external_control;
#[cfg(test)]
mod external_failure_tests;
pub(crate) mod external_launch;
pub(crate) mod external_model_trace;
mod global_tools;
mod history;
mod handoff;
mod provider_checkpoint;
mod reply_trace;
use peer_protocol::reply_trace::{ReplyTraceModelSpan, ReplyTraceTool, WorkReplyTrace};
use reply_trace::ModelTrace;
pub(crate) mod tool_preview;
use provider_checkpoint::ProviderCheckpoint;
use tool_preview::{INPUT_LIMIT, PreviewBudget, RESULT_LIMIT, ToolPreview};

pub use crate::circuit_breaker::CircuitBreaker;
use crate::{
    BotProfile, BotProfileStore, CoordinationHub, InteractiveResultStore, MemoryFilter,
    MemoryStore, ObjectiveStore, ProjectError, ProjectInput, SessionSupervisor, ToolProjectionMode,
    TurnProjectionSignals, UserAnchorCandidate, atomic_write,
    circuit_breaker::{CircuitAdmit, CircuitBreakerStore},
    context_delta::{SectionFingerprints, SessionContextTracker, read_context},
    coordination_work_id,
    interactive_provider::{WorkSessionInteractiveContext, WorkSessionInteractiveProvider},
    is_effective_memory, is_valid_workspace_id, memory_secret_reason, now_iso, parse_iso_ms,
    provider::{ProjectCapabilityProvider, ReplyOrigin, TurnExecutionState, commit_composed_reply},
    quiet_reply::{parse_quiet_reply, without_growing_quiet_marker},
    skill_packs::{
        ACTIVATE_SKILL_PACK_TOOL, auto_activated_packs, render_unactivated_pack_catalog,
    },
    system_context::{ForegroundCostHint, ProjectAgentContextInput},
    wake_envelope::{
        WAKE_REPORT_READ_TIMEOUT_MS, event_only_wake_envelope, read_wake_envelope,
        wake_event_session_id,
    },
};
use peer_protocol::{UsagePurpose, build_compaction_marker, interactive_result::InteractiveOwner};
#[cfg(test)]
use peer_runtime::providers::EffectOutcome;
use peer_runtime::{
    CancellationToken, build_compaction_summary_input, build_structural_compaction_summary,
    capability::CapabilityError,
    compaction_summary_prompts,
    conversation_host::{
        CapabilityOverrides, DirectProjectionGuard, DirectTurnOptions, NativeConversationRuntime,
    },
    input_diagnostic::InputDiagnostic,
    model::{
        LiveHistory, ModelError, ModelTurn, NativeModel, SAME_PROVIDER_RETRY_DELAYS_MS,
        SameProviderRetryPolicy,
    },
    providers::CapabilityProvider,
    session_host::PermissionInput,
    system_context::instructions::ProjectInstructions,
    tool_markup::{
        has_literal_tool_call_syntax, has_partial_tool_call_prefix, neutralize_tool_call_syntax,
        strip_literal_tool_call_blocks,
    },
    usage_accounting::{RequestMetadata, RuntimeUsageAccounting},
};
use peer_store::ConversationStore;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

// Fair scheduling slice. The next slice continues the same input and has no
// cumulative default step ceiling.
const USER_SLICE_ROUNDS: usize = 14;
// Keep exhaustion bounded across scheduling slices, not just within one slice.
const MAX_BOT_HISTORY_MESSAGES: usize = 40;
const MAX_STREAM_TEXT_BYTES: usize = 32_000;
const MAX_PUBLIC_UPDATES: usize = 100;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContextWindow {
    pub used: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub size: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectAgentActivity {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runtime_context_usage: Option<ContextWindow>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reported_usage: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage: Option<peer_protocol::UsageAmounts>,
    pub workspace_id: String,
    pub conversation_id: String,
    pub turn_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub work_id: Option<String>,
    pub revision: u64,
    pub started_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prior_work_trace: Option<WorkReplyTrace>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finished_at: Option<String>,
    pub reply_to: Vec<String>,
    pub phase: String,
    pub reply_text: String,
    #[serde(default)]
    pub segments: Vec<Value>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub model_spans: Vec<ReplyTraceModelSpan>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TurnEndKind {
    ReplyCommitted { message_id: String },
    AwaitingChildren { session_ids: Vec<String> },
    QuietSettled { reason: String },
    Yielded,
    Preempted,
    UserStopped,
    CircuitOpen,
    Failed { code: String },
}

#[derive(Debug, Clone)]
pub struct AgentTurnOutcome {
    pub turn_id: String,
    pub end: TurnEndKind,
    pub spawned_session_ids: Vec<String>,
    pub(crate) messaged_session_ids: Vec<String>,
    pub(crate) coordination_event_ids: Vec<String>,
    pub matter_changes: Vec<Value>,
    pub tool_calls: usize,
    pub evidenced_results: Vec<String>,
    pub question: Option<Value>,
    pub(crate) failure_hold: Option<FailureHoldSignal>,
    pub(crate) failure_card_in_thread: bool,
    pub(crate) delivery_commit_failed: bool,
    /// A deterministic rejection must not start another model call in this tick.
    pub(crate) halt_foreground: bool,
}

impl AgentTurnOutcome {
    pub fn has_thread_failure_hold(&self) -> bool {
        self.failure_hold.is_some()
    }

    pub fn has_in_thread_failure_card(&self) -> bool {
        self.failure_card_in_thread
    }
}

#[derive(Debug, Clone)]
pub(crate) enum FailureHoldSignal {
    UsageLimit {
        retry_after_seconds: Option<u64>,
        last_error: String,
    },
    CircuitOpen {
        open_until_ms: Option<i64>,
    },
    AuthRejected,
}

pub struct RunTurnOptions<'a> {
    pub workspace_id: &'a str,
    pub workspace_path: &'a Path,
    pub conversation_id: &'a str,
    pub kind: &'a str,
    pub user_inputs: &'a [ProjectInput],
    pub wake_events: &'a [Value],
    pub worker_model_selection: Value,
    pub holds_lease: bool,
    /// True only when explicitly triggered by a freshly delivered user message (never heartbeat re-polls).
    pub manual_trial: bool,
}

/// Stable for one admitted attempt, including recovery after a host restart.
pub(crate) fn user_attempt_turn_id(conversation: &str, input: &str, retry: Option<&str>) -> String {
    format!(
        "turn-{}",
        crate::sha256_json(&json!([conversation, input, retry]))
    )
}

#[derive(Default)]
pub(crate) struct TurnAdmission<'a> {
    pub retry_turn: Option<&'a str>,
    pub deferred_user_inputs: &'a [ProjectInput],
    pub preempted: Option<&'a AtomicBool>,
    pub isolated: Option<&'a IsolatedBotContext>,
}

#[derive(Debug, Clone)]
pub struct IsolatedBotContext {
    pub bus_delivery_ids: Vec<String>,
    pub bus_origin: Option<(peer_protocol::memory::MemorySourceOrigin, String)>,
    pub public_history: Option<Value>,
    pub background: bool,
    pub allow_quiet: bool,
    pub page_output: Option<(String, u64)>,
    pub group_origin: Option<crate::matter::GroupMatterOrigin>,
    pub capability_ceiling: Option<Vec<String>>,
}

struct ForegroundCost {
    first_admission: Option<Instant>,
    steps: usize,
    hint_count: usize,
    next_step: usize,
    next_elapsed: Duration,
    strong_step: usize,
    strong_elapsed: Duration,
    repeat_steps: usize,
    repeat_elapsed: Duration,
}

impl ForegroundCost {
    fn new() -> Self {
        let threshold = |key, default| {
            std::env::var(key)
                .ok()
                .and_then(|value| value.parse::<u64>().ok())
                .filter(|&value| value > 0)
                .unwrap_or(default)
        };
        let soft_steps = threshold("PEER_DIRECT_TOOL_SOFT_STEPS", 5) as usize;
        let strong_steps =
            (threshold("PEER_DIRECT_TOOL_STRONG_STEPS", 10) as usize).max(soft_steps);
        Self {
            first_admission: None,
            steps: 0,
            hint_count: 0,
            next_step: soft_steps,
            next_elapsed: Duration::from_millis(threshold("PEER_DIRECT_TOOL_SOFT_MILLIS", 20_000)),
            strong_step: strong_steps,
            strong_elapsed: Duration::from_millis(threshold(
                "PEER_DIRECT_TOOL_STRONG_MILLIS",
                60_000,
            )),
            repeat_steps: threshold("PEER_DIRECT_TOOL_REPEAT_STEPS", 8) as usize,
            repeat_elapsed: Duration::from_millis(threshold(
                "PEER_DIRECT_TOOL_REPEAT_MILLIS",
                60_000,
            )),
        }
    }

    fn observe(&mut self, admission: Option<Instant>, local: bool) {
        if local {
            self.steps += 1;
            if let Some(at) = admission {
                self.first_admission.get_or_insert(at);
            }
        } else {
            self.steps = 0;
        }
    }

    fn hint(&mut self, now: Instant) -> Option<ForegroundCostHint> {
        let elapsed = self
            .first_admission
            .map_or(Duration::ZERO, |at| now.saturating_duration_since(at));
        if self.steps < self.next_step && elapsed < self.next_elapsed {
            return None;
        }
        let strong = self.hint_count > 0;
        self.hint_count += 1;
        if self.hint_count == 1 {
            self.next_step = self.strong_step;
            self.next_elapsed = self.strong_elapsed;
        } else {
            self.next_step = self.steps.saturating_add(self.repeat_steps);
            self.next_elapsed = elapsed.saturating_add(self.repeat_elapsed);
        }
        Some(ForegroundCostHint {
            steps: self.steps,
            elapsed,
            strong,
        })
    }
}

type DirectPermissionFactory = Arc<dyn Fn(&str) -> Box<dyn PermissionInput> + Send + Sync>;

struct UnavailablePermission;

impl PermissionInput for UnavailablePermission {
    fn decide<'a>(
        &'a mut self,
        _: Value,
        _: &'a CancellationToken,
    ) -> std::pin::Pin<
        Box<
            dyn std::future::Future<Output = peer_runtime::session_host::LocalPermissionDecision>
                + 'a,
        >,
    > {
        Box::pin(async { peer_runtime::session_host::LocalPermissionDecision::Unavailable })
    }
}

type ActivityListener = Arc<dyn Fn(ProjectAgentActivity, String) + Send + Sync>;

pub struct ProjectAgentRunner {
    data_home: PathBuf,
    supervisor: Arc<SessionSupervisor>,
    coordination: Arc<CoordinationHub>,
    breaker_store: CircuitBreakerStore,
    context_tracker: SessionContextTracker,
    last_workspace_id: Mutex<Option<String>>,
    retry_delays_ms: Mutex<Vec<u64>>,
    projection_mode: Mutex<ToolProjectionMode>,
    activities: Arc<Mutex<Activities>>,
    statuses: Arc<Mutex<HashMap<String, String>>>,
    activity_listener: Mutex<Option<ActivityListener>>,
    page_changed_listener: Mutex<Option<crate::pages::tools::PageChangedListener>>,
    wake_timeout: Mutex<std::time::Duration>,
    acp_turn_timeout: Mutex<Option<std::time::Duration>>,
    acp_idle_timeout: Mutex<Option<std::time::Duration>>,
    routine_hooks: Mutex<crate::routines::RoutineToolHooks>,
    direct_permission_factory: Mutex<Option<DirectPermissionFactory>>,
}

tokio::task_local! {
    static WAKE_DEADLINE: Arc<peer_runtime::background_deadline::BackgroundDeadline>;
    static TURN_CONVERSATION: String;
}

#[derive(Default)]
pub(crate) struct Activities {
    by_conversation: HashMap<(String, String), ProjectAgentActivity>,
    latest: HashMap<String, String>,
}

impl Activities {
    fn key(&self, workspace: &str) -> Option<(String, String)> {
        let conversation = TURN_CONVERSATION
            .try_with(Clone::clone)
            .ok()
            .or_else(|| self.latest.get(workspace).cloned())?;
        Some((workspace.to_owned(), conversation))
    }
}

impl ProjectAgentRunner {
    pub fn new(data_home: impl AsRef<Path>, supervisor: Arc<SessionSupervisor>) -> Self {
        Self::with_coordination(data_home, supervisor, Arc::new(CoordinationHub::new()))
    }

    pub fn with_coordination(
        data_home: impl AsRef<Path>,
        supervisor: Arc<SessionSupervisor>,
        coordination: Arc<CoordinationHub>,
    ) -> Self {
        let home = data_home.as_ref().to_path_buf();
        Self {
            breaker_store: CircuitBreakerStore::new(&home),
            context_tracker: SessionContextTracker::default(),
            data_home: home,
            supervisor,
            coordination,
            last_workspace_id: Mutex::new(None),
            retry_delays_ms: Mutex::new(SAME_PROVIDER_RETRY_DELAYS_MS.to_vec()),
            projection_mode: Mutex::new(ToolProjectionMode::from_env()),
            activities: Arc::default(),
            statuses: Arc::new(Mutex::new(HashMap::new())),
            activity_listener: Mutex::new(None),
            page_changed_listener: Mutex::new(None),
            direct_permission_factory: Mutex::new(None),
            wake_timeout: Mutex::new(peer_runtime::background_deadline::UNATTENDED_TIMEOUT),
            acp_turn_timeout: Mutex::new(None),
            acp_idle_timeout: Mutex::new(None),
            routine_hooks: Mutex::default(),
        }
    }

    pub fn set_wake_timeout(&self, timeout: std::time::Duration) {
        if let Ok(mut value) = self.wake_timeout.lock() {
            *value = timeout;
        }
    }

    /// Override ACP wall-clock turn timeout and idle-without-event timeout
    /// (primarily for deterministic fast tests).
    pub fn acp_task_deadline(&self) -> std::time::Duration {
        self.acp_turn_timeout
            .lock()
            .ok()
            .and_then(|v| *v)
            .unwrap_or(std::time::Duration::from_secs(85))
            .min(std::time::Duration::from_secs(85))
    }
    pub fn set_acp_turn_timeouts(
        &self,
        turn_timeout: Option<std::time::Duration>,
        idle_timeout: Option<std::time::Duration>,
    ) {
        if let Ok(mut value) = self.acp_turn_timeout.lock() {
            *value = turn_timeout;
        }
        if let Ok(mut value) = self.acp_idle_timeout.lock() {
            *value = idle_timeout;
        }
    }

    pub fn set_routine_tool_hooks(
        &self,
        clock: crate::routines::RoutineClock,
        changed: crate::routines::RoutineChanged,
    ) {
        if let Ok(mut hooks) = self.routine_hooks.lock() {
            *hooks = crate::routines::RoutineToolHooks {
                clock,
                changed: Some(changed),
            };
        }
    }

    pub(super) fn global_steward(
        &self,
        workspace: &str,
        epoch: &str,
    ) -> external_control::GlobalSteward {
        let review_available = self
            .direct_permission_factory
            .lock()
            .ok()
            .and_then(|slot| slot.clone())
            .is_some_and(|factory| factory(workspace).supports_project_creation_review());
        let main_conversation_id =
            global_tools::registered_main(&self.data_home, workspace).unwrap_or_default();
        let routine_hooks = self
            .routine_hooks
            .lock()
            .map(|hooks| hooks.clone())
            .unwrap_or_default();
        external_control::GlobalSteward {
            supervisor: Arc::clone(&self.supervisor),
            activities: Arc::clone(&self.activities),
            statuses: Arc::clone(&self.statuses),
            coordination: Arc::clone(&self.coordination),
            epoch: epoch.to_owned(),
            review_available,
            routine_hooks,
            main_conversation_id,
        }
    }

    pub fn set_projection_mode(&self, mode: ToolProjectionMode) {
        if let Ok(mut guard) = self.projection_mode.lock() {
            *guard = mode;
        }
    }

    pub fn projection_mode(&self) -> ToolProjectionMode {
        self.projection_mode
            .lock()
            .map(|g| *g)
            .unwrap_or(ToolProjectionMode::Progressive)
    }

    #[cfg(test)]
    pub(crate) fn supervisor(&self) -> &Arc<SessionSupervisor> {
        &self.supervisor
    }

    pub fn status_for(&self, workspace_id: &str) -> Option<String> {
        self.statuses
            .lock()
            .ok()
            .and_then(|g| g.get(workspace_id).cloned())
    }

    pub fn set_activity_listener(&self, listener: Option<ActivityListener>) {
        if let Ok(mut guard) = self.activity_listener.lock() {
            *guard = listener;
        }
    }

    pub fn set_page_changed_listener(&self, listener: crate::pages::tools::PageChangedListener) {
        if let Ok(mut guard) = self.page_changed_listener.lock() {
            *guard = Some(listener);
        }
    }

    /// Override transient retry backoff delays (primarily for deterministic fast tests).
    pub fn set_retry_delays_ms(&self, delays: Vec<u64>) {
        if let Ok(mut guard) = self.retry_delays_ms.lock() {
            *guard = delays;
        }
    }

    pub fn reset_circuit_breaker_for(&self, workspace_id: &str) {
        let _ = self.breaker_store.reset_manual(workspace_id);
    }

    pub(crate) fn reset_circuit_breaker_for_thread(
        &self,
        workspace_id: &str,
        matter_id: Option<&str>,
    ) {
        let _ = self.breaker_store.reset_thread(workspace_id, matter_id);
    }

    pub fn reset_circuit_breaker(&self) {
        if let Ok(guard) = self.last_workspace_id.lock()
            && let Some(ws_id) = guard.as_deref()
        {
            let _ = self.breaker_store.reset_manual(ws_id);
        }
    }
}

struct TurnFailureCtx<'a> {
    runtime: Option<&'a peer_protocol::runtime_harness::RuntimeFrozenIdentity>,
    model_provider: &'a str,
    matter_id: Option<&'a str>,
    interruption: Mutex<Option<Value>>,
    conv_store: &'a ConversationStore,
    workspace_id: &'a str,
    conversation_id: &'a str,
    turn_id: &'a str,
    turn_kind: &'a str,
    input_anchors: &'a [String],
    provider_scope: &'a str,
    now_ms: i64,
    preempted: Option<&'a AtomicBool>,
    failure_hold: Mutex<Option<FailureHoldSignal>>,
    failure_card_in_thread: AtomicBool,
    failure_card_write_failed: AtomicBool,
    halt_foreground: AtomicBool,
    count_circuit: AtomicBool,
    provider_code: Mutex<Option<String>>,
    provider_param: Mutex<Option<String>>,
}

impl TurnFailureCtx<'_> {
    fn is_preempted(&self) -> bool {
        self.preempted
            .is_some_and(|flag| flag.load(Ordering::SeqCst))
    }
}

struct TrialGuard<'a> {
    store: &'a CircuitBreakerStore,
    workspace_id: &'a str,
    scope_key: &'a str,
    active: bool,
}

impl Drop for TrialGuard<'_> {
    fn drop(&mut self) {
        if self.active {
            let _ = self
                .store
                .abandon_trial(self.workspace_id, Some(self.scope_key));
        }
    }
}

fn retired_outbox_input(events: &[Value]) -> bool {
    events
        .iter()
        .any(|event| event["matterOutboxId"].is_number())
}

fn should_settle_quiet_wake_empty_response(
    turn_kind: &str,
    error_code: &str,
    cancelled: bool,
    total_tool_calls: usize,
    wake_events: &[Value],
) -> bool {
    if turn_kind != "wake" || error_code != "model_empty_response" || cancelled {
        return false;
    }
    if total_tool_calls > 0 {
        return true;
    }
    !wake_events.iter().any(|ev| {
        matches!(
            ev["kind"].as_str(),
            Some("report_available" | "session_completed")
        ) || (ev["kind"] == "session_ended" && ev["payload"]["status"] == "completed")
    })
}

fn compaction_marker(msg: &Value) -> Option<&Value> {
    msg.get("_compaction")
        .filter(|v| v.is_object())
        .or_else(|| msg.get("compaction").filter(|v| v.is_object()))
}

#[derive(Default)]
struct LoadedBotHistory {
    continuity_summary: Option<String>,
    continuity_memory_free: bool,
    continuity_refs: Vec<peer_protocol::memory::MemoryRef>,
    compaction_epoch: u64,
    live_messages: Vec<Value>,
    committed_message_ids: Vec<Option<String>>,
}

enum NaturalReplyOutcome {
    Committed(String),
    QuietSettled,
    NeedsRepair(&'static str),
    NoReply,
}

struct TurnCompactionOutcome {
    summary: String,
    compaction_epoch: u64,
    memory_free: bool,
}

const COMPACTION_DUE: &str = "bot_context_compaction_due";
const MEMORY_ADMISSION_CHANGED: &str = "memory_policy_changed_before_send";

#[derive(Clone, Copy)]
enum ModelRequestShape {
    Standard,
    CompactAtContextPressure,
    Handoff,
    Synthesis,
    ProseSynthesisRetry,
}

impl ModelRequestShape {
    fn instruction(self) -> &'static str {
        match self {
            Self::Standard | Self::CompactAtContextPressure | Self::Handoff => "",
            Self::Synthesis | Self::ProseSynthesisRetry => {
                "FINAL SYNTHESIS OVERRIDE:\nTool calls are disabled for this final response. Do NOT call `post_reply` or any other tool, and do NOT emit DSML, XML, or pseudo tool-call tags (`<｜DSML｜...>`, `<|DSML|...>`, `<tool_call>`, `<invoke>`, `<parameter>`). Do NOT mention internal tool names (such as `post_reply` or `spawn_session`) or internal runtime mechanics (such as exhausted tool rounds or disabled tools) in your reply to the user; answer naturally in the user's language summarizing only verified findings observed so far and clearly stating any remaining next step."
            }
        }
    }

    fn messages<'a>(
        self,
        messages: &'a [Value],
        memory_free: Option<&MemorySendContext>,
    ) -> std::borrow::Cow<'a, [Value]> {
        let admitted = memory_free.map_or(std::borrow::Cow::Borrowed(messages), |memory| {
            std::borrow::Cow::Owned(memory.safe_history(messages))
        });
        // Flatten only after admission so tool observations retain their source
        // identity for filtering if a memory-bearing request must be rebuilt.
        match self {
            Self::ProseSynthesisRetry => {
                std::borrow::Cow::Owned(flatten_history_for_prose_synthesis(&admitted))
            }
            _ => admitted,
        }
    }
}

#[cfg_attr(test, derive(Default))]
struct MemorySendContext {
    bot_id: String,
    revocations: Option<[u64; 2]>,
    workspace_path: std::path::PathBuf,
    turn_id: String,
    explicit_refs: Vec<peer_protocol::memory::MemoryRef>,
    epoch: u64,
    initially_allowed: bool,
    lease_epoch: Option<String>,
    safe_prompt: String,
    dynamic: String,
    safe_dynamic: String,
    matter: Option<String>,
    matter_context: String,
    memory_refs: Vec<peer_protocol::memory::MemoryRef>,
    memory_free_attempt: AtomicBool,
    memory_anchors_revoked: bool,
    direct_projection: Option<(DirectProjectionGuard, Option<crate::BotCapabilityPolicy>)>,
    progress_reminder: Option<String>,
    foreground_hint: Mutex<Option<ForegroundCostHint>>,
    memory_free_calls: HashSet<String>,
    dispatch_receipts: HashMap<String, String>,
}

impl MemorySendContext {
    fn sources_current(&self, home: &Path, workspace: &str) -> bool {
        crate::memory::proposal::refs_current(
            home,
            workspace,
            &self.workspace_path,
            &self.memory_refs,
        ) && crate::matter::MatterService::new(home)
            .admits_memory(&self.memory_refs)
            .is_ok()
    }
    fn is_current(&self, home: &Path, workspace: &str) -> bool {
        self.initially_allowed
            && !self.memory_anchors_revoked
            && self.revocations.is_some()
            && self.revocations == prompt_compiler::revocations(home, workspace)
            && {
                let policy = crate::memory::policy::effective_memory_policy(home, workspace);
                policy.use_memory
                    && policy.policy_epoch == self.epoch
                    && self.sources_current(home, workspace)
            }
    }

    fn remember_calls(&mut self, calls: &[Value]) {
        if !self.memory_free_attempt.load(Ordering::Relaxed) {
            return;
        }
        self.memory_free_calls
            .extend(calls.iter().filter_map(|call| {
                let name = call["name"].as_str()?;
                if name.starts_with("memory_") || name.starts_with("local.memory.") {
                    return None;
                }
                call["id"].as_str().map(str::to_owned)
            }));
    }

    fn remember_dispatch_receipt(
        &mut self,
        id: &str,
        capability: &str,
        success: bool,
        output: &Value,
    ) {
        if success
            && matches!(
                capability,
                "local.memory.search" | "local.memory.read_topic"
            )
        {
            let refs: Vec<peer_protocol::memory::MemoryRef> =
                serde_json::from_value(output["refs"].clone()).unwrap_or_else(|_| {
                    serde_json::from_value(output["reference"].clone())
                        .ok()
                        .into_iter()
                        .collect()
                });
            for r in refs {
                if !self.memory_refs.contains(&r) {
                    self.memory_refs.push(r.clone());
                }
                if !self.explicit_refs.contains(&r) {
                    self.explicit_refs.push(r);
                }
            }
        }
        if capability != "local.delegation.spawn_session" || !success {
            return;
        }
        // These fields are assigned by the host after committing the child.
        // Preserve that fact if memory admission changes between model rounds.
        let receipt = json!({
            "ok": true,
            "sessionId": output["sessionId"],
            "planId": output["planId"],
            "status": output["status"],
            "phase": output["phase"],
            "queued": output["queued"],
            "approvalId": output["approvalId"],
        });
        self.dispatch_receipts
            .insert(id.to_owned(), receipt.to_string());
    }

    fn safe_history(&self, messages: &[Value]) -> Vec<Value> {
        messages
            .iter()
            .filter_map(|message| match message["role"].as_str() {
                Some("user") => Some(message.clone()),
                Some("assistant") if history::public_observation_reply(message) => {
                    Some(json!({"role":"assistant","content":message["content"]}))
                }
                Some("assistant") => {
                    let calls: Vec<_> = message["toolCalls"]
                        .as_array()?
                        .iter()
                        .filter_map(|call| {
                            let id = call["id"].as_str()?;
                            if self.memory_free_calls.contains(id) {
                                return Some(call.clone());
                            }
                            // The original arguments can contain memory-derived text.
                            self.dispatch_receipts.get(id).map(|_| {
                                json!({"id": id, "name": call["name"], "arguments": "{}"})
                            })
                        })
                        .collect();
                    (!calls.is_empty())
                        .then(|| json!({"role": "assistant", "content": null, "toolCalls": calls}))
                }
                Some("tool") => {
                    let id = message["toolCallId"].as_str()?;
                    if self.memory_free_calls.contains(id) {
                        return Some(message.clone());
                    }
                    self.dispatch_receipts.get(id).map(|receipt| {
                        json!({"role": "tool", "toolCallId": id, "name": message["name"], "content": receipt})
                    })
                }
                _ => None,
            })
            .collect()
    }
}

impl ProjectAgentRunner {
    pub fn set_direct_permission_factory(&self, factory: DirectPermissionFactory) {
        if let Ok(mut slot) = self.direct_permission_factory.lock() {
            *slot = Some(factory);
        }
    }

    /// Execute one bounded main-Bot cognition turn (`user` or `wake`).
    pub async fn run_turn(
        &self,
        opts: &RunTurnOptions<'_>,
        model: &NativeModel,
        cancel: &CancellationToken,
    ) -> Result<AgentTurnOutcome, ProjectError> {
        self.run_turn_with_verifier(opts, model, None, TurnAdmission::default(), cancel)
            .await
    }

    pub(crate) async fn run_turn_with_verifier(
        &self,
        opts: &RunTurnOptions<'_>,
        model: &NativeModel,
        verifier_model: Option<&NativeModel>,
        admission: TurnAdmission<'_>,
        cancel: &CancellationToken,
    ) -> Result<AgentTurnOutcome, ProjectError> {
        self.run_foreground_turn(opts, Some(model), verifier_model, admission, None, cancel)
            .await
    }

    async fn run_foreground_turn(
        &self,
        opts: &RunTurnOptions<'_>,
        model: Option<&NativeModel>,
        verifier: Option<&NativeModel>,
        admission: TurnAdmission<'_>,
        selection: Option<&crate::host::DirectRuntimeSelection>,
        cancel: &CancellationToken,
    ) -> Result<AgentTurnOutcome, ProjectError> {
        use peer_runtime::background_deadline::{BackgroundDeadline, UNATTENDED_TIMEOUT};
        let deadline = (opts.kind == "wake").then(|| {
            let timeout = self
                .wake_timeout
                .lock()
                .map(|v| *v)
                .unwrap_or(UNATTENDED_TIMEOUT);
            Arc::new(BackgroundDeadline::new(cancel, timeout))
        });
        let token = deadline.as_ref().map_or(cancel, |d| d.token());
        // Select and box before entering either scope. Otherwise even a native
        // group routine carries the largest external protocol future on its
        // local runtime stack while projecting the tool manifests.
        type LocalTurn<'a> = std::pin::Pin<
            Box<dyn std::future::Future<Output = Result<AgentTurnOutcome, ProjectError>> + 'a>,
        >;
        let select = || -> LocalTurn<'_> {
            if let Some(external) = selection
                .filter(|s| s.instance.kind() != peer_protocol::runtime_harness::RuntimeKind::Peer)
            {
                return Box::pin(async move {
                    self.run_driver_turn(opts, external, &admission, token)
                        .await
                });
            }
            match model {
                Some(m) => Box::pin(self.run_thread_turn(opts, m, verifier, admission, token)),
                None => Box::pin(std::future::ready(Err(ProjectError::code(
                    "MODEL_UNAVAILABLE",
                )))),
            }
        };
        let run = TURN_CONVERSATION.scope(opts.conversation_id.to_owned(), select());
        match &deadline {
            Some(d) => d.run(WAKE_DEADLINE.scope(Arc::clone(d), run)).await,
            None => run.await,
        }
    }
}

fn read_global_communication_style(data_home: &Path) -> String {
    let Ok(raw) = std::fs::read_to_string(data_home.join("settings.json")) else {
        return "natural".to_owned();
    };
    let Ok(value) = serde_json::from_str::<Value>(&raw) else {
        return "natural".to_owned();
    };
    match value
        .get("projectAgent")
        .and_then(|pa| pa.get("communicationStyle"))
        .and_then(Value::as_str)
    {
        Some(style @ ("natural" | "concise" | "detailed" | "technical")) => style.to_owned(),
        _ => "natural".to_owned(),
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod adr138_tests;

#[cfg(test)]
mod browser_send_tests;

#[cfg(test)]
mod circuit_whitelist_tests;

use history_load::load_bot_history;
use history_load::prepare_summary_messages;
use history_load::remember_turn_action;
use history_load::reposition_committed_user_input_if_present;
use reply_commit::commit_natural_reply;
use reply_commit::commit_wake_failure_notice;
use reply_commit::push_public_update;
use synthesis::flatten_history_for_prose_synthesis;
use synthesis::record_attempt_usage;
pub(crate) use tool_records::activity_tool_summary;
pub(crate) use tool_records::clip_utf8_bytes;
use tool_records::compact_persisted_tool_result;
#[cfg(test)]
use tool_records::format_tool_outcome_output;
pub(crate) use tool_records::redact_continuity_text;
pub(crate) use tool_records::tool_continuity_summary;
pub use turn_trace::hydrate_agent_turn_record;
use turn_trace::read_provider_checkpoint;
pub use turn_trace::read_retry_continuity;
use turn_trace::read_retry_continuity_in;
pub(crate) use turn_trace::turn_trace_path;
use turn_trace::write_agent_turn_trace;
use turn_trace::yielded_user_slice;
mod activity;
pub use activity::process_previews;
mod context_build;
mod failure;
mod history_load;
pub(crate) use history_load::handoff_facts;
mod model_request;
mod native_loop;
mod reply_commit;
mod reply_usage;
mod synthesis;
mod tool_records;
mod turn_commit;
mod turn_trace;

#[cfg(test)]
mod guard_tests;

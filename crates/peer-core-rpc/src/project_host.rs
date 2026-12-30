//! Live `NativeProjectHost` actor runtime for `peer-core-rpc`.
//!
//! Manages dormant-by-default desktop host lifecycle (`project.bot.hostConfigure`),
//! per-workspace lease heartbeats and yield handoffs, 7-phase startup recovery barriers,
//! live Bot cognition turns with real-time `project.bot.activity` streaming, asynchronous
//! delegated worker episodes with live `PermissionInput` gating (`BotApprovalPermissionInput`),
//! periodic maintenance, and graceful shutdown draining.

mod activity;
mod bot_bus;
mod due;
mod foreground_slice;
mod groups;
mod logical_input;
#[cfg(all(
    feature = "local-daily",
    target_os = "macos",
    not(feature = "local-acceptance")
))]
mod manual_send;
pub(crate) mod presence;
mod routines;
mod store_wake;
mod task_turn;
use foreground_slice::{FOREGROUND_SLICE, ForegroundSlice, ParkedTurns};

use crate::{ModelLoader, RpcPeer, server::LocalBackgroundSpawner};
use peer_project_agent::{
    BotProfile, LeaseStatus, NativeProjectHost, PendingProbe, ProjectAgentActivity, ProjectError,
    host::CandidateReviewPermit,
    input_delivery::{InputDeliveryBlocker, InputDeliveryStage, account_admission_code},
    is_valid_workspace_id, needs_recovery_attention, now_iso,
    supervisor::frozen_worker_selection,
};
use peer_protocol::HostSurface;
use peer_runtime::{
    CancellationToken,
    diagnostics::stderr_line,
    model::NativeModel,
    model_catalog::{has_role_model_config, resolve_desktop_model, resolve_role_model},
    model_config::load_model_diagnosed,
    session_host::{LocalPermissionDecision, PermissionInput},
};
use peer_store::{
    ApprovalDecision, ApprovalState, ApprovalStore, HostApproval, PolicyStore, WorkerApproval,
};
use serde_json::{Value, json};
#[cfg(test)]
use std::sync::atomic::AtomicUsize;
use std::{
    collections::{HashMap, HashSet},
    future::Future,
    path::{Path, PathBuf},
    pin::Pin,
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use tokio::sync::{Mutex as AsyncMutex, Notify, oneshot};

const MODEL_PREPARATION_TIMEOUT: Duration = Duration::from_secs(20);
const HEARTBEAT_INTERVAL: Duration = Duration::from_secs(5);
const MAINTENANCE_TICKS: u64 = 12; // 12 * 5s = 60s
const DEFAULT_PERMISSION_WAIT: Duration = Duration::from_secs(300);
const HOST_LEASE_YIELD_COOLDOWN: Duration = Duration::from_secs(20);

use peer_protocol::projection::{CauseCode as Cause, FailureFacts, FailureStage as Stage};
#[derive(Debug)]
enum RoleLoadFailure {
    Model(FailureFacts),
    Runtime(peer_runtime::harness::RuntimeDenied),
}
impl RoleLoadFailure {
    fn code(&self) -> &'static str {
        match self {
            Self::Runtime(error) => error.code,
            Self::Model(_) => "MODEL_UNAVAILABLE",
        }
    }
    fn at(stage: Stage, cause: Cause) -> Self {
        Self::Model(FailureFacts::new(stage, cause))
    }
    fn selection(error: peer_runtime::model_catalog::ExecSelectionError) -> Self {
        match error.kind {
            peer_runtime::model_catalog::ExecSelectionErrorKind::ConfigurationUnavailable => {
                Self::at(Stage::Config, Cause::ConfigReadFailed)
            }
            peer_runtime::model_catalog::ExecSelectionErrorKind::InvalidSelection => {
                Self::at(Stage::Selection, Cause::BindingInvalid)
            }
        }
    }
}

#[derive(Debug, Clone)]
pub(crate) struct HostRuntimeSettings {
    pub proactivity: String,
    pub concurrency: Option<usize>,
    pub heartbeat_interval_ms: u64,
}

impl Default for HostRuntimeSettings {
    fn default() -> Self {
        Self {
            proactivity: "standard".to_owned(),
            concurrency: None,
            heartbeat_interval_ms: HEARTBEAT_INTERVAL.as_millis() as u64,
        }
    }
}

struct TickFinishSummary {
    should_dispatch_reviews: bool,
    ran_foreground_slot: bool,
    conv_id: Option<String>,
    disposition: Option<peer_store::matter::v11::FinalizeTurnDisposition>,
    turn_still_active: bool,
}

impl ProjectHostRuntime {
    pub(crate) fn prepare_claimed_input(
        self: &Arc<Self>,
        row: peer_store::matter::v11::WorkerDeliveryRow,
    ) {
        #[cfg(test)]
        if self.lose_next_handoff.swap(false, Ordering::SeqCst) {
            return;
        }
        let host = Arc::clone(self);
        self.spawner.spawn_send(async move {
            // The synchronous host admission performs local I/O. Keep it off
            // the async driver and release all actor/turn guards first.
            let _ = tokio::task::spawn_blocking(move || host.finish_claimed_input(row)).await;
        });
    }
}

impl ProjectHostRuntime {
    async fn run_single_tick_post_guard(
        self: &Arc<Self>,
        workspace_id: &str,
        summary: &TickFinishSummary,
    ) {
        if !summary.ran_foreground_slot || summary.turn_still_active {
            return;
        }
        let steer_interrupt = self.take_steer_interrupt(workspace_id);
        let user_stopped = self.take_user_stopped(workspace_id);
        let disposition = if steer_interrupt {
            peer_store::matter::v11::FinalizeTurnDisposition::Completed
        } else if user_stopped {
            peer_store::matter::v11::FinalizeTurnDisposition::StoppedByUser
        } else {
            summary
                .disposition
                .clone()
                .unwrap_or(peer_store::matter::v11::FinalizeTurnDisposition::Completed)
        };
        crate::worker_delivery_rpc::finalize_and_advance_main_chat(
            self,
            workspace_id,
            summary.conv_id.as_deref(),
            disposition,
        );
    }
}

struct ActiveTurnEntry {
    tick_id: uuid::Uuid,
    cancel: CancellationToken,
    // The renderer can still display the previous slice during the handoff.
    yielded_activity: Option<ProjectAgentActivity>,
}

struct ActiveWorkerEntry {
    workspace_id: String,
    cancel: CancellationToken,
    cancel_cause: Arc<Mutex<Option<&'static str>>>,
}

pub(crate) struct LiveApprovalWaiter {
    pub workspace_id: String,
    pub mirrored_in_workspace: bool,
    mirrored_challenge: Option<Value>,
    tx: oneshot::Sender<LocalPermissionDecision>,
}

struct VerificationNotification {
    runtime: Arc<ProjectHostRuntime>,
    workspace_id: String,
}

impl Drop for VerificationNotification {
    fn drop(&mut self) {
        self.runtime
            .emit_conversation_changed(&self.workspace_id, None);
        self.runtime.emit_changed(vec![self.workspace_id.clone()]);
    }
}

#[derive(Default)]
struct WorkspaceWakes {
    pending: HashSet<String>,
    active: HashMap<String, u64>,
    generation: u64,
}

struct ActiveWakeGuard {
    runtime: Arc<ProjectHostRuntime>,
    workspace_id: String,
    generation: u64,
    disarmed: bool,
}

impl ActiveWakeGuard {
    fn next_tick(&mut self) -> Option<CancellationToken> {
        let mut wakes = self.runtime.wakes.lock().unwrap_or_else(|e| e.into_inner());
        if wakes.active.get(&self.workspace_id) != Some(&self.generation) {
            self.disarmed = true;
            return None;
        }
        if self.runtime.is_enabled() && wakes.pending.remove(&self.workspace_id) {
            // Capture this host lifecycle's stop token before disable can retire the claim.
            return Some(
                self.runtime
                    .loop_cancel
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .clone()
                    .unwrap_or_else(|| self.runtime.peer.shutdown_child_token()),
            );
        }
        // Observe the empty mailbox and release it under the same lock as enqueue.
        wakes.active.remove(&self.workspace_id);
        self.disarmed = true;
        None
    }
}

impl Drop for ActiveWakeGuard {
    fn drop(&mut self) {
        if self.disarmed {
            return;
        }
        {
            let mut wakes = self.runtime.wakes.lock().unwrap_or_else(|e| e.into_inner());
            if wakes.active.get(&self.workspace_id) == Some(&self.generation) {
                wakes.active.remove(&self.workspace_id);
                // Retain the interrupted wake as well as any coalesced wake. Retry on the
                // next heartbeat or user request, so a repeatable panic cannot spin here.
                wakes.pending.insert(self.workspace_id.clone());
            }
        }
        if std::thread::panicking() {
            stderr_line(format_args!(
                "project-host tick failed for {}: WORKSPACE_PUMP_PANICKED",
                self.workspace_id
            ));
        }
    }
}

struct ActiveTurnGuard<'a> {
    turns: &'a Mutex<HashMap<String, ActiveTurnEntry>>,
    workspace_id: &'a str,
    tick_id: uuid::Uuid,
    presence: &'a presence::Presence,
}

impl Drop for ActiveTurnGuard<'_> {
    fn drop(&mut self) {
        let mut turns = self.turns.lock().unwrap_or_else(|e| e.into_inner());
        if turns
            .get(self.workspace_id)
            .is_some_and(|entry| entry.tick_id == self.tick_id)
        {
            turns.remove(self.workspace_id);
            self.presence.invalidate([self.workspace_id.to_owned()]);
        }
    }
}

struct TaskTurnGuard {
    runtime: Arc<ProjectHostRuntime>,
    permit: Option<CandidateReviewPermit>,
}
impl Drop for TaskTurnGuard {
    fn drop(&mut self) {
        if let Some(permit) = self.permit.take() {
            let workspace = permit.workspace_id().to_owned();
            let preempted = permit.was_preempted();
            permit.cancel_token().cancel();
            drop(permit);
            self.runtime.candidate_reviews_changed.notify_waiters();
            if preempted && self.runtime.is_enabled() && self.runtime.host.holds_lease(&workspace) {
                self.runtime.wake_workspace(&workspace);
            }
        }
    }
}

#[derive(Clone)]
pub(crate) enum OrphanSignal {
    Restore(String),
    Changed(String, String),
    TurnSettled(String),
}

pub struct ProjectHostRuntime {
    data_home: PathBuf,
    host: Arc<NativeProjectHost>,
    webhook_sources: Vec<peer_runtime::credentials::WebhookSource>,
    peer: RpcPeer,
    streams: crate::ClassicStreamRegistry,
    spawner: LocalBackgroundSpawner,
    model_loader: Option<ModelLoader>,
    enabled: AtomicBool,
    settings: Mutex<HostRuntimeSettings>,
    groups: groups::ActiveGroups,
    routine_clock: OnceLock<crate::server::RoutineClock>,
    routine_timeout: OnceLock<Duration>,
    active_routines: Mutex<HashMap<String, CancellationToken>>,
    active_turns: Mutex<HashMap<String, ActiveTurnEntry>>,
    parked_turns: ParkedTurns,
    active_workers: Mutex<HashMap<String, ActiveWorkerEntry>>,
    active_maintenance: Mutex<HashMap<String, CancellationToken>>,
    candidate_reviews_changed: Arc<Notify>,
    due_work: Arc<Notify>,
    changed_workspaces: Arc<Mutex<std::collections::BTreeSet<String>>>,
    live_approvals: Arc<Mutex<HashMap<String, LiveApprovalWaiter>>>,
    recovery_status: Mutex<HashMap<String, Value>>,
    input_delivery_blockers: Mutex<HashMap<String, InputDeliveryBlocker>>,
    pub(crate) orphan_changes: tokio::sync::broadcast::Sender<OrphanSignal>,
    delta_seq: std::sync::atomic::AtomicU64,
    observed_leases: Mutex<HashMap<String, peer_protocol::HostLeaseRecord>>,
    #[cfg(all(
        feature = "local-daily",
        target_os = "macos",
        not(feature = "local-acceptance")
    ))]
    manual_sends: manual_send::ManualSends,
    in_flight_retries: Mutex<HashSet<String>>,
    workspace_locks: Mutex<HashMap<String, Arc<AsyncMutex<()>>>>,
    wakes: Mutex<WorkspaceWakes>,
    heartbeat_paused_inputs: Mutex<HashSet<String>>,
    yielded_until: Mutex<HashMap<String, tokio::time::Instant>>,
    loop_cancel: Mutex<Option<CancellationToken>>,
    owner_epoch: String,
    user_stopped_workspaces: Mutex<HashSet<String>>,
    steer_interrupt_workspaces: Mutex<HashSet<String>>,
    reconciled_startup_slots: Mutex<HashSet<String>>,
    presence: presence::Presence,
    presence_observation: Mutex<()>,
    interaction_models: Mutex<Option<peer_store::InteractionModelSubscription>>,
    attention_expiries: Mutex<HashMap<String, (String, CancellationToken)>>,
    #[cfg(test)]
    lose_next_handoff: std::sync::atomic::AtomicBool,
    #[cfg(test)]
    model_publish_notices: AtomicUsize,
    #[cfg(test)]
    single_tick_count: AtomicUsize,
}

impl ProjectHostRuntime {
    pub(crate) fn new(
        data_home: PathBuf,
        app_version: &str,
        peer: RpcPeer,
        streams: crate::ClassicStreamRegistry,
        spawner: LocalBackgroundSpawner,
        model_loader: Option<ModelLoader>,
        daemon: bool,
    ) -> Result<Self, ProjectError> {
        let webhook_sources = daemon
            .then(|| peer_runtime::credentials::webhook_sources(&data_home))
            .flatten()
            .unwrap_or_default();
        let host = Arc::new(if daemon {
            NativeProjectHost::open_recovering_daemon(&data_home, app_version)?
        } else {
            NativeProjectHost::new_for_surface(&data_home, HostSurface::Desktop, app_version, None)?
        });
        host.set_interactive_bridge(Some(Arc::new(
            crate::interactive_rpc::openui::NativeInteractiveContentBridge,
        )));
        let live_approvals = Arc::new(Mutex::new(HashMap::new()));
        host.supervisor().set_roster_listener(Arc::new({
            let peer = peer.clone();
            let spawner = spawner.clone();
            move |event| {
                let peer = peer.clone();
                spawner.spawn_send(async move {
                    if let Ok(payload) =
                        serde_json::from_value::<peer_contract::events::BotChanged>(event)
                    {
                        let _ = peer
                            .emit::<peer_contract::registry::ProjectBotChanged>(payload)
                            .await;
                    }
                });
            }
        }));
        host.runner().set_page_changed_listener(Arc::new({
            let peer = peer.clone();
            let spawner = spawner.clone();
            move |update| {
                groups::observe_page(&update);
                routines::observe_page(&update);
                let peer = peer.clone();
                spawner.spawn_send(async move {
                    let _ = peer
                        .emit::<peer_contract::registry::PageUpdated>(update)
                        .await;
                });
            }
        }));
        let due_work = Arc::new(Notify::new());
        host.runner().set_direct_permission_factory(Arc::new({
            let due = due_work.clone();
            let approvals = Arc::clone(&live_approvals);
            let peer = peer.clone();
            let home = data_home.clone();
            move |workspace_id| {
                Box::new(DirectApprovalPermissionInput {
                    due: due.clone(),
                    data_home: home.clone(),
                    workspace_id: workspace_id.to_owned(),
                    approvals: Arc::clone(&approvals),
                    peer: peer.clone(),
                })
            }
        }));
        Ok(Self {
            data_home,
            host,
            peer,
            streams,
            spawner,
            model_loader,
            enabled: AtomicBool::new(false),
            settings: Mutex::new(HostRuntimeSettings::default()),
            groups: groups::ActiveGroups::default(),
            routine_clock: OnceLock::new(),
            routine_timeout: OnceLock::new(),
            active_routines: Mutex::new(HashMap::new()),
            active_turns: Mutex::new(HashMap::new()),
            parked_turns: ParkedTurns::default(),
            active_workers: Mutex::new(HashMap::new()),
            active_maintenance: Mutex::new(HashMap::new()),
            candidate_reviews_changed: Arc::new(Notify::new()),
            due_work,
            changed_workspaces: Default::default(),
            live_approvals,
            recovery_status: Mutex::new(HashMap::new()),
            input_delivery_blockers: Mutex::new(HashMap::new()),
            orphan_changes: tokio::sync::broadcast::channel(1024).0,
            delta_seq: std::sync::atomic::AtomicU64::new(0),
            observed_leases: Mutex::new(HashMap::new()),
            #[cfg(all(
                feature = "local-daily",
                target_os = "macos",
                not(feature = "local-acceptance")
            ))]
            manual_sends: Default::default(),
            in_flight_retries: Mutex::new(HashSet::new()),
            workspace_locks: Mutex::new(HashMap::new()),
            wakes: Mutex::new(WorkspaceWakes::default()),
            heartbeat_paused_inputs: Mutex::new(HashSet::new()),
            yielded_until: Mutex::new(HashMap::new()),
            webhook_sources,
            loop_cancel: Mutex::new(None),
            owner_epoch: format!("host-{}-{}", std::process::id(), uuid::Uuid::new_v4()),
            user_stopped_workspaces: Mutex::new(HashSet::new()),
            steer_interrupt_workspaces: Mutex::new(HashSet::new()),
            reconciled_startup_slots: Mutex::new(HashSet::new()),
            presence: presence::Presence::new(),
            presence_observation: Mutex::new(()),
            interaction_models: Mutex::new(None),
            attention_expiries: Mutex::new(HashMap::new()),
            #[cfg(test)]
            lose_next_handoff: Default::default(),
            #[cfg(test)]
            model_publish_notices: AtomicUsize::new(0),
            #[cfg(test)]
            single_tick_count: AtomicUsize::new(0),
        })
    }

    /// One lightweight conversation refresh after a durable index publish.
    /// The callback runs on the index thread and must not read the model.
    pub(crate) fn watch_published_interaction_models(self: &Arc<Self>) {
        let runtime = Arc::downgrade(self);
        let subscription =
            peer_store::subscribe_interaction_model_published(move |workspace, _version| {
                let Some(runtime) = runtime.upgrade() else {
                    return;
                };
                if runtime.host.profiles().read(workspace).is_none() {
                    return;
                }
                #[cfg(test)]
                runtime
                    .model_publish_notices
                    .fetch_add(1, Ordering::Relaxed);
                runtime.emit_conversation_changed(workspace, None);
            });
        *self
            .interaction_models
            .lock()
            .unwrap_or_else(|error| error.into_inner()) = Some(subscription);
    }

    pub(crate) fn watch_memory_policy_files(self: &Arc<Self>, shutdown: CancellationToken) {
        store_wake::spawn_memory_policy_watcher(Arc::clone(self), shutdown);
    }

    pub(crate) fn is_yield_cooled_down(&self, workspace_id: &str) -> bool {
        let now = tokio::time::Instant::now();
        let Ok(mut guard) = self.yielded_until.lock() else {
            return false;
        };
        guard.retain(|_, until| *until > now);
        guard.get(workspace_id).is_some_and(|until| *until > now)
    }

    fn mark_yielded(&self, workspace_id: &str) {
        if let Ok(mut guard) = self.yielded_until.lock() {
            guard.insert(
                workspace_id.to_owned(),
                tokio::time::Instant::now() + HOST_LEASE_YIELD_COOLDOWN,
            );
        }
    }

    pub fn clear_yield_cooldown(&self, workspace_id: &str) {
        if let Ok(mut guard) = self.yielded_until.lock() {
            guard.remove(workspace_id);
        }
    }

    pub fn host(&self) -> &Arc<NativeProjectHost> {
        &self.host
    }

    pub fn is_enabled(&self) -> bool {
        self.enabled.load(Ordering::SeqCst)
    }

    pub(crate) fn workspace_lock(&self, workspace_id: &str) -> Arc<AsyncMutex<()>> {
        let mut guard = self
            .workspace_locks
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        Arc::clone(
            guard
                .entry(workspace_id.to_owned())
                .or_insert_with(|| Arc::new(AsyncMutex::new(()))),
        )
    }

    pub fn try_begin_retry(&self, workspace_id: &str, turn_id: &str) -> bool {
        let key = format!("{workspace_id}:{turn_id}");
        self.in_flight_retries
            .lock()
            .map(|mut g| g.insert(key))
            .unwrap_or(false)
    }

    pub fn finish_retry(&self, workspace_id: &str, turn_id: &str) {
        let key = format!("{workspace_id}:{turn_id}");
        if let Ok(mut g) = self.in_flight_retries.lock() {
            g.remove(&key);
        }
    }

    pub fn input_delivery_blocker(&self, workspace_id: &str) -> Option<InputDeliveryBlocker> {
        let stored = self
            .input_delivery_blockers
            .lock()
            .ok()?
            .get(workspace_id)
            .cloned();
        let lease = match self.host.active_lease(workspace_id) {
            Ok(lease) => lease,
            Err(error) => {
                return Some(InputDeliveryBlocker::new(
                    InputDeliveryStage::Lease,
                    error.code,
                    None,
                ));
            }
        };
        if let Some(owner) = lease.filter(|owner| owner.host_id != self.host.host_id()) {
            let probe = self.host.inputs().pending_probe(workspace_id);
            if probe != PendingProbe::Empty {
                let current = InputDeliveryBlocker::held(owner.surface, probe.count());
                return stored
                    .filter(|value| value.same_condition(&current))
                    .or(Some(current));
            }
        }
        stored.filter(|blocker| !blocker.held_by_other_host)
    }

    pub fn input_delivery_blocker_for(
        &self,
        workspace_id: &str,
        thread: &peer_project_agent::matter::ConversationThreadTarget,
    ) -> Option<InputDeliveryBlocker> {
        self.input_delivery_blocker(workspace_id)
            .or_else(|| self.host.input_failure_hold(workspace_id, thread))
    }

    fn set_delivery_blocker(&self, workspace_id: &str, blocker: InputDeliveryBlocker) {
        let mut blockers = self
            .input_delivery_blockers
            .lock()
            .unwrap_or_else(|err| err.into_inner());
        if blockers
            .get(workspace_id)
            .is_some_and(|previous| previous.same_condition(&blocker))
        {
            return;
        }
        blockers.insert(workspace_id.to_owned(), blocker);
        drop(blockers);
        self.emit_changed(vec![workspace_id.to_owned()]);
    }

    pub(crate) fn report_input_queue_error(&self, workspace_id: &str, code: &str) {
        self.block_delivery(workspace_id, InputDeliveryStage::Queue, code);
    }

    fn block_delivery(&self, workspace_id: &str, stage: InputDeliveryStage, code: &str) {
        self.set_delivery_blocker(
            workspace_id,
            InputDeliveryBlocker::new(
                stage,
                code,
                self.host.inputs().pending_probe(workspace_id).count(),
            ),
        );
    }

    fn clear_delivery_blocker(&self, workspace_id: &str, stages: &[InputDeliveryStage]) {
        let mut blockers = self
            .input_delivery_blockers
            .lock()
            .unwrap_or_else(|err| err.into_inner());
        if blockers
            .get(workspace_id)
            .is_some_and(|blocker| stages.contains(&blocker.stage))
        {
            blockers.remove(workspace_id);
            drop(blockers);
            self.emit_changed(vec![workspace_id.to_owned()]);
        }
    }

    fn observe_delivery_lease(&self, workspace_id: &str) {
        let Ok(current) = self.host.active_lease(workspace_id) else {
            return;
        };
        self.observe_lease_record(workspace_id, current);
    }

    fn observe_lease_record(
        &self,
        workspace_id: &str,
        current: Option<peer_protocol::HostLeaseRecord>,
    ) {
        let mut observed = self
            .observed_leases
            .lock()
            .unwrap_or_else(|err| err.into_inner());
        let previous = observed.get(workspace_id);
        let changed = match (previous, current.as_ref()) {
            (Some(a), Some(b)) => {
                a.host_id != b.host_id || a.surface != b.surface || a.acquired_at != b.acquired_at
            }
            (None, None) => false,
            _ => true,
        };
        if changed {
            if let Some(owner) = &current {
                observed.insert(workspace_id.to_owned(), owner.clone());
            } else {
                observed.remove(workspace_id);
            }
        }
        drop(observed);
        if changed {
            // Readiness belongs to one writer generation. Reacquisition must
            // replay the wait outboxes even if the old owner was ready.
            if let Ok(mut status) = self.recovery_status.lock() {
                status.remove(workspace_id);
            }
            self.emit_changed(vec![workspace_id.to_owned()]);
        }
        if let Some(owner) = current.filter(|owner| owner.host_id != self.host.host_id()) {
            let probe = self.host.inputs().pending_probe(workspace_id);
            if probe != PendingProbe::Empty {
                self.set_delivery_blocker(
                    workspace_id,
                    InputDeliveryBlocker::held(owner.surface, probe.count()),
                );
                return;
            }
        }
        if self.input_delivery_blockers.lock().is_ok_and(|blockers| {
            blockers
                .get(workspace_id)
                .is_some_and(|blocker| blocker.held_by_other_host)
        }) {
            self.clear_delivery_blocker(workspace_id, &[InputDeliveryStage::Lease]);
        }
    }

    pub fn set_recovery_ready(&self, workspace_id: &str) {
        if let Ok(mut g) = self.recovery_status.lock() {
            let previous = g.insert(workspace_id.to_owned(), json!({ "status": "ready" }));
            if previous.is_none_or(|v| v["status"] != "ready") {
                peer_project_agent::orchestration::services::event_waits::recovery::ready(
                    self.host.data_home(),
                    workspace_id,
                );
                let _ = self
                    .orphan_changes
                    .send(OrphanSignal::Restore(workspace_id.to_owned()));
                self.due_work.notify_one();
            }
        }
    }

    fn set_recovery_failed(&self, workspace_id: &str, err: &ProjectError) {
        if let Ok(mut g) = self.recovery_status.lock() {
            g.insert(
                workspace_id.to_owned(),
                json!({
                    "status": "failed",
                    "error": err.code,
                }),
            );
        }
    }

    pub fn is_workspace_ready(&self, workspace_id: &str) -> bool {
        self.recovery_status
            .lock()
            .ok()
            .and_then(|g| g.get(workspace_id).map(|v| v["status"] == "ready"))
            .unwrap_or(false)
            || self
                .host
                .recovery()
                .is_ready(workspace_id, self.host.holds_lease(workspace_id))
    }

    pub fn emit_changed(&self, workspace_ids: Vec<String>) {
        self.due_work.notify_one();
        self.emit_workspace_changes(workspace_ids, false);
    }

    pub fn emit_memory_policy_changed(&self, workspace_ids: Vec<String>) {
        self.emit_workspace_changes(workspace_ids, true);
    }

    pub(crate) fn read_recovery_status(&self, workspace_id: &str) -> Option<Value> {
        self.recovery_status
            .lock()
            .ok()
            .and_then(|g| g.get(workspace_id).cloned())
    }

    /// Schedule a lightweight push notification when a workspace's attention item
    /// expires (replaces Electron `project-agent/attention-expiry.mjs`).
    pub(crate) fn observe_attention_expiry(
        self: &Arc<Self>,
        workspace_id: &str,
        expires_at: Option<&str>,
    ) {
        if workspace_id.is_empty() {
            return;
        }
        let now_ms = peer_project_agent::parse_iso_ms(&now_iso()).unwrap_or(0);
        let mut emit_now = false;
        let next_cancel = {
            let mut map = self
                .attention_expiries
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if let Some((prev_exp, _)) = map.get(workspace_id)
                && expires_at == Some(prev_exp.as_str())
            {
                return;
            }
            if let Some((prev_exp, prev_tok)) = map.remove(workspace_id) {
                prev_tok.cancel();
                if peer_project_agent::parse_iso_ms(&prev_exp).is_some_and(|at| at <= now_ms) {
                    emit_now = true;
                }
            }
            if let Some(exp) = expires_at
                && let Some(at_ms) = peer_project_agent::parse_iso_ms(exp)
                && at_ms > now_ms
            {
                let delay_ms = (at_ms - now_ms).min(i32::MAX as i64) as u64;
                let tok = self.peer.shutdown_child_token();
                map.insert(workspace_id.to_owned(), (exp.to_owned(), tok.clone()));
                Some((exp.to_owned(), delay_ms, tok))
            } else {
                None
            }
        };
        if emit_now {
            self.emit_changed(vec![workspace_id.to_owned()]);
            self.emit_conversation_changed(workspace_id, None);
        }
        if let Some((expected_exp, delay_ms, tok)) = next_cancel {
            let weak = Arc::downgrade(self);
            let ws = workspace_id.to_owned();
            self.spawner.spawn_send(async move {
                tokio::select! {
                    biased;
                    _ = tok.cancelled() => return,
                    _ = tokio::time::sleep(Duration::from_millis(delay_ms)) => {}
                }
                let Some(rt) = weak.upgrade() else {
                    return;
                };
                let still_current = {
                    let mut map = rt
                        .attention_expiries
                        .lock()
                        .unwrap_or_else(|e| e.into_inner());
                    if map.get(&ws).is_some_and(|(cur, _)| cur == &expected_exp) {
                        map.remove(&ws);
                        true
                    } else {
                        false
                    }
                };
                if still_current {
                    let cur_ms = peer_project_agent::parse_iso_ms(&now_iso()).unwrap_or(0);
                    let target_ms = peer_project_agent::parse_iso_ms(&expected_exp).unwrap_or(0);
                    if cur_ms < target_ms {
                        rt.observe_attention_expiry(&ws, Some(&expected_exp));
                    } else {
                        rt.emit_changed(vec![ws.clone()]);
                        rt.emit_conversation_changed(&ws, None);
                    }
                }
            });
        }
    }

    pub(crate) fn retain_attention_expiries(&self, active_workspace_ids: &[String]) {
        let keep: HashSet<&str> = active_workspace_ids.iter().map(String::as_str).collect();
        let mut map = self
            .attention_expiries
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        map.retain(|ws, (_, tok)| {
            if keep.contains(ws.as_str()) {
                true
            } else {
                tok.cancel();
                false
            }
        });
    }

    fn emit_workspace_changes(&self, workspace_ids: Vec<String>, memory_policy_changed: bool) {
        if workspace_ids.is_empty() {
            return;
        }
        let peer = self.peer.clone();
        if memory_policy_changed {
            self.spawner.spawn_send(async move {
                let event = peer_contract::events::BotChanged {
                    workspace_ids,
                    memory_policy_changed: Some(true),
                    ..Default::default()
                };
                let _ = peer
                    .emit::<peer_contract::registry::ProjectBotChanged>(event)
                    .await;
            });
            return;
        }
        // A burst of invalidations needs a single directory refresh. Drain before
        // sending so a concurrent write can always schedule the next refresh.
        let pending = self.changed_workspaces.clone();
        {
            let mut ids = pending.lock().unwrap_or_else(|e| e.into_inner());
            let schedule = ids.is_empty();
            ids.extend(workspace_ids);
            if !schedule {
                return;
            }
        }
        self.spawner.spawn_send(async move {
            tokio::task::yield_now().await;
            let ids = std::mem::take(&mut *pending.lock().unwrap_or_else(|e| e.into_inner()));
            let event = peer_contract::events::BotChanged {
                workspace_ids: ids.into_iter().collect(),
                ..Default::default()
            };
            let _ = peer
                .emit::<peer_contract::registry::ProjectBotChanged>(event)
                .await;
        });
    }

    pub(crate) fn wake_after_answered_gate(&self, workspace_id: &str, gate_id: &str) {
        if gate_id.is_empty() {
            return;
        }
        let Ok(k) = peer_store::matter::v10::MatterKernelV10::open_live(&self.data_home) else {
            return;
        };
        let Ok(Some(target)) = k.read_answered_gate_wake_target(workspace_id, gate_id) else {
            return;
        };
        drop(k);
        let _ = self
            .host
            .wake_main_bot_for_gate(workspace_id, &target, false);
    }

    pub(crate) fn wake_after_answered_decision(&self, workspace_id: &str, receipt: &Value) {
        let Some(matter_id) = receipt["matterId"].as_str().filter(|s| !s.is_empty()) else {
            return;
        };
        let Some(receipt_id) = receipt["answerReceiptId"]
            .as_str()
            .filter(|s| !s.is_empty())
        else {
            return;
        };
        let request_id = receipt["activity"]["payload"]["requestId"]
            .as_str()
            .unwrap_or("decision");
        let summary = receipt["activity"]["body"]
            .as_str()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or("Owner responded to decision.");
        let _ = self.host.wake_main_bot_for_decision(
            workspace_id,
            matter_id,
            request_id,
            receipt_id,
            summary,
        );
    }

    pub(crate) fn finalization_claimed(self: &Arc<Self>, workspace: &str, receipt: &Value) {
        self.emit_matter_changed(
            workspace,
            receipt["matterId"].as_str().unwrap_or_default(),
            receipt["revision"].as_u64().unwrap_or_default(),
        );
        self.emit_changed(vec![workspace.to_owned()]);
        self.resume_workspace(workspace);
    }

    pub fn emit_matter_changed(&self, workspace: &str, matter: &str, revision: u64) {
        if workspace.trim().is_empty() || matter.trim().is_empty() {
            return;
        }
        let _ = self.orphan_changes.send(OrphanSignal::Changed(
            workspace.to_owned(),
            matter.to_owned(),
        ));
        let seq = self.delta_seq.fetch_add(1, Ordering::Relaxed) + 1;
        let peer = self.peer.clone();
        let payload = peer_contract::wire::MatterChanged {
            workspace_id: workspace.into(),
            matter_id: matter.into(),
            revision,
            seq: Some(seq),
        };
        self.spawner.spawn_send(async move {
            let _ = peer
                .emit::<peer_contract::registry::ProjectMatterChanged>(payload)
                .await;
        });
    }

    pub(crate) fn emit_vault_changed(&self, event: peer_contract::events::VaultChanged) {
        let peer = self.peer.clone();
        self.spawner.spawn_send(async move {
            let _ = peer
                .emit::<peer_contract::registry::VaultChangedSpec>(event)
                .await;
        });
    }

    pub(crate) fn emit_bot_teams_changed(&self, revision: u64) {
        let peer = self.peer.clone();
        self.spawner.spawn_send(async move {
            let _ = peer
                .emit::<peer_contract::registry::WorkspaceBotTeamsChanged>(
                    peer_contract::events::Revision { revision },
                )
                .await;
        });
    }

    pub fn emit_page_updated(&self, update: peer_protocol::pages::PageUpdated) {
        let peer = self.peer.clone();
        self.spawner.spawn_send(async move {
            let _ = peer
                .emit::<peer_contract::registry::PageUpdated>(update)
                .await;
        });
    }

    pub fn emit_conversation_changed(&self, workspace_id: &str, conversation_id: Option<&str>) {
        let peer = self.peer.clone();
        let ws = workspace_id.to_owned();
        let cid = conversation_id.map(str::to_owned);
        self.spawner.spawn_send(async move {
            let _ = peer
                .emit::<peer_contract::registry::ProjectBotConversationChanged>(
                    peer_contract::wire::ConversationChanged {
                        workspace_id: ws,
                        conversation_id: cid,
                    },
                )
                .await;
        });
    }

    pub fn emit_obligation_grants(&self, event: peer_contract::events::Grants) {
        let peer = self.peer.clone();
        self.spawner.spawn_send(async move {
            let _ = peer
                .emit::<peer_contract::registry::ProjectBotObligationGrants>(event)
                .await;
        });
    }

    pub fn emit_worker_queue_delta(
        &self,
        delta: peer_contract::worker_delivery::QueueDeltaNotification,
    ) {
        let peer = self.peer.clone();
        self.spawner.spawn_send(async move {
            let _ = peer
                .emit::<peer_contract::registry::WorkerQueueDelta>(delta)
                .await;
        });
    }

    pub(crate) fn owner_epoch(&self) -> &str {
        &self.owner_epoch
    }

    pub(crate) fn has_live_foreground_slot_in_memory(&self, workspace_id: &str) -> bool {
        if self
            .active_turns
            .lock()
            .is_ok_and(|turns| turns.contains_key(workspace_id))
        {
            return true;
        }
        self.parked_turns.contains(workspace_id)
    }

    pub(crate) fn take_user_stopped(&self, workspace_id: &str) -> bool {
        self.user_stopped_workspaces
            .lock()
            .is_ok_and(|mut set| set.remove(workspace_id))
    }

    pub(crate) fn take_steer_interrupt(&self, workspace_id: &str) -> bool {
        self.steer_interrupt_workspaces
            .lock()
            .is_ok_and(|mut set| set.remove(workspace_id))
    }

    pub(crate) fn notify_due_work_and_wake(self: &Arc<Self>, workspace_id: &str) {
        self.due_work.notify_one();
        self.wake_workspace(workspace_id);
    }

    pub(crate) fn reconcile_startup_slots_once(self: &Arc<Self>, workspace_id: &str) {
        let first_time = self
            .reconciled_startup_slots
            .lock()
            .is_ok_and(|mut set| set.insert(workspace_id.to_owned()));
        if first_time
            && crate::worker_delivery_rpc::reconcile_workspace_startup_slots(self, workspace_id)
                .is_err()
            && let Ok(mut set) = self.reconciled_startup_slots.lock()
        {
            // Failed admission is not a completed startup pass. A later
            // activation of this workspace must still be able to reconcile.
            set.remove(workspace_id);
        }
    }

    pub(crate) fn is_main_chat_turn_active(
        &self,
        workspace_id: &str,
        conversation_id: Option<&str>,
    ) -> bool {
        if self.has_live_foreground_slot_in_memory(workspace_id) {
            return true;
        }
        if self
            .host
            .runner()
            .activity_for(workspace_id)
            .is_some_and(|act| act.finished_at.is_none())
        {
            return true;
        }
        peer_store::matter::v10::actor_for(&self.data_home)
            .ok()
            .and_then(|actor| {
                actor
                    .has_active_foreground_attempt(workspace_id, conversation_id)
                    .ok()
            })
            .unwrap_or(false)
    }

    pub(crate) fn stop_active_workspace_turn(&self, workspace_id: &str) {
        if let Ok(mut set) = self.steer_interrupt_workspaces.lock() {
            set.insert(workspace_id.to_owned());
        }
        if let Ok(turns) = self.active_turns.lock()
            && let Some(entry) = turns.get(workspace_id)
        {
            entry.cancel.cancel();
        }
    }

    pub async fn configure(self: &Arc<Self>, params: Value) -> Result<Value, String> {
        let enabled = params
            .get("enabled")
            .and_then(Value::as_bool)
            .ok_or_else(|| "enabled boolean required".to_owned())?;

        if let Ok(mut st) = self.settings.lock() {
            if let Some(p) = params.get("proactivity").and_then(Value::as_str) {
                st.proactivity = p.to_owned();
            }
            if let Some(c) = params.get("concurrency").and_then(Value::as_u64) {
                st.concurrency = usize::try_from(c).ok().filter(|n| *n > 0);
            }
            if let Some(hb) = params.get("heartbeatIntervalMs").and_then(Value::as_u64) {
                st.heartbeat_interval_ms = hb.clamp(50, 60_000);
            }
        }
        if let Some(ir_enabled) = params.get("interactiveResults").and_then(Value::as_bool) {
            self.host.set_interactive_enabled_override(Some(ir_enabled));
        }

        if let Some(workspaces) = params.get("workspaces").and_then(Value::as_array) {
            for item in workspaces {
                let managed = item.get("managed").and_then(Value::as_bool) == Some(true);
                let name = item
                    .get("name")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                if let Some(existing_id) = item
                    .get("id")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    && let Ok(Some(existing)) = self.host.registry().get(existing_id)
                {
                    let _ = self.host.ensure_bot(&existing.workspace_id, managed, name);
                    continue;
                }
                let Some(path_str) = item
                    .as_str()
                    .or_else(|| item.get("path").and_then(Value::as_str))
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                else {
                    continue;
                };
                if let Ok(entry) = self.host.registry().register(path_str, None) {
                    let _ = self.host.ensure_bot(&entry.workspace_id, managed, name);
                }
            }
        }

        if !enabled {
            self.disable_and_drain().await;
            return Ok(self.status(None));
        }

        let start_token = {
            let _wakes = self.wakes.lock().unwrap_or_else(|e| e.into_inner());
            if self.enabled.swap(true, Ordering::SeqCst) {
                None
            } else {
                let token = self.peer.shutdown_child_token();
                *self.loop_cancel.lock().unwrap_or_else(|e| e.into_inner()) = Some(token.clone());
                Some(token)
            }
        };
        if let Some(token) = start_token {
            self.start_loops(token);
        }
        let (tx, rx) = tokio::sync::oneshot::channel();
        let rt = Arc::clone(self);
        let preloaded = if self
            .spawner
            .spawn(move |_guard| {
                tokio::task::spawn_local(async move {
                    let profiles = rt.reconcile_all_active_bots().await;
                    let _ = tx.send(profiles);
                });
            })
            .is_ok()
        {
            rx.await.ok()
        } else {
            None
        };
        Ok(self.status_with_profiles(None, preloaded.as_deref()))
    }

    fn active_profiles(&self) -> Vec<peer_project_agent::BotProfile> {
        self.host
            .profiles()
            .list_workspace_ids()
            .into_iter()
            .filter_map(|id| {
                self.host
                    .profiles()
                    .read(&id)
                    .filter(peer_project_agent::BotProfile::is_active)
            })
            .collect()
    }

    pub fn status(&self, workspace_id: Option<&str>) -> Value {
        self.status_with_profiles(workspace_id, None)
    }

    fn status_with_profiles(
        &self,
        workspace_id: Option<&str>,
        preloaded: Option<&[peer_project_agent::BotProfile]>,
    ) -> Value {
        let target_ids: Vec<String> = match workspace_id {
            Some(ws) if is_valid_workspace_id(ws) => vec![ws.to_owned()],
            _ => match preloaded {
                Some(profiles) => profiles.iter().map(|p| p.workspace_id.clone()).collect(),
                None => self
                    .active_profiles()
                    .into_iter()
                    .map(|p| p.workspace_id)
                    .collect(),
            },
        };
        let owned = self.host.owned_workspaces();
        let recovery_map = self
            .recovery_status
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default();
        let mut activities = serde_json::Map::new();
        let mut agent_statuses = serde_json::Map::new();
        let mut recovery_attention = serde_json::Map::new();
        let mut rec_out = serde_json::Map::new();
        let mut blockers = serde_json::Map::new();
        for ws in &target_ids {
            if let Some(blocker) = self.input_delivery_blocker_for(
                ws,
                &peer_project_agent::matter::ConversationThreadTarget::MainChat,
            ) {
                blockers.insert(ws.clone(), json!(blocker));
            }
            if let Some(act) = self.host.runner().activity_for(ws)
                && let Ok(v) = serde_json::to_value(act)
            {
                activities.insert(ws.clone(), v);
            }
            if let Some(st) = self.host.runner().status_for(ws) {
                agent_statuses.insert(ws.clone(), json!(st));
            }
            recovery_attention.insert(
                ws.clone(),
                json!(needs_recovery_attention(&self.data_home, ws)),
            );
            if let Some(rec) = recovery_map.get(ws) {
                rec_out.insert(ws.clone(), rec.clone());
            }
        }
        json!({
            "ok": true,
            "enabled": self.is_enabled(),
            "hostId": self.host.host_id(),
            "surface": match self.host.host_identity().surface() {
                HostSurface::Desktop => "desktop",
                HostSurface::Tui => "tui",
            },
            "interactiveResultsEnabled": self.host.is_interactive_publishing_available(),
            "ownedWorkspaces": owned,
            "recoveryStatus": rec_out,
            "inputDeliveryBlockers": blockers,
            "activities": activities,
            "agentStatuses": agent_statuses,
            "recoveryAttention": recovery_attention,
        })
    }

    pub(crate) fn install_group_listener(self: &Arc<Self>) {
        let owner = Arc::downgrade(self);
        self.host.set_group_listener(Some(Arc::new(move |id, wake| {
            if let Some(runtime) = owner.upgrade() {
                runtime.group_committed(id, wake)
            }
        })));
    }
    fn install_matter_listener(self: &Arc<Self>) {
        let rt_matter = Arc::downgrade(self);
        self.host.set_matter_changed_listener(Some(Arc::new(
            move |workspace, matter, revision| {
                if let Some(runtime) = rt_matter.upgrade() {
                    runtime.emit_matter_changed(workspace, matter, revision);
                    runtime.emit_changed(vec![workspace.to_owned()]);
                    runtime.due_work.notify_one();
                    runtime.emit_conversation_changed(workspace, None);
                }
            },
        )));
    }

    fn start_loops(self: &Arc<Self>, cancel: CancellationToken) {
        crate::control::start_domains(self, &cancel);
        let (forwarder, rx) = activity::Forwarder::new();
        let producer = forwarder.clone();
        let rt_activity = Arc::downgrade(self);
        type ObservedTurnEdges =
            HashMap<String, (String, peer_store::matter::v11::ExecutionSlotPhase, bool)>;
        let observed_edges: Arc<Mutex<ObservedTurnEdges>> = Arc::new(Mutex::new(HashMap::new()));
        self.host
            .runner()
            .set_activity_listener(Some(Arc::new(move |activity, status| {
                if let Some(rt) = rt_activity.upgrade() {
                    let terminal = activity.finished_at.is_some()
                        || matches!(
                            activity.phase.as_str(),
                            "done" | "error" | "stopped" | "disposed" | "cancelled" | "canceled"
                        );
                    let is_main_chat = !activity.workspace_id.is_empty()
                        && !activity.conversation_id.is_empty()
                        && !rt.host.is_candidate_review_active(
                            &activity.workspace_id,
                            &activity.conversation_id,
                        );
                    if is_main_chat {
                        if terminal {
                            if let Ok(mut map) = observed_edges.lock() {
                                map.remove(&activity.workspace_id);
                            }
                        } else {
                            let phase = if activity.phase == "awaiting_permission" {
                                peer_store::matter::v11::ExecutionSlotPhase::AwaitingApproval
                            } else {
                                peer_store::matter::v11::ExecutionSlotPhase::StreamingOrTools
                            };
                            let has_text = !activity.reply_text.trim().is_empty();
                            let edge = (activity.turn_id.clone(), phase, has_text);
                            let changed = observed_edges.lock().is_ok_and(|mut map| {
                                if map.get(&activity.workspace_id) == Some(&edge) {
                                    false
                                } else {
                                    map.insert(activity.workspace_id.clone(), edge);
                                    true
                                }
                            });
                            if changed {
                                let rt_edge = Arc::clone(&rt);
                                let ws = activity.workspace_id.clone();
                                let cid = activity.conversation_id.clone();
                                let tid = activity.turn_id.clone();
                                rt.spawner.spawn_send(async move {
                                    if has_text {
                                        crate::worker_delivery_rpc::mark_main_chat_visible_text(
                                            &rt_edge,
                                            &ws,
                                            &cid,
                                            Some(tid),
                                        );
                                    } else {
                                        crate::worker_delivery_rpc::sync_main_chat_slot(
                                            &rt_edge,
                                            &ws,
                                            &cid,
                                            phase,
                                            Some(tid),
                                            Some(false),
                                        );
                                    }
                                });
                            }
                        }
                    }
                }
                producer.submit(activity, status)
            })));
        self.spawner
            .spawn_send(forwarder.run(rx, self.peer.clone(), cancel.clone()));
        let rt_consumed = Arc::downgrade(self);
        self.host.set_inputs_consumed_listener(Some(Arc::new(
            move |workspace_id: &str, conv_id: &str, _count: usize| {
                if let Some(rt) = rt_consumed.upgrade() {
                    rt.emit_conversation_changed(workspace_id, Some(conv_id));
                    rt.emit_changed(vec![workspace_id.to_owned()]);
                }
            },
        )));
        self.install_matter_listener();
        self.start_due_work(cancel.clone());
        // Heartbeat / yield monitor + periodic maintenance loop
        let rt_hb = Arc::clone(self);
        let cancel_hb = cancel;
        let hb_ms = self
            .settings
            .lock()
            .map(|s| s.heartbeat_interval_ms)
            .unwrap_or(HEARTBEAT_INTERVAL.as_millis() as u64);
        let _ = self.spawner.spawn(move |_guard| {
            tokio::task::spawn_local(async move {
                let period = Duration::from_millis(hb_ms);
                let mut next = tokio::time::Instant::now() + period;
                let mut tick_count: u64 = 0;
                let mut heartbeat = None;
                loop {
                    tokio::select! {
                        biased;
                        _ = cancel_hb.cancelled() => break,
                        _ = tokio::time::sleep_until(next) => {
                            next = tokio::time::Instant::now() + period;
                            if !rt_hb.is_enabled() {
                                break;
                            }
                            tick_count += 1;
                            rt_hb.heartbeat_pass(&mut heartbeat).await;
                            if tick_count.is_multiple_of(MAINTENANCE_TICKS) {
                                rt_hb.run_maintenance_pass(&cancel_hb, &now_iso(), heartbeat.as_mut());
                                peer_store::shrink_idle_memory(&rt_hb.data_home);
                                tokio::task::spawn_local(async {
                                    let _ = peer_runtime::harness::RuntimePool::global()
                                        .check_idle_memory_pressure()
                                        .await;
                                });
                            }
                        }
                    }
                }
            });
        });
    }

    fn active_bots_for_startup(
        &self,
        profiles: &[peer_project_agent::BotProfile],
    ) -> HashSet<String> {
        if !self.webhook_sources.is_empty() {
            return profiles.iter().map(|p| p.workspace_id.clone()).collect();
        }
        let mut due = if self
            .data_home
            .join(peer_store::matter::MATTER_DATABASE)
            .exists()
        {
            match peer_store::matter::v10::MatterKernelV10::open_live_readonly(&self.data_home)
                .and_then(|k| k.scopes_with_active_obligations())
            {
                Ok(scopes) => scopes,
                Err(error) => {
                    eprintln!(
                        "project-host startup active-obligation scan failed, falling back to all active bots: {error:?}"
                    );
                    return profiles.iter().map(|p| p.workspace_id.clone()).collect();
                }
            }
        } else {
            HashSet::new()
        };
        let now_ms = peer_project_agent::parse_iso_ms(&now_iso()).unwrap_or(0);
        for profile in profiles {
            let ws = &profile.workspace_id;
            if due.contains(ws) {
                continue;
            }
            // In a new isolated desktop the first message is admitted by
            // the same fenced writer as subsequent queue actions. The global
            // workspace is already open, even when its inbox is still empty.
            // Run normal lease acquisition and recovery, never mark it ready here.
            let open_global = cfg!(any(feature = "local-acceptance", feature = "local-daily"))
                && profile.is_global()
                && profile.registration_id.is_some();
            if open_global || self.host.holds_lease(ws)
                || self.has_pending_wake(ws)
                || self.host.inbox().has_pending(ws)
                || self.host.supervisor().has_queued_worker(ws)
                || self
                    .host
                    .supervisor()
                    .has_due_coordination_wakes(ws, now_ms)
                || self.host.has_due_delivery(ws, now_ms)
                || peer_project_agent::read_persisted_obligation_grants(&self.data_home, ws)
                    .is_ok_and(|grants| !grants.is_empty())
            {
                due.insert(ws.clone());
            }
        }
        due
    }

    async fn reconcile_all_active_bots(self: &Arc<Self>) -> Vec<peer_project_agent::BotProfile> {
        use futures_util::stream::{FuturesUnordered, StreamExt};
        const MAX_CONCURRENT_RECONCILE: usize = 4;

        let profiles = self.active_profiles();
        let due = self.active_bots_for_startup(&profiles);
        let pending: Vec<String> = profiles
            .iter()
            .map(|p| p.workspace_id.clone())
            .filter(|ws| due.contains(ws))
            .collect();
        if pending.is_empty() {
            return profiles;
        }
        let mut changed_ws = Vec::new();
        let mut in_flight = FuturesUnordered::new();
        let mut iter = pending.into_iter();
        loop {
            while in_flight.len() < MAX_CONCURRENT_RECONCILE {
                if !self.is_enabled() {
                    break;
                }
                let Some(ws_id) = iter.next() else {
                    break;
                };
                let rt = Arc::clone(self);
                let cancel = self
                    .loop_cancel
                    .lock()
                    .ok()
                    .and_then(|g| g.clone())
                    .unwrap_or_else(|| self.peer.shutdown_child_token());
                in_flight.push(async move {
                    if rt.ensure_workspace_ready(&ws_id, &cancel).await {
                        rt.host.settle_worker_matter_async(&ws_id, &cancel).await;
                        rt.reconcile_startup_slots_once(&ws_id);
                        rt.due_work.notify_one();
                        if rt.has_pending_wake(&ws_id) {
                            rt.wake_workspace(&ws_id);
                        }
                        Some(ws_id)
                    } else {
                        None
                    }
                });
            }
            let Some(result) = in_flight.next().await else {
                break;
            };
            if let Some(ws_id) = result {
                changed_ws.push(ws_id);
            }
        }
        if !changed_ws.is_empty() {
            self.emit_changed(changed_ws);
        }
        profiles
    }

    async fn ensure_workspace_ready(&self, workspace_id: &str, cancel: &CancellationToken) -> bool {
        if self.is_yield_cooled_down(workspace_id) {
            self.observe_delivery_lease(workspace_id);
            return false;
        }
        let lease = self.host.ensure_lease(workspace_id);
        self.observe_delivery_lease(workspace_id);
        let acquired = match lease {
            Ok(LeaseStatus::Acquired { .. }) => true,
            Ok(LeaseStatus::HeldByOther(_)) => false,
            Err(err) => {
                self.set_recovery_failed(workspace_id, &err);
                self.block_delivery(workspace_id, InputDeliveryStage::Lease, err.code);
                return false;
            }
        };
        if !acquired {
            return false;
        }
        if !self.webhook_sources.is_empty() {
            let token = self.loop_cancel.lock().ok().and_then(|slot| slot.clone());
            if let Some(token) = token {
                peer_project_agent::orchestration::services::event_waits::webhook::activate(
                    &self.host,
                    &self.webhook_sources,
                    workspace_id,
                    &token,
                )
                .await;
            }
        }
        self.clear_delivery_blocker(workspace_id, &[InputDeliveryStage::Lease]);
        if let PendingProbe::Blocked { code } = self.host.inputs().pending_probe(workspace_id) {
            self.block_delivery(workspace_id, InputDeliveryStage::Queue, code);
            return false;
        }
        if !self
            .host
            .recovery()
            .is_ready(workspace_id, self.host.holds_lease(workspace_id))
        {
            match self
                .host
                .recover_workspace_barrier(workspace_id, cancel)
                .await
            {
                Ok(diag) => {
                    self.set_recovery_ready(workspace_id);
                    for grant in diag.resolved_grants {
                        crate::obligation_log::append_obligation_log(
                            &self.data_home,
                            &json!({
                                "event": "auto_resolved_zero_effect_grant",
                                "workspaceId": workspace_id,
                                "grantId": grant.grant_id,
                                "reason": grant.reasons,
                            }),
                        );
                        self.emit_obligation_grants(peer_contract::events::Grants {
                            workspace_id: workspace_id.to_owned(),
                            turn_id: None,
                            grant_id: Some(grant.grant_id),
                            decision: Some("auto_resolved".into()),
                            session_id: None,
                        });
                    }
                    for op in diag.reconciled_control_ops {
                        crate::obligation_log::append_obligation_log(
                            &self.data_home,
                            &json!({
                                "event": "reconciled_orphaned_control_operation",
                                "workspaceId": workspace_id,
                                "method": op.method,
                                "operationId": op.operation_id,
                                "subjectId": op.subject_id,
                                "reason": op.reason,
                            }),
                        );
                    }
                }
                Err(err) => {
                    if !cancel.is_cancelled() {
                        self.set_recovery_failed(workspace_id, &err);
                        self.block_delivery(workspace_id, InputDeliveryStage::Recovery, err.code);
                    }
                    return false;
                }
            }
        } else {
            self.set_recovery_ready(workspace_id);
        }
        self.clear_delivery_blocker(
            workspace_id,
            &[InputDeliveryStage::Recovery, InputDeliveryStage::Queue],
        );
        true
    }

    #[cfg(test)]
    async fn heartbeat_and_check_takeovers(self: &Arc<Self>) {
        self.heartbeat_pass(&mut None).await;
    }

    async fn heartbeat_pass(
        self: &Arc<Self>,
        heartbeat: &mut Option<peer_store::matter::v10::WorkspaceHeartbeat>,
    ) {
        let profiles = self.active_profiles();
        let cancel = self
            .loop_cancel
            .lock()
            .ok()
            .and_then(|g| g.clone())
            .unwrap_or_else(|| self.peer.shutdown_child_token());
        let mut candidates = Vec::new();
        for profile in &profiles {
            if !self.is_enabled() || cancel.is_cancelled() {
                return;
            }
            let ws = &profile.workspace_id;
            if self.host.holds_lease(ws)
                && !self.host.takeover_requested(ws)
                && !self
                    .wakes
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .pending
                    .contains(ws)
            {
                candidates.push(profile);
            }
        }
        let renewed = self.host.heartbeat_idle_batch(&candidates, heartbeat);
        // Use the on-disk record just verified by the lease owner.
        // Re-read the file only for scopes falling back to normal recovery.
        for profile in &profiles {
            let ws = &profile.workspace_id;
            if let Some(record) = renewed.get(ws) {
                self.observe_lease_record(ws, Some(record.clone()));
                self.clear_delivery_blocker(ws, &[InputDeliveryStage::Queue]);
            } else {
                self.observe_delivery_lease(ws);
            }
        }
        let mut due_for_activation: Option<HashSet<String>> = None;
        for profile in profiles {
            if !self.is_enabled() || cancel.is_cancelled() {
                break;
            }
            let ws_id = profile.workspace_id;
            if renewed.contains_key(&ws_id) {
                continue;
            }
            if self.host.holds_lease(&ws_id) {
                // Never pin an idle connection across active recovery or replay.
                // Last-close checkpointing must remain available to live writers.
                *heartbeat = None;
                if let PendingProbe::Blocked { code } = self.host.inputs().pending_probe(&ws_id) {
                    self.block_delivery(&ws_id, InputDeliveryStage::Queue, code);
                } else {
                    self.clear_delivery_blocker(&ws_id, &[InputDeliveryStage::Queue]);
                }
                if self.host.takeover_requested(&ws_id) {
                    use peer_store::matter::v10::{Fence, MatterKernelV10};
                    if let Ok(mut k) = MatterKernelV10::open_live(&self.data_home)
                        && let Ok(Some(writer)) = k.workspace_writer_state(&ws_id)
                    {
                        let _ = k.yield_approvals(Fence {
                            workspace: &ws_id,
                            owner: self.host.host_id(),
                            generation: writer.generation,
                            now: chrono::Utc::now().timestamp_millis(),
                        });
                    }
                    self.quiesce_workspace(&ws_id).await;
                    let _ = self.host.release_lease(&ws_id);
                    let _ = std::fs::remove_file(
                        self.data_home
                            .join("project-runtime")
                            .join(&ws_id)
                            .join("host.yield"),
                    );
                    self.mark_yielded(&ws_id);
                    self.emit_changed(vec![ws_id]);
                    continue;
                }
                match self.host.ensure_lease(&ws_id) {
                    Ok(LeaseStatus::Acquired { .. }) => {
                        // Renewal shares the local reactor with review turns. A full
                        // Matter pump synchronously verifies every Git worktree and
                        // can outlast the heartbeat itself. Worker completion, lease
                        // recovery, foreground ticks and maintenance already pump.
                        // Only admit due work from the durable queue here.
                        self.due_work.notify_one();
                        if self.has_pending_wake(&ws_id) {
                            self.wake_workspace_from_heartbeat(&ws_id);
                        }
                    }
                    Ok(LeaseStatus::HeldByOther(_)) => {
                        self.quiesce_workspace(&ws_id).await;
                        self.emit_changed(vec![ws_id]);
                    }
                    Err(err) => {
                        self.set_recovery_failed(&ws_id, &err);
                        self.block_delivery(&ws_id, InputDeliveryStage::Lease, err.code);
                    }
                }
            } else {
                let due = due_for_activation
                    .get_or_insert_with(|| self.active_bots_for_startup(&self.active_profiles()));
                if due.contains(&ws_id) && self.ensure_workspace_ready(&ws_id, &cancel).await {
                    self.emit_changed(vec![ws_id.clone()]);
                    self.host.settle_worker_matter_async(&ws_id, &cancel).await;
                    self.reconcile_startup_slots_once(&ws_id);
                    self.due_work.notify_one();
                    if self.has_pending_wake(&ws_id) {
                        self.wake_workspace_from_heartbeat(&ws_id);
                    }
                }
            }
        }
    }

    fn run_maintenance_pass(
        self: &Arc<Self>,
        cancel: &CancellationToken,
        at: &str,
        mut heartbeat: Option<&mut peer_store::matter::v10::WorkspaceHeartbeat>,
    ) {
        let owned = self.host.owned_workspaces();
        for ws_id in owned {
            if !self.is_enabled() || cancel.is_cancelled() {
                break;
            }
            if !self.is_workspace_ready(&ws_id) || self.host.takeover_requested(&ws_id) {
                continue;
            }
            // Skip starting maintenance while a foreground Bot turn is active, but do NOT hold
            // `workspace_lock` across maintenance I/O or curator LLM calls so user inputs can
            // execute immediately without waiting on background maintenance.
            let lock = self.workspace_lock(&ws_id);
            let Ok(guard) = lock.try_lock() else {
                continue;
            };
            drop(guard);
            let need = self
                .host
                .maintenance_preflight(&ws_id, at, heartbeat.as_deref_mut());
            if !need.needs_run
                || !self.is_enabled()
                || !self.is_workspace_ready(&ws_id)
                || cancel.is_cancelled()
                || !self.host.holds_lease(&ws_id)
                || self.host.takeover_requested(&ws_id)
            {
                continue;
            }
            let Ok(guard) = lock.try_lock() else { continue };
            let at = at.to_owned();
            let maint_cancel = cancel.child_token();
            {
                let mut active = self
                    .active_maintenance
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                if active.contains_key(&ws_id) {
                    continue;
                }
                active.insert(ws_id.clone(), maint_cancel.clone());
            }
            drop(guard);

            let rt = Arc::clone(self);
            let ws = ws_id.clone();
            if !self.spawner.spawn_isolated_local(
                &format!("peer-maint-{ws_id}"),
                move || async move {
                    let model_opt = if need.needs_model {
                        rt.load_model_for_role(&ws, "memory_curator", &maint_cancel)
                            .await
                            .ok()
                            .map(|(m, _)| m)
                    } else {
                        None
                    };
                    if !maint_cancel.is_cancelled()
                        && rt.host.holds_lease(&ws)
                        && let Ok(report) = rt
                            .host
                            .run_background_maintenance(&ws, &at, model_opt.as_ref(), &maint_cancel)
                            .await
                    {
                        if report.flushed_digest
                            || report.recovered_verifications > 0
                            || report.settled_deliveries > 0
                            || report.reclaimed_worktrees > 0
                        {
                            rt.emit_conversation_changed(&ws, None);
                            rt.emit_changed(vec![ws.clone()]);
                        }
                        if (report.watchdog_events > 0 || report.watch_signals > 0)
                            && rt.is_enabled()
                            && !maint_cancel.is_cancelled()
                        {
                            rt.wake_workspace_from_heartbeat(&ws);
                        }
                    }
                    if let Ok(mut active) = rt.active_maintenance.lock() {
                        active.remove(&ws);
                    }
                },
            ) && let Ok(mut active) = self.active_maintenance.lock()
            {
                active.remove(&ws_id);
            }
        }
    }

    /// An idle project may have no active obligations at startup. Acquire only
    /// the addressed writer for an input or a Worker preference. This does
    /// not declare workspace recovery complete or wake the scheduler.
    pub(crate) fn desktop_input_writer(&self, workspace: &str) -> bool {
        if !self.is_enabled() || self.is_yield_cooled_down(workspace) {
            return false;
        }
        if !self.host.holds_lease(workspace)
            && (!matches!(self.host.active_lease(workspace), Ok(None))
                || !matches!(self.host.ensure_lease(workspace), Ok(LeaseStatus::Acquired { .. })))
        {
            return false;
        }
        self.host.holds_lease(workspace) && !self.host.takeover_requested(workspace)
    }

    /// Synchronously commits pending foreground `timeline_outbox` rows for `workspace_id`
    /// right after `project.bot.submitInput` admits a message when this host owns (or can
    /// take) the active writer lease. Guarantees deterministic read-your-own-writes under
    /// multi-threaded Tokio without waiting for the background scheduler tick.
    pub fn commit_pending_foreground_timeline(&self, workspace_id: &str) {
        if !self.is_enabled() || !is_valid_workspace_id(workspace_id) {
            return;
        }
        let Some(profile) = self
            .host
            .profiles()
            .read(workspace_id)
            .filter(BotProfile::is_active)
        else {
            return;
        };
        let Some(bot_id) = profile.registration_id.as_deref() else {
            return;
        };
        if !self.host.holds_lease(workspace_id) {
            if self.is_yield_cooled_down(workspace_id)
                || self.host.leases_status_readonly(workspace_id).is_some()
            {
                return;
            }
            if self.host.ensure_lease(workspace_id).is_err() {
                return;
            }
        }
        let Ok(mut k) = peer_store::matter::v10::MatterKernelV10::open_live(&self.data_home) else {
            return;
        };
        let Ok(Some(logical)) = k.logical_for_bot(workspace_id, bot_id) else {
            return;
        };
        let Ok(Some(writer)) = k.workspace_writer_state(workspace_id) else {
            return;
        };
        if writer.owner != self.host.host_id() {
            return;
        }
        let f = peer_store::matter::v10::Fence {
            workspace: workspace_id,
            owner: self.host.host_id(),
            generation: writer.generation,
            now: chrono::Utc::now().timestamp_millis(),
        };
        for _ in 0..8 {
            match k.commit_next_timeline_item(f, &logical) {
                Ok(Some(_)) => {
                    self.clear_delivery_blocker(workspace_id, &[InputDeliveryStage::Commit]);
                }
                Ok(None) => break,
                Err(e) => {
                    if k.blocked_input_delivery(workspace_id, bot_id, &logical)
                        .ok()
                        .flatten()
                        .is_some()
                    {
                        let code = if matches!(
                            e,
                            peer_store::matter::v10::Error::DigestConflict
                                | peer_store::matter::v10::Error::Corrupt
                        ) {
                            "BACKGROUND_HISTORY_CORRUPT"
                        } else {
                            "INPUT_COMMIT_FAILED"
                        };
                        self.set_delivery_blocker(
                            workspace_id,
                            InputDeliveryBlocker::new(InputDeliveryStage::Commit, code, Some(1)),
                        );
                    }
                    break;
                }
            }
        }
    }

    pub fn wake_workspace_for_user_input(self: &Arc<Self>, workspace_id: &str) {
        if !self.is_enabled() || !is_valid_workspace_id(workspace_id) {
            return;
        }
        self.host.preempt_active_wake(workspace_id);
        self.host
            .preempt_candidate_reviews_for_pending_inputs(workspace_id);
        self.due_work.notify_one();
        self.wake_workspace(workspace_id);
    }

    pub(crate) fn is_paused_after_failure(&self, workspace_id: &str) -> bool {
        if let Ok(paused) = self.heartbeat_paused_inputs.lock()
            && paused.contains(workspace_id)
        {
            let has_new_unread = matches!(
                self.host.inputs().pending_probe(workspace_id),
                PendingProbe::Pending { unread: 1.., .. }
            );
            let has_queued_sessions = self
                .host
                .supervisor()
                .list_sessions(workspace_id)
                .iter()
                .any(|s| s.status == "queued");
            let now_ms = peer_project_agent::parse_iso_ms(&now_iso()).unwrap_or(0);
            let wake_trial_due = self.host.any_failure_trial_due(workspace_id, now_ms);
            let has_pending_wakes = self.host.has_pending_wake_work(workspace_id);
            return !has_new_unread
                && !has_queued_sessions
                && !wake_trial_due
                && !has_pending_wakes;
        }
        false
    }

    fn wake_workspace_from_heartbeat(self: &Arc<Self>, workspace_id: &str) {
        let active = self
            .wakes
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .active
            .contains_key(workspace_id);
        if active || self.is_paused_after_failure(workspace_id) {
            return;
        }
        self.wake_workspace(workspace_id);
    }

    fn has_pending_wake(&self, workspace_id: &str) -> bool {
        if self
            .wakes
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .pending
            .contains(workspace_id)
        {
            return true;
        }
        self.host.supervisor().has_queued_worker(workspace_id)
            || self.host.has_pending_wake_work(workspace_id)
    }

    pub fn resume_workspace(self: &Arc<Self>, workspace_id: &str) {
        if let Ok(mut paused) = self.heartbeat_paused_inputs.lock() {
            paused.remove(workspace_id);
        }
        let _ = self
            .orphan_changes
            .send(OrphanSignal::Restore(workspace_id.to_owned()));
        self.wake_workspace(workspace_id);
    }

    /// Clear runtime-scoped holds, failure pauses, and model delivery blockers after
    /// the user switches the conversation's runtime or model.
    pub fn on_conversation_runtime_changed(self: &Arc<Self>, workspace_id: &str) {
        self.host.clear_workspace_failure_holds(workspace_id);
        self.clear_delivery_blocker(workspace_id, &[InputDeliveryStage::Model]);
        if let Ok(mut paused) = self.heartbeat_paused_inputs.lock() {
            paused.remove(workspace_id);
        }
        let _ = self
            .orphan_changes
            .send(OrphanSignal::Restore(workspace_id.to_owned()));
        if self.is_enabled()
            && (self.host.has_pending_work(workspace_id)
                || self.host.has_pending_wake_work(workspace_id))
        {
            self.wake_workspace(workspace_id);
        }
    }

    pub fn wake_workspace(self: &Arc<Self>, workspace_id: &str) {
        if !self.is_enabled() || !is_valid_workspace_id(workspace_id) {
            return;
        }
        if self.host.inputs().has_pending(workspace_id) {
            self.host.preempt_active_wake(workspace_id);
            self.host
                .preempt_candidate_reviews_for_pending_inputs(workspace_id);
        }
        let Some(wake) = self.claim_wake(workspace_id) else {
            return;
        };
        // Shutdown must drain the pump through the execution journal's stop commit.
        let _ = self.spawner.spawn(move |guard| {
            tokio::task::spawn_local(async move {
                let _guard = guard;
                Self::pump_workspace(wake).await;
            });
        });
    }

    fn claim_wake(self: &Arc<Self>, workspace_id: &str) -> Option<ActiveWakeGuard> {
        let mut wakes = self.wakes.lock().unwrap_or_else(|e| e.into_inner());
        if !self.is_enabled() {
            return None;
        }
        wakes.pending.insert(workspace_id.to_owned());
        if wakes.active.contains_key(workspace_id) {
            return None;
        }
        let generation = wakes
            .generation
            .checked_add(1)
            .expect("wake generation exhausted");
        wakes.generation = generation;
        wakes.active.insert(workspace_id.to_owned(), generation);
        Some(ActiveWakeGuard {
            runtime: Arc::clone(self),
            workspace_id: workspace_id.to_owned(),
            generation,
            disarmed: false,
        })
    }

    async fn pump_workspace(mut wake: ActiveWakeGuard) {
        while let Some(cancel) = wake.next_tick() {
            wake.runtime
                .run_single_tick(&wake.workspace_id, &cancel, Some(wake.generation))
                .await;
            if let Some(bus) = wake.runtime.host.supervisor().scheduler().existing_bus() {
                bus.turn_finished(&wake.workspace_id);
            }
        }
    }

    async fn run_single_tick(
        self: &Arc<Self>,
        workspace_id: &str,
        loop_cancel: &CancellationToken,
        wake_generation: Option<u64>,
    ) {
        #[cfg(test)]
        self.single_tick_count.fetch_add(1, Ordering::SeqCst);
        if !loop_cancel.is_cancelled() && self.is_enabled() && self.is_workspace_ready(workspace_id)
        {
            self.due_work.notify_one();
        }
        let summary = self
            .run_single_tick_locked(workspace_id, loop_cancel, wake_generation)
            .await;
        // ADR 176 §3.2: execute atomic `FinalizeAndAdvance` strictly AFTER
        // `ActiveTurnGuard` (`active_turns`) and `ForegroundSlice` (`workspace_lock`)
        // have dropped so the finishing turn can never self-deadlock its own drain!
        self.run_single_tick_post_guard(workspace_id, &summary)
            .await;
        if summary.should_dispatch_reviews && !loop_cancel.is_cancelled() && self.is_enabled() {
            self.due_work.notify_one();
        }
    }

    async fn run_single_tick_locked(
        self: &Arc<Self>,
        workspace_id: &str,
        loop_cancel: &CancellationToken,
        wake_generation: Option<u64>,
    ) -> TickFinishSummary {
        let skipped = |should_dispatch_reviews: bool, conv_id: Option<String>| TickFinishSummary {
            should_dispatch_reviews,
            ran_foreground_slot: false,
            conv_id,
            disposition: None,
            turn_still_active: false,
        };
        let Some(profile) = self
            .host
            .profiles()
            .read(workspace_id)
            .filter(BotProfile::is_active)
        else {
            return skipped(false, None);
        };
        let Ok(logical) = self.host.logical_main(&profile) else {
            return skipped(false, None);
        };
        let conv_id = Some(logical);
        if loop_cancel.is_cancelled() || !self.is_enabled() {
            crate::worker_delivery_rpc::clear_aborted_preparing_slot(
                self,
                workspace_id,
                conv_id.as_deref(),
            );
            return skipped(false, conv_id);
        }

        let lock = self.workspace_lock(workspace_id);
        let ws_guard = Arc::clone(&lock).lock_owned().await;
        let tick_id = uuid::Uuid::new_v4();
        let slice = Arc::new(ForegroundSlice::new(
            Arc::clone(self),
            workspace_id,
            wake_generation,
            tick_id,
            lock,
            ws_guard,
        ));

        if !self.is_enabled() || loop_cancel.is_cancelled() {
            crate::worker_delivery_rpc::clear_aborted_preparing_slot(
                self,
                workspace_id,
                conv_id.as_deref(),
            );
            return skipped(false, conv_id);
        }
        // Prepare durable question targets before idle admission and settle wakes
        // that outlived a failed turn, even on a cold start with no inbox input.
        if let Some(parent) = conv_id.as_deref()
            && {
                let host = self.host.clone();
                let ws = workspace_id.to_owned();
                let parent = parent.to_owned();
                let cancel = loop_cancel.clone();
                tokio::task::spawn_blocking(move || {
                    !cancel.is_cancelled()
                        && host
                            .settle_held_coordination(&ws, &parent)
                            .unwrap_or_else(|error| {
                                stderr_line(format_args!(
                                    "coordination wake preparation: {}",
                                    error.code
                                ));
                                false
                            })
                })
                .await
                .unwrap_or(false)
            }
        {
            self.emit_changed(vec![workspace_id.to_owned()]);
        }
        if self.is_paused_after_failure(workspace_id) {
            crate::worker_delivery_rpc::clear_aborted_preparing_slot(
                self,
                workspace_id,
                conv_id.as_deref(),
            );
            return skipped(false, conv_id);
        }
        if !self.ensure_workspace_ready(workspace_id, loop_cancel).await {
            crate::worker_delivery_rpc::clear_aborted_preparing_slot(
                self,
                workspace_id,
                conv_id.as_deref(),
            );
            self.emit_changed(vec![workspace_id.to_owned()]);
            return skipped(false, conv_id);
        }
        // Reconcile durable Matter receipts before provider admission. A
        // recovered reply can produce its card even with no model available.
        // Candidate review wakes are dispatched off `workspace_lock` once this
        // locked foreground tick returns.
        self.host
            .settle_worker_matter_async(workspace_id, loop_cancel)
            .await;
        if !self.host.has_pending_foreground_work(workspace_id) {
            match self.host.advance_background_work(workspace_id, loop_cancel) {
                Ok(starts) if !starts.is_empty() => {
                    for session in starts {
                        self.spawn_worker_session(workspace_id, &session);
                    }
                    self.emit_changed(vec![workspace_id.to_owned()]);
                }
                Ok(_) => {}
                Err(error) => stderr_line(format_args!("worker promotion failed: {}", error.code)),
            }
            crate::worker_delivery_rpc::clear_aborted_preparing_slot(
                self,
                workspace_id,
                conv_id.as_deref(),
            );
            return skipped(true, conv_id);
        }

        // Fresh foreground turn starting: clear any stale prior stop/steer markers.
        let _ = self.take_user_stopped(workspace_id);
        let _ = self.take_steer_interrupt(workspace_id);

        let turn_cancel = loop_cancel.child_token();
        if let Ok(mut turns) = self.active_turns.lock() {
            turns.insert(
                workspace_id.to_owned(),
                ActiveTurnEntry {
                    tick_id,
                    cancel: turn_cancel.clone(),
                    yielded_activity: None,
                },
            );
        }
        if let Some(cid) = conv_id.as_deref() {
            crate::worker_delivery_rpc::sync_main_chat_slot(
                self,
                workspace_id,
                cid,
                peer_store::matter::v11::ExecutionSlotPhase::Preparing,
                Some(format!("tick-{tick_id}")),
                Some(false),
            );
        }
        let _turn_guard = ActiveTurnGuard {
            turns: &self.active_turns,
            workspace_id,
            tick_id,
            presence: &self.presence,
        };
        self.presence.invalidate([workspace_id.to_owned()]);
        let model_result = tokio::select! {
            biased;
            _ = turn_cancel.cancelled() => {
                return TickFinishSummary {
                    should_dispatch_reviews: !loop_cancel.is_cancelled(),
                    ran_foreground_slot: true,
                    conv_id,
                    disposition: Some(peer_store::matter::v11::FinalizeTurnDisposition::StoppedByUser),
                    turn_still_active: false,
                };
            }
            result = tokio::time::timeout(
                MODEL_PREPARATION_TIMEOUT,
                self.prepare_direct_model(workspace_id,conv_id.as_deref(),&turn_cancel),
            ) => result,
        };
        let bot_model = match model_result {
            Ok(Ok(model)) => {
                self.clear_delivery_blocker(workspace_id, &[InputDeliveryStage::Model]);
                model
            }
            result => {
                turn_cancel.cancel();
                let code = match &result {
                    Err(_) => "MODEL_PREPARATION_TIMEOUT",
                    Ok(Err(e)) => e.code(),
                    Ok(Ok(_)) => unreachable!(),
                };
                {
                    if let Err(error) = self.host.defer_coordination_after_model_failure(
                        workspace_id,
                        conv_id.as_deref(),
                        code,
                    ) {
                        stderr_line(format_args!("coordination wake failure: {}", error.code));
                    }
                    self.emit_changed(vec![workspace_id.to_owned()]);
                }
                if let Ok(promoted) = self
                    .host
                    .supervisor()
                    .promote_queued(workspace_id, self.host.holds_lease(workspace_id))
                    && !promoted.start.is_empty()
                {
                    for sid in promoted.start {
                        self.spawn_worker_session(workspace_id, &sid);
                    }
                    self.emit_changed(vec![workspace_id.to_owned()]);
                }
                return TickFinishSummary {
                    should_dispatch_reviews: true,
                    ran_foreground_slot: true,
                    conv_id,
                    disposition: Some(peer_store::matter::v11::FinalizeTurnDisposition::Failed {
                        code: code.to_owned(),
                    }),
                    turn_still_active: false,
                };
            }
        };

        let (worker_sel, verifier_model) = if let Some(bot_model) = bot_model.as_ref() {
            tokio::select! {
                biased;
                _ = turn_cancel.cancelled() => {
                    return TickFinishSummary {
                        should_dispatch_reviews: !loop_cancel.is_cancelled(),
                        ran_foreground_slot: true,
                        conv_id,
                        disposition: Some(peer_store::matter::v11::FinalizeTurnDisposition::StoppedByUser),
                        turn_still_active: false,
                    };
                }
                result = tokio::time::timeout(MODEL_PREPARATION_TIMEOUT, async {
                    let worker = self.worker_selection_json(workspace_id, &turn_cancel).await;
                    let profile = self.host.profiles().read(workspace_id);
                    let verifier = if has_role_model_config(
                        &self.data_home, "verifier", profile.as_ref().and_then(|p| p.model_policy.as_ref()),
                    ) {
                        self.verifier_model(workspace_id,&turn_cancel).await
                    } else { Some(bot_model.clone()) };
                    (worker, verifier)
                }) => match result {
                    Ok(pair) => pair,
                    Err(_) => {
                        turn_cancel.cancel();
                        self.block_delivery(workspace_id, InputDeliveryStage::Model, "MODEL_PREPARATION_TIMEOUT");
                        {
                            let _ = self.host.defer_coordination_after_model_failure(workspace_id,conv_id.as_deref(),"MODEL_PREPARATION_TIMEOUT");
                        }
                        self.pause_after_failure(workspace_id);
                        return TickFinishSummary {
                            should_dispatch_reviews: true,
                            ran_foreground_slot: true,
                            conv_id,
                            disposition: Some(peer_store::matter::v11::FinalizeTurnDisposition::Failed {
                                code: "MODEL_PREPARATION_TIMEOUT".to_owned(),
                            }),
                            turn_still_active: false,
                        };
                    }
                },
            }
        } else {
            (Value::Null, None)
        };
        // The serialized workspace pump owns one stop token for the whole chain.
        // External wakes cannot replace it or run a concurrent slice.
        let mut last_disposition;
        let mut last_turn_still_active;
        loop {
            let had_failure_hold = self.host.failure_hold(workspace_id).is_some();
            let inbox_cursor = self.host.inbox().read_cursor(workspace_id).seq;
            let tick_res = FOREGROUND_SLICE
                .scope(
                    Arc::clone(&slice),
                    Box::pin(self.host.tick_retained_domains(
                        workspace_id,
                        (bot_model.as_ref(), verifier_model.as_ref()),
                        worker_sel.clone(),
                        &turn_cancel,
                    )),
                )
                .await;
            let resume = tick_res.as_ref().is_ok_and(|report| {
                report.bot_turns_run > 0
                    && report.wake_turns_run == 0
                    && matches!(
                        report.last_turn.as_ref().map(|turn| &turn.end),
                        Some(peer_project_agent::TurnEndKind::Yielded)
                    )
            });
            if resume
                && let Ok(mut turns) = self.active_turns.lock()
                && let Some(entry) = turns.get_mut(workspace_id)
            {
                entry.yielded_activity = self.host.runner().activity_for(workspace_id);
            }
            let (disp, still_active) = self.publish_tick_result(
                workspace_id,
                conv_id.as_deref(),
                (had_failure_hold, inbox_cursor),
                &turn_cancel,
                tick_res,
            );
            last_disposition = disp;
            last_turn_still_active = still_active;
            if !resume || loop_cancel.is_cancelled() {
                break;
            }
            // A cancelled turn still enters the host once to settle its input;
            // that slice cannot dispatch a provider request or a tool.
            tokio::task::yield_now().await;
            if loop_cancel.is_cancelled() {
                break;
            }
        }
        TickFinishSummary {
            should_dispatch_reviews: true,
            ran_foreground_slot: true,
            conv_id,
            disposition: last_disposition,
            turn_still_active: last_turn_still_active,
        }
    }

    fn pause_after_failure(&self, workspace_id: &str) {
        if let Ok(mut paused) = self.heartbeat_paused_inputs.lock() {
            paused.insert(workspace_id.to_owned());
        }
    }

    fn publish_tick_result(
        self: &Arc<Self>,
        workspace_id: &str,
        conv_id: Option<&str>,
        (had_failure_hold, inbox_cursor): (bool, u64),
        turn_cancel: &CancellationToken,
        tick_res: Result<
            peer_project_agent::ForegroundTickReport,
            peer_project_agent::ProjectError,
        >,
    ) -> (
        Option<peer_store::matter::v11::FinalizeTurnDisposition>,
        bool,
    ) {
        match tick_res {
            Ok(report) => {
                let ended_in_failure = matches!(
                    report.last_turn.as_ref().map(|t| &t.end),
                    Some(
                        peer_project_agent::TurnEndKind::Failed { .. }
                            | peer_project_agent::TurnEndKind::CircuitOpen
                    )
                );
                let ended_by_user_stop = matches!(
                    report.last_turn.as_ref().map(|t| &t.end),
                    Some(peer_project_agent::TurnEndKind::UserStopped)
                );
                let held = report
                    .last_turn
                    .as_ref()
                    .is_some_and(|turn| turn.has_thread_failure_hold());
                if report.delivery_commit_failed {
                    self.block_delivery(
                        workspace_id,
                        InputDeliveryStage::Commit,
                        "INPUT_COMMIT_FAILED",
                    );
                } else if peer_project_agent::input_delivery::should_stack_execution_failure_banner(
                    &report,
                ) && self.host.inputs().has_pending(workspace_id)
                {
                    self.block_delivery(
                        workspace_id,
                        InputDeliveryStage::Execution,
                        "INPUT_EXECUTION_FAILED",
                    );
                } else {
                    self.clear_delivery_blocker(workspace_id, &[InputDeliveryStage::Execution]);
                }
                let inbox_advanced = self.host.inbox().read_cursor(workspace_id).seq > inbox_cursor;
                // Delivery-only failures use the delivery ledger's bounded backoff.
                let delivery_retry_scheduled = report.wake_turns_run > 0
                    && (inbox_advanced || !self.host.inbox().has_pending(workspace_id));
                if ended_in_failure
                    && self.host.inputs().has_pending(workspace_id)
                    && !held
                    && !delivery_retry_scheduled
                    && !report.continue_user_inputs
                {
                    if let Ok(mut paused) = self.heartbeat_paused_inputs.lock() {
                        paused.insert(workspace_id.to_owned());
                    }
                } else if let Ok(mut paused) = self.heartbeat_paused_inputs.lock() {
                    paused.remove(workspace_id);
                }
                if had_failure_hold
                    && !ended_in_failure
                    && report.last_turn.is_some()
                    && self.host.failure_hold(workspace_id).is_none()
                {
                    self.wake_workspace(workspace_id);
                }
                if report.continue_user_inputs {
                    self.wake_workspace(workspace_id);
                }
                if !report.promoted_session_ids.is_empty() {
                    for sid in &report.promoted_session_ids {
                        self.spawn_worker_session(workspace_id, sid);
                    }
                }
                let turn_yielded = matches!(
                    report.last_turn.as_ref().map(|t| &t.end),
                    Some(peer_project_agent::TurnEndKind::Yielded)
                );
                let turn_still_active = turn_yielded
                    || self.parked_turns.contains(workspace_id)
                    || peer_store::matter::v10::actor_for(&self.data_home)
                        .ok()
                        .and_then(|actor| {
                            actor
                                .has_active_foreground_attempt(workspace_id, conv_id)
                                .ok()
                        })
                        .unwrap_or(false);
                if report.inputs_consumed > 0
                    || report.bot_turns_run > 0
                    || report.wake_turns_run > 0
                    || !report.promoted_session_ids.is_empty()
                {
                    if !turn_still_active {
                        let _ = self
                            .orphan_changes
                            .send(OrphanSignal::TurnSettled(workspace_id.to_owned()));
                    }
                    self.emit_conversation_changed(workspace_id, conv_id);
                    self.emit_changed(vec![workspace_id.to_owned()]);
                } else if inbox_advanced {
                    // Policy-settlement events can be reconciled without a Bot response.
                    self.emit_changed(vec![workspace_id.to_owned()]);
                }
                let disposition = if ended_by_user_stop || turn_cancel.is_cancelled() {
                    peer_store::matter::v11::FinalizeTurnDisposition::StoppedByUser
                } else if let Some(peer_project_agent::TurnEndKind::Failed { code }) =
                    report.last_turn.as_ref().map(|t| &t.end)
                {
                    peer_store::matter::v11::FinalizeTurnDisposition::Failed { code: code.clone() }
                } else if matches!(
                    report.last_turn.as_ref().map(|t| &t.end),
                    Some(peer_project_agent::TurnEndKind::CircuitOpen)
                ) {
                    peer_store::matter::v11::FinalizeTurnDisposition::Failed {
                        code: "CIRCUIT_OPEN".to_owned(),
                    }
                } else {
                    peer_store::matter::v11::FinalizeTurnDisposition::Completed
                };
                (Some(disposition), turn_still_active)
            }
            Err(err) => {
                if self.host.holds_lease(workspace_id) {
                    if !turn_cancel.is_cancelled()
                        && let Ok(promoted) =
                            self.host.supervisor().promote_queued(workspace_id, true)
                    {
                        for sid in promoted.start {
                            self.spawn_worker_session(workspace_id, &sid);
                        }
                    }
                    for session in self
                        .host
                        .supervisor()
                        .pending_external_worker_launches(workspace_id)
                    {
                        self.spawn_worker_session(workspace_id, &session);
                    }
                }
                let turn_still_active = self.parked_turns.contains(workspace_id)
                    || peer_store::matter::v10::actor_for(&self.data_home)
                        .ok()
                        .and_then(|actor| {
                            actor
                                .has_active_foreground_attempt(workspace_id, conv_id)
                                .ok()
                        })
                        .unwrap_or(false);
                if account_admission_code(err.code).is_some() {
                    // The input host owns backoff and the single thread-scoped receipt.
                    self.clear_delivery_blocker(workspace_id, &[InputDeliveryStage::Execution]);
                    self.emit_conversation_changed(workspace_id, None);
                    self.emit_changed(vec![workspace_id.to_owned()]);
                    return (
                        Some(peer_store::matter::v11::FinalizeTurnDisposition::Failed {
                            code: err.code.to_owned(),
                        }),
                        turn_still_active,
                    );
                }
                self.emit_changed(vec![workspace_id.to_owned()]);
                stderr_line(format_args!(
                    "project-host tick failed for {workspace_id}: {}",
                    err.code
                ));
                let disposition = if turn_cancel.is_cancelled() {
                    peer_store::matter::v11::FinalizeTurnDisposition::StoppedByUser
                } else {
                    peer_store::matter::v11::FinalizeTurnDisposition::Failed {
                        code: err.code.to_owned(),
                    }
                };
                (Some(disposition), turn_still_active)
            }
        }
    }

    pub(crate) fn promote_and_spawn_queued_workers(self: &Arc<Self>, workspace_id: &str) {
        if !self.is_enabled() || !self.host.holds_lease(workspace_id) {
            return;
        }
        if let Ok(promoted) = self.host.supervisor().promote_queued(workspace_id, true) {
            for sid in promoted.start {
                self.spawn_worker_session(workspace_id, &sid);
            }
        }
        for session in self
            .host
            .supervisor()
            .pending_external_worker_launches(workspace_id)
        {
            self.spawn_worker_session(workspace_id, &session);
        }
    }

    pub fn spawn_worker_session(self: &Arc<Self>, workspace_id: &str, session_id: &str) {
        if !self.is_enabled() {
            return;
        }
        let cancel = self
            .loop_cancel
            .lock()
            .ok()
            .and_then(|g| g.clone())
            .unwrap_or_else(|| self.peer.shutdown_child_token())
            .child_token();
        let cancel_cause = Arc::new(Mutex::new(None::<&'static str>));
        {
            let mut active = self
                .active_workers
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            let std::collections::hash_map::Entry::Vacant(entry) =
                active.entry(session_id.to_owned())
            else {
                return;
            };
            entry.insert(ActiveWorkerEntry {
                workspace_id: workspace_id.to_owned(),
                cancel: cancel.clone(),
                cancel_cause: cancel_cause.clone(),
            });
        }
        let rt = Arc::clone(self);
        let ws = workspace_id.to_owned();
        let sid = session_id.to_owned();
        if let Some(plan) = self.host.supervisor().find_plan_by_session(&ws, &sid)
            && let Some(mid) = plan["delegationOrigin"]["matterId"].as_str()
            && !mid.is_empty()
        {
            self.emit_matter_changed(&ws, mid, 0);
        }
        self.emit_changed(vec![ws.clone()]);
        if !self.spawner.spawn_isolated_local(
            &format!("peer-worker-{session_id}"),
            move || async move {
                let worker = Arc::clone(&rt);
                let worker_ws = ws.clone();
                let worker_sid = sid.clone();
                let worker_cancel = cancel.clone();
                let expected = rt.host.supervisor().find_plan_by_session(&ws, &sid);
                let bound_matter_id = expected
                    .as_ref()
                    .and_then(|p| p["delegationOrigin"]["matterId"].as_str())
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned);
                let lease = rt.host.lease_epoch(&ws);
                let live = peer_project_agent::session_projection::WorkerPhase::new(
                    &ws,
                    &sid,
                    expected.as_ref().unwrap_or(&Value::Null),
                );
                let notify = Arc::clone(&rt);
                let target = ws.clone();
                let phase_matter = bound_matter_id.clone();
                let joined = tokio::task::spawn_local(
                    peer_runtime::harness::worker::WORKER_CANCEL_CAUSE.scope(
                        cancel_cause.clone(),
                        peer_runtime::model::REQUEST_PHASE.scope(
                            Box::new(move |phase| {
                                live.publish(phase);
                                if let Some(mid) = phase_matter.as_deref() {
                                    notify.emit_matter_changed(&target, mid, 0);
                                }
                                notify.emit_changed(vec![target.clone()]);
                            }),
                            async move {
                                worker
                                    .run_worker_task(&worker_ws, &worker_sid, &worker_cancel)
                                    .await;
                            },
                        ),
                    ),
                )
                .await;
                // The transaction already published settled. Do not delay the
                // parent behind worktree cleanup or an unrelated matter pump.
                rt.due_work.notify_one();
                if joined.is_ok() && !cancel.is_cancelled() {
                    rt.host.settle_worker_matter_async(&ws, &cancel).await;
                    rt.due_work.notify_one();
                }
                if let Err(error) = joined {
                    stderr_line(format_args!("project worker task {sid} exited: {error}"));
                    if let Some(plan) = expected
                        && plan["delegationOrigin"]["executionGeneration"].is_string()
                    {
                        match rt.host.supervisor().fail_worker_episode(
                            &plan,
                            &peer_project_agent::ProjectError::code("worker_runtime_aborted"),
                            lease
                                .as_deref()
                                .is_some_and(|l| rt.host.holds_lease_generation(&ws, l)),
                        ) {
                            Ok(true) => rt.host.settle_worker_matter_async(&ws, &cancel).await,
                            Ok(false) => {}
                            Err(err) => {
                                stderr_line(format_args!("worker settlement {sid}: {}", err.code))
                            }
                        }
                    }
                }
                if let Ok(mut active) = rt.active_workers.lock() {
                    active.remove(&sid);
                }
                if rt.is_enabled() && !cancel.is_cancelled() {
                    rt.promote_and_spawn_queued_workers(&ws);
                }
                rt.due_work.notify_one();
                if let Some(mid) = bound_matter_id.as_deref() {
                    rt.emit_matter_changed(&ws, mid, 0);
                }
                rt.emit_changed(vec![ws.clone()]);
                rt.emit_conversation_changed(&ws, None);
                if rt.is_enabled() && !cancel.is_cancelled() {
                    rt.wake_workspace(&ws);
                }
            },
        ) && let Ok(mut active) = self.active_workers.lock()
        {
            active.remove(session_id);
        }
    }

    pub async fn verify_session_now(
        self: &Arc<Self>,
        workspace_id: &str,
        session_id: &str,
        focus: Option<&str>,
        operation: Option<&str>,
        version: Option<i64>,
        expected_result: Option<&str>,
    ) -> Result<Value, peer_project_agent::ProjectError> {
        let notify = VerificationNotification {
            runtime: Arc::clone(self),
            workspace_id: workspace_id.to_owned(),
        };
        let epoch = self
            .host
            .lease_epoch(workspace_id)
            .filter(|epoch| {
                self.is_enabled() && self.host.holds_lease_generation(workspace_id, epoch)
            })
            .ok_or_else(|| ProjectError::code("LEASE_REQUIRED"))?;
        let Some(plan) = self
            .host
            .supervisor()
            .find_plan_by_session(workspace_id, session_id)
        else {
            return Err(peer_project_agent::ProjectError::code("NOT_FOUND"));
        };
        if expected_result.is_some_and(|id| plan["resultId"] != id) {
            return Err(ProjectError::code("candidate_changed"));
        }
        let operation = operation.map(str::to_owned);
        if plan["delegationOrigin"]["matterId"].is_string()
            && (operation.is_none() || version.is_none())
        {
            return Err(ProjectError::code("UPGRADE_REQUIRED"));
        }
        let cancel = self
            .loop_cancel
            .lock()
            .ok()
            .and_then(|g| g.clone())
            .unwrap_or_else(|| self.peer.shutdown_child_token())
            .child_token();
        let _cancel_on_drop = cancel.clone().drop_guard();
        let profile = self.host.profiles().read(workspace_id);
        let configured = has_role_model_config(
            &self.data_home,
            "verifier",
            profile.as_ref().and_then(|p| p.model_policy.as_ref()),
        );
        let model = if configured {
            self.verifier_model(workspace_id, &cancel).await
        } else {
            Some(
                self.prepare_role_model(workspace_id, "project_agent", None, false, &cancel)
                    .await
                    .map_err(|_| ProjectError::code("MODEL_UNAVAILABLE"))?
                    .0,
            )
        };
        let host = Arc::clone(&self.host);
        let ws = workspace_id.to_owned();
        let focus_owned = focus.map(str::to_owned);
        let runtime = tokio::runtime::Handle::current();
        self.emit_changed(vec![workspace_id.to_owned()]);
        let result = tokio::task::spawn_blocking(move || {
            let _notify = notify;
            runtime.block_on(host.supervisor().verify_requested_session(
                plan,
                focus_owned.as_deref(),
                model.as_ref(),
                &cancel,
                || host.holds_lease_generation(&ws, &epoch),
                operation.as_deref(),
                version,
            ))
        })
        .await
        .map_err(|_| peer_project_agent::ProjectError::code("verifier_task_failed"))??;
        let passed = result["verificationReport"]["passed"].as_bool() == Some(true);
        let accepted = result["decision"]["acceptedBy"].as_str().is_some();
        if passed && !accepted {
            let plan_id = result["planId"].as_str().unwrap_or("");
            self.host
                .supervisor()
                .notify_reverified_result(workspace_id, session_id, plan_id);
            if self.is_enabled() {
                self.wake_workspace(workspace_id);
            }
        }
        Ok(result)
    }

    async fn run_worker_task(
        self: &Arc<Self>,
        workspace_id: &str,
        session_id: &str,
        cancel: &CancellationToken,
    ) {
        let worker_lease = self.host.lease_epoch(workspace_id);
        let Some(plan) = self
            .host
            .supervisor()
            .find_plan_by_session(workspace_id, session_id)
        else {
            return;
        };
        let external = matches!(
            plan["delegationOrigin"]["workerRuntimeSelection"]["binding"]["kind"].as_str(),
            Some("codex" | "claude_code" | "acp"),
        );
        let loaded = if external {
            Ok(None)
        } else {
            self.load_worker_model(workspace_id, &plan["delegationOrigin"], cancel)
                .await
                .map(Some)
        };
        match loaded {
            Ok(worker_model) => {
                let verifier_model = self.verifier_model(workspace_id, cancel).await;
                let rebound = plan["delegationOrigin"]["runtimeOverride"].is_object()
                    || self
                        .host
                        .profiles()
                        .read(workspace_id)
                        .is_some_and(|p| p.runtime_binding.is_some());
                let profile = self.host.profiles().read(workspace_id);
                if verifier_model.is_none()
                    && !has_role_model_config(
                        &self.data_home,
                        "verifier",
                        profile.as_ref().and_then(|p| p.model_policy.as_ref()),
                    )
                    && rebound
                    && !plan["delegationOrigin"]["coordinationBinding"].is_object()
                {
                    let _ = self.host.supervisor().fail_session(
                        workspace_id,
                        session_id,
                        "VERIFIER_MODEL_UNAVAILABLE",
                        "The independent verifier could not load its own role model.",
                        self.host.holds_lease(workspace_id),
                    );
                    return;
                }
                let plan_id = plan["planId"].as_str().unwrap_or_default().to_owned();
                let mut permission = BotApprovalPermissionInput {
                    workspace_id: workspace_id.to_owned(),
                    session_id: session_id.to_owned(),
                    plan_id,
                    task_name: plan["title"].as_str().map(str::to_owned),
                    matter_id: plan["delegationOrigin"]["matterId"]
                        .as_str()
                        .map(str::to_owned),
                    matter_dispatch_operation: plan["delegationOrigin"]["matterDispatchOperation"]
                        .as_str()
                        .map(str::to_owned),
                    data_home: self.data_home.clone(),
                    peer: self.peer.clone(),
                    live_approvals: Arc::clone(&self.live_approvals),
                    shutdown: cancel.clone(),
                };
                let mut output = crate::WorkerConversationOutput::new(
                    self.peer.clone(),
                    self.streams.clone(),
                    cancel.clone(),
                );
                let result = if let Some(worker_model) = worker_model {
                    Box::pin(self.host.run_promoted_session_with_output(
                        workspace_id,
                        session_id,
                        &worker_model,
                        verifier_model.as_ref(),
                        &mut permission,
                        Some(&mut output),
                        peer_project_agent::DEFAULT_WORKER_MAX_TURNS,
                        cancel,
                    ))
                    .await
                } else {
                    let mut permission = DirectApprovalPermissionInput {
                        due: self.due_work.clone(),
                        data_home: self.data_home.clone(),
                        workspace_id: workspace_id.to_owned(),
                        approvals: Arc::clone(&self.live_approvals),
                        peer: self.peer.clone(),
                    };
                    Box::pin(self.host.run_promoted_external_worker_with_output(
                        workspace_id,
                        session_id,
                        verifier_model.as_ref(),
                        &mut permission,
                        Some(&mut output),
                        cancel,
                    ))
                    .await
                };
                let error = match &result {
                    Err(err) => Some(err.code),
                    Ok(out) if out.status == "cancelled" => Some(
                        out.stop["failureReasonCode"]
                            .as_str()
                            .unwrap_or("user_cancelled"),
                    ),
                    Ok(out) if out.status == "interrupted" => Some(
                        out.stop["failureReasonCode"]
                            .as_str()
                            .or_else(|| out.stop["error"].as_str())
                            .unwrap_or("engine_interrupted"),
                    ),
                    Ok(out) if out.status == "awaiting_outcome" => Some(
                        out.stop["error"]
                            .as_str()
                            .unwrap_or("execution_outcome_unknown"),
                    ),
                    Ok(out) if out.status == "failed" => Some(
                        out.stop["failureReasonCode"]
                            .as_str()
                            .or_else(|| out.stop["error"].as_str())
                            .unwrap_or("worker_failed"),
                    ),
                    _ => None,
                };
                output.finish(error).await;
                if let Err(err) = result
                    && !cancel.is_cancelled()
                    && !matches!(
                        err.code,
                        "LEASE_HELD_BY_OTHER"
                            | "LEASE_REQUIRED"
                            | "session_state_changed"
                            | "coordination_projection_pending"
                    )
                {
                    let _ = self.host.supervisor().fail_worker_episode(
                        &plan,
                        &err,
                        worker_lease.as_deref().is_some_and(|lease| {
                            self.host.holds_lease_generation(workspace_id, lease)
                        }),
                    );
                }
            }
            Err(failure) => {
                if !cancel.is_cancelled() {
                    let supervisor = self.host.supervisor();
                    let lease = worker_lease
                        .as_deref()
                        .is_some_and(|lease| self.host.holds_lease_generation(workspace_id, lease));
                    let _ = match failure {
                        RoleLoadFailure::Runtime(denied) => supervisor.fail_runtime_admission(
                            workspace_id,
                            session_id,
                            &denied,
                            lease,
                        ),
                        RoleLoadFailure::Model(facts) => supervisor.fail_worker_preparation(
                            workspace_id,
                            session_id,
                            facts,
                            lease,
                        ),
                    };
                }
            }
        }
    }

    async fn prepare_direct_model(
        &self,
        workspace: &str,
        conversation: Option<&str>,
        cancel: &CancellationToken,
    ) -> Result<Option<NativeModel>, RoleLoadFailure> {
        use peer_protocol::runtime_harness::RuntimeKind;
        let profile = self.host.profiles().read_strict(workspace).map_err(|_| {
            RoleLoadFailure::Model(FailureFacts::new(Stage::Profile, Cause::ProfileMissing))
        })?;
        if profile.is_none() {
            return Err(RoleLoadFailure::at(Stage::Profile, Cause::ProfileMissing));
        }
        if let Some(selected) = self
            .host
            .resolve_pending_wake_runtime(workspace, conversation)
        {
            if matches!(
                selected.binding.kind,
                RuntimeKind::Codex | RuntimeKind::ClaudeCode | RuntimeKind::Acp
            ) {
                return Ok(None);
            }
        } else if profile
            .as_ref()
            .and_then(|profile| profile.runtime_binding.as_ref())
            .is_some_and(|binding| {
                matches!(
                    binding.kind,
                    RuntimeKind::Codex | RuntimeKind::ClaudeCode | RuntimeKind::Acp
                )
            })
        {
            return Ok(None);
        }
        self.prepare_role_model(workspace, "project_agent", None, true, cancel)
            .await
            .map(|(model, _)| Some(model))
    }

    fn recover_worker_selection(
        &self,
        origin: &Value,
        saved: Option<&Value>,
    ) -> Result<Value, RoleLoadFailure> {
        let admission = &origin["runtimeAdmission"];
        let identity: peer_protocol::runtime_harness::RuntimeFrozenIdentity =
            serde_json::from_value(admission["identity"].clone())
                .map_err(|_| RoleLoadFailure::at(Stage::Frozen, Cause::BindingInvalid))?;
        if identity.run_runtime_kind != peer_protocol::runtime_harness::RuntimeKind::Peer {
            return Err(RoleLoadFailure::at(Stage::Frozen, Cause::BindingInvalid));
        }
        // For an admitted continuation, the per-attempt identity is the
        // effective effort. The dispatch selection remains the queue snapshot.
        // Never consult the mutable next-turn preference during recovery.
        let route = &origin["workerRuntimeSelection"];
        let continued = origin["continueWorkerConversation"] == true
            && route["binding"]["kind"] == "peer"
            && route["binding"]["instanceId"] == identity.runtime_instance_id
            && identity
                .instance_config_fingerprint
                .as_ref()
                .is_some_and(|fp| !fp.is_empty() && route["fingerprint"] == *fp)
            && !identity.attempt_id.is_empty()
            && origin["activeAttemptId"] == identity.attempt_id
            && origin["executionGeneration"]
                .as_str()
                .is_some_and(|g| !g.is_empty() && admission["generation"] == g)
            && origin["followUpEpoch"]
                .as_u64()
                .is_some_and(|epoch| admission["epoch"] == epoch)
            && identity
                .model_provider_id
                .as_deref()
                .is_some_and(|s| !s.is_empty())
            && identity.model.as_deref().is_some_and(|s| !s.is_empty());
        let raw = &origin["modelSelection"]["worker"];
        let mut selection = saved
            .or_else(|| raw["modelProviderId"].is_string().then_some(raw))
            .cloned()
            .unwrap_or_else(|| json!({}));
        for (key, value) in [
            ("modelProviderId", identity.model_provider_id),
            ("modelId", identity.model),
            ("reasoningEffort", identity.effort),
        ] {
            if let Some(value) = value {
                if !selection[key].is_null()
                    && selection[key] != value
                    && !(continued && key == "reasoningEffort")
                {
                    return Err(RoleLoadFailure::at(Stage::Frozen, Cause::ModelMismatch));
                }
                selection[key] = value.into();
            }
        }
        if !selection["modelProviderId"].is_string() || !selection["modelId"].is_string() {
            return Err(RoleLoadFailure::at(Stage::Frozen, Cause::BindingInvalid));
        }
        peer_runtime::model_config::complete_frozen_selection(&self.data_home, &mut selection)
            .map_err(|e| {
                if e.code.starts_with("model_config_") {
                    RoleLoadFailure::at(Stage::Config, Cause::ConfigReadFailed)
                } else {
                    RoleLoadFailure::at(Stage::Frozen, Cause::ModelMismatch)
                }
            })?;
        Ok(selection)
    }

    async fn load_worker_model(
        &self,
        workspace_id: &str,
        origin: &Value,
        cancel: &CancellationToken,
    ) -> Result<NativeModel, RoleLoadFailure> {
        let legacy = origin["coordinationBinding"].is_object();
        let admission = &origin["runtimeAdmission"];
        let epoch = origin["followUpEpoch"].as_u64().unwrap_or(0);
        let has_identity = admission.is_object()
            && admission["epoch"] == epoch
            && origin["executionGeneration"]
                .as_str()
                .is_none_or(|g| admission["generation"] == g);
        let single: Option<peer_protocol::runtime_harness::RuntimeBinding> = origin
            .get("runtimeOverride")
            .map(|v| serde_json::from_value(v.clone()))
            .transpose()
            .map_err(|_| RoleLoadFailure::at(Stage::Frozen, Cause::BindingInvalid))?;
        let saved = frozen_worker_selection(origin);
        let recovered = (!legacy && has_identity)
            .then(|| self.recover_worker_selection(origin, saved))
            .transpose()?;
        let frozen = recovered.as_ref().or(saved);
        if !legacy && !has_identity && !origin["workerRuntimeSelection"].is_object() {
            let profile = self
                .host
                .profiles()
                .read_strict(workspace_id)
                .map_err(|_| RoleLoadFailure::at(Stage::Profile, Cause::ProfileMissing))?;
            let binding = single
                .as_ref()
                .or_else(|| profile.as_ref().and_then(|p| p.runtime_binding.as_ref()));
            if let Some(binding) = binding {
                return self
                    .prepare_role_model(workspace_id, "session_worker", Some(binding), true, cancel)
                    .await
                    .map(|(model, _)| model);
            }
        }
        let Some(frozen) = frozen else {
            return self
                .prepare_role_model(workspace_id, "session_worker", None, false, cancel)
                .await
                .map(|(model, _)| model);
        };
        self.load_frozen(frozen, cancel).await
    }
    async fn load_frozen(
        &self,
        frozen: &Value,
        cancel: &CancellationToken,
    ) -> Result<NativeModel, RoleLoadFailure> {
        let id = frozen["modelProviderId"].as_str().ok_or_else(|| {
            RoleLoadFailure::Model(FailureFacts::new(Stage::Frozen, Cause::BindingInvalid))
        })?;
        let (model, provider) = if let Some(loader) = &self.model_loader {
            let loaded = loader(
                self.data_home.clone(),
                Some(id.to_owned()),
                frozen["reasoningEffort"].as_str().map(str::to_owned),
                frozen["fastMode"] == true,
                cancel.clone(),
            )
            .await
            .map_err(|_| {
                RoleLoadFailure::Model(FailureFacts::new(Stage::ModelLoad, Cause::ModelLoadFailed))
            })?;
            (loaded.model, loaded.provider_id)
        } else {
            let model = load_model_diagnosed(&self.data_home, frozen, cancel)
                .await
                .map_err(|mut facts| {
                    if facts.stage == Stage::Selection {
                        facts.stage = Stage::Frozen;
                        facts.cause = Cause::ModelMismatch;
                    }
                    RoleLoadFailure::Model(facts)
                })?;
            let provider = model.provider_id().to_owned();
            (model, provider)
        };
        if provider != id
            || frozen["modelId"]
                .as_str()
                .is_some_and(|expected| model.model_id() != expected)
        {
            return Err(RoleLoadFailure::Model(FailureFacts::new(
                Stage::Frozen,
                Cause::ModelMismatch,
            )));
        }
        Ok(model)
    }
    async fn verifier_model(
        &self,
        workspace: &str,
        cancel: &CancellationToken,
    ) -> Option<NativeModel> {
        match self
            .load_model_for_role(workspace, "verifier", cancel)
            .await
        {
            Ok((model, _)) => Some(model),
            Err(_) => {
                stderr_line(format_args!(
                    "verification: {:?}",
                    FailureFacts::new(Stage::Verification, Cause::VerifierUnavailable)
                ));
                None
            }
        }
    }
    async fn load_model_for_role(
        &self,
        workspace_id: &str,
        role: &str,
        cancel: &CancellationToken,
    ) -> Result<(NativeModel, Option<String>), RoleLoadFailure> {
        self.prepare_role_model(workspace_id, role, None, true, cancel)
            .await
    }

    async fn prepare_role_model(
        &self,
        workspace_id: &str,
        role: &str,
        single: Option<&peer_protocol::runtime_harness::RuntimeBinding>,
        use_binding: bool,
        cancel: &CancellationToken,
    ) -> Result<(NativeModel, Option<String>), RoleLoadFailure> {
        let profile = self
            .host
            .profiles()
            .read_strict(workspace_id)
            .map_err(|_| {
                RoleLoadFailure::Model(FailureFacts::new(Stage::Profile, Cause::ProfileMissing))
            })?;
        let binding = single
            .or_else(|| profile.as_ref().and_then(|p| p.runtime_binding.as_ref()))
            .filter(|_| use_binding && matches!(role, "project_agent" | "session_worker"));
        if let Some(b) = binding {
            let harness_role = if role == "project_agent" {
                peer_runtime::harness::HarnessRole::Direct
            } else {
                peer_runtime::harness::HarnessRole::Worker
            };
            peer_runtime::harness::RuntimeCatalog::admit(b, harness_role)
                .await
                .map_err(RoleLoadFailure::Runtime)?;
        }
        let policy = profile.as_ref().and_then(|p| p.model_policy.as_ref());
        let requested = binding.filter(|b| b.model.is_some() || b.effort.is_some());
        let followed = if matches!(
            role,
            "memory_curator" | "objective_probe" | "compactor" | "visual_verifier"
        ) {
            profile.as_ref().and_then(|p| {
                let current = self.host.logical_main(p).ok().and_then(|id| {
                    self.host
                        .resolve_conversation_runtime_selection(workspace_id, &id)
                        .ok()
                });
                let binding = current
                    .as_ref()
                    .map(|v| &v.binding)
                    .or(p.runtime_binding.as_ref())?;
                peer_runtime::model_catalog::background_candidate(
                    &self.data_home,
                    role,
                    policy,
                    binding,
                )
            })
        } else {
            None
        };
        let resolved_role = match requested {
            None if followed.is_some() => Ok(followed.expect("checked")),
            Some(binding) => peer_runtime::model_catalog::resolve_harness_model(
                &self.data_home,
                role,
                policy,
                binding,
            ),
            None => resolve_role_model(&self.data_home, role, policy, None, None, None, false),
        };
        let explicit = requested.is_some() || has_role_model_config(&self.data_home, role, policy);
        let resolved_role = match resolved_role {
            Ok(selection) => Some(selection),
            Err(error) => {
                use peer_runtime::model_catalog::ExecSelectionErrorKind;
                let missing_config = error.kind == ExecSelectionErrorKind::ConfigurationUnavailable;
                if explicit || (self.model_loader.is_none() && missing_config) {
                    return Err(RoleLoadFailure::selection(error));
                }
                stderr_line(format_args!("model selection source=policy_default"));
                None
            }
        };
        if let Some(loader) = &self.model_loader {
            let (provider_id, effort) = match resolved_role {
                Some(sel) => (
                    Some(sel.entry.provider_id.clone()),
                    sel.selection["reasoningEffort"].as_str().map(str::to_owned),
                ),
                None => (None, None),
            };
            let loaded = loader(
                self.data_home.clone(),
                provider_id,
                effort,
                false,
                cancel.clone(),
            )
            .await
            .map_err(|_| RoleLoadFailure::at(Stage::ModelLoad, Cause::ModelLoadFailed))?;
            return Ok((loaded.model, Some(loaded.provider_id)));
        }
        let selection = match resolved_role {
            Some(selection) => selection,
            None => resolve_desktop_model(&self.data_home, None, None, false)
                .map_err(RoleLoadFailure::selection)?,
        };
        let model = load_model_diagnosed(&self.data_home, &selection.selection, cancel)
            .await
            .map_err(RoleLoadFailure::Model)?;
        Ok((model, Some(selection.entry.provider_id)))
    }

    async fn worker_selection_json(&self, workspace_id: &str, cancel: &CancellationToken) -> Value {
        let profile = self.host.profiles().read(workspace_id);
        let policy = profile.as_ref().and_then(|p| p.model_policy.as_ref());
        if let Some(binding) = profile.as_ref().and_then(|p| p.runtime_binding.as_ref())
            && (binding.model.is_some() || binding.effort.is_some())
        {
            return peer_runtime::model_catalog::resolve_harness_model(
                &self.data_home,
                "session_worker",
                policy,
                binding,
            )
            .map(|sel| sel.selection)
            .unwrap_or(Value::Null);
        }
        if let Ok(sel) = resolve_role_model(
            &self.data_home,
            "session_worker",
            policy,
            None,
            None,
            None,
            false,
        ) {
            return sel.selection;
        }
        if let Some(loader) = &self.model_loader {
            if let Ok(loaded) =
                loader(self.data_home.clone(), None, None, false, cancel.clone()).await
            {
                let mut selection = json!({
                    "providerId": loaded.provider_id,
                    "modelProviderId": loaded.provider_id,
                    "modelId": loaded.model.model_id(),
                    "family": loaded.model.provider(),
                });
                if !loaded.effort.is_empty() {
                    selection["reasoningEffort"] = json!(loaded.effort);
                }
                return selection;
            }
        } else if let Ok(resolved) = resolve_desktop_model(&self.data_home, None, None, false) {
            return resolved.selection;
        }
        json!({})
    }

    fn mark_main_chat_stopping(&self, workspace_id: &str, turn_id: &str) {
        if let Ok(mut set) = self.user_stopped_workspaces.lock() {
            set.insert(workspace_id.to_owned());
        }
        let conv_id =
            crate::worker_delivery_rpc::resolve_main_chat_conversation_id(self, workspace_id, None);
        crate::worker_delivery_rpc::sync_main_chat_slot(
            self,
            workspace_id,
            &conv_id,
            peer_store::matter::v11::ExecutionSlotPhase::Stopping,
            Some(turn_id.to_owned()),
            None,
        );
    }

    pub fn stop_turn(&self, workspace_id: &str, turn_id: &str) -> Value {
        if !self.host.holds_lease(workspace_id) {
            return json!({ "ok": false, "code": "HOST_OFFLINE" });
        }
        if self.parked_turns.cancel_turn(workspace_id, turn_id) {
            self.mark_main_chat_stopping(workspace_id, turn_id);
            return json!({ "ok": true, "turnId": turn_id, "stopping": true });
        }
        if self.host.cancel_scoped_turn(workspace_id, turn_id)
            || self.host.stop_logical_input(workspace_id, turn_id)
        {
            self.mark_main_chat_stopping(workspace_id, turn_id);
            return json!({"ok":true,"turnId":turn_id,"stopping":true});
        }
        let matched_turn = self.host.runner().activity_for_turn(workspace_id, turn_id);
        if let Ok(turns) = self.active_turns.lock()
            && let Some(entry) = turns.get(workspace_id)
        {
            let matches_activity = matched_turn
                .or_else(|| self.host.runner().activity_for(workspace_id))
                .is_some_and(|active| {
                    active.finished_at.is_none()
                        && !self
                            .host
                            .is_candidate_review_active(workspace_id, &active.conversation_id)
                        && (active.turn_id == turn_id
                            || entry.yielded_activity.as_ref().is_some_and(|yielded| {
                                yielded.turn_id == turn_id && yielded.work_id == active.work_id
                            }))
                });
            let matches_preparing = turn_id == format!("tick-{}", entry.tick_id)
                || turn_id == "preparing"
                || turn_id.starts_with("input-");
            if matches_activity || matches_preparing {
                entry.cancel.cancel();
                drop(turns);
                self.mark_main_chat_stopping(workspace_id, turn_id);
                return json!({ "ok": true, "turnId": turn_id, "stopping": true });
            }
        }
        json!({ "ok": false, "code": "STALE_TURN" })
    }

    pub fn cancel_live_worker(&self, session_id: &str, cause: &'static str) {
        self.host.supervisor().cancel_live_verification(session_id);
        if let Ok(workers) = self.active_workers.lock()
            && let Some(entry) = workers.get(session_id)
        {
            peer_runtime::harness::worker::record_worker_cancel_cause(&entry.cancel_cause, cause);
            entry.cancel.cancel();
        }
    }

    pub fn is_live_approval_mirrored(&self, approval_id: &str) -> Option<bool> {
        self.live_approvals
            .lock()
            .ok()
            .and_then(|g| g.get(approval_id).map(|w| w.mirrored_in_workspace))
    }

    pub fn settle_live_approval(
        &self,
        approval_id: &str,
        decision: LocalPermissionDecision,
    ) -> Option<bool> {
        self.settle_approval(approval_id, decision, None)
    }

    pub fn settle_reviewed_worker_approval(
        &self,
        challenge: &Value,
        decision: LocalPermissionDecision,
    ) -> Option<bool> {
        self.settle_approval(challenge["approvalId"].as_str()?, decision, Some(challenge))
    }

    fn settle_approval(
        &self,
        approval_id: &str,
        decision: LocalPermissionDecision,
        challenge: Option<&Value>,
    ) -> Option<bool> {
        let mut approvals = self.live_approvals.lock().ok()?;
        if let Some(challenge) = challenge
            && approvals.get(approval_id)?.mirrored_challenge.as_ref() != Some(challenge)
        {
            return None;
        }
        let waiter = approvals.remove(approval_id)?;
        let mirrored = waiter.mirrored_in_workspace;
        let _ = waiter.tx.send(decision);
        Some(mirrored)
    }

    pub async fn quiesce_workspace(&self, workspace_id: &str) {
        self.parked_turns.cancel_workspace(Some(workspace_id));
        self.host.cancel_candidate_reviews(Some(workspace_id));
        if let Ok(turns) = self.active_turns.lock()
            && let Some(entry) = turns.get(workspace_id)
        {
            entry.cancel.cancel();
        }
        if let Ok(maint) = self.active_maintenance.lock()
            && let Some(token) = maint.get(workspace_id)
        {
            token.cancel();
        }
        if let Ok(workers) = self.active_workers.lock() {
            for entry in workers.values() {
                if entry.workspace_id == workspace_id {
                    peer_runtime::harness::worker::record_worker_cancel_cause(
                        &entry.cancel_cause,
                        "host_lease_takeover",
                    );
                    entry.cancel.cancel();
                }
            }
        }
        if let Ok(mut pending) = self.live_approvals.lock() {
            let keys: Vec<String> = pending
                .iter()
                .filter(|(_, w)| w.workspace_id == workspace_id)
                .map(|(k, _)| k.clone())
                .collect();
            for k in keys {
                if let Some(waiter) = pending.remove(&k) {
                    let _ = waiter.tx.send(LocalPermissionDecision::Cancel);
                }
            }
        }
        self.wait_workspace_drained(workspace_id).await;
    }

    pub async fn wait_workspace_idle(&self, workspace_id: &str) {
        let lock = self.workspace_lock(workspace_id);
        let _guard = lock.lock().await;
    }

    async fn wait_workspace_drained(&self, workspace_id: &str) {
        let lock = self.workspace_lock(workspace_id);
        loop {
            let review_notified = self.candidate_reviews_changed.notified();
            tokio::pin!(review_notified);
            review_notified.as_mut().enable();
            let guard = lock.lock().await;
            let has_parked = self.parked_turns.contains(workspace_id);
            let has_reviews = self.host.active_candidate_review_count(workspace_id) > 0;
            if !has_parked && !has_reviews {
                return;
            }
            drop(guard);
            if has_parked {
                self.parked_turns.wait_for_resume(workspace_id).await;
            } else {
                review_notified.await;
            }
        }
    }

    async fn disable_and_drain(&self) {
        self.begin_shutdown();
        let mut workspaces: HashSet<String> = self
            .workspace_locks
            .lock()
            .map(|g| g.keys().cloned().collect())
            .unwrap_or_default();
        workspaces.extend(self.host.active_candidate_review_workspaces());
        for workspace in workspaces {
            let _ = tokio::time::timeout(
                Duration::from_secs(2),
                self.wait_workspace_drained(&workspace),
            )
            .await;
        }
        self.release_all_leases();
    }

    pub(crate) fn idle_for_exit(&self) -> bool {
        self.groups.idle()
            && self.active_routines.lock().is_ok_and(|v| v.is_empty())
            && self.active_turns.lock().is_ok_and(|v| v.is_empty())
            && self.active_workers.lock().is_ok_and(|v| v.is_empty())
            && self.active_maintenance.lock().is_ok_and(|v| v.is_empty())
            && self.live_approvals.lock().is_ok_and(|v| v.is_empty())
            && self.in_flight_retries.lock().is_ok_and(|v| v.is_empty())
            && self.host.active_candidate_review_workspaces().is_empty()
    }
    pub(crate) fn durable_idle(&self) -> bool {
        let home = &self.data_home;
        let approvals = peer_store::ApprovalStore::new(home);
        let clear = |ws: Option<&str>| {
            approvals.list(ws, None).is_ok_and(|rows| {
                rows.iter().all(|r| {
                    matches!(
                        r["state"].as_str(),
                        Some("approved" | "denied" | "cancelled" | "expired" | "stale")
                    )
                })
            })
        };
        clear(None)
            && self.active_profiles().iter().all(|p| {
                let w = &p.workspace_id;
                !self.parked_turns.contains(w)
                    && !needs_recovery_attention(home, w)
                    && !self.host.has_pending_work(w)
                    && clear(Some(w))
            })
            && peer_store::matter::v10::MatterKernelV10::open_live(home)
                .and_then(|k| k.has_unsettled_execution())
                .is_ok_and(|active| !active)
            && peer_store::routine::RoutineStore::new(home)
                .read::<_, peer_store::StoreError>(|tx| {
                    Ok(tx.active_runs()?.is_empty()
                        && tx
                            .list()?
                            .iter()
                            .all(|r| r.routine.archived || !r.routine.definition.enabled))
                })
                .is_ok_and(|v| v.unwrap_or(true))
    }

    pub fn begin_shutdown(&self) {
        self.parked_turns.cancel_workspace(None);
        self.host.cancel_candidate_reviews(None);
        {
            let mut wakes = self.wakes.lock().unwrap_or_else(|e| e.into_inner());
            self.enabled.store(false, Ordering::SeqCst);
            if let Some(token) = self
                .loop_cancel
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .take()
            {
                token.cancel();
            }
            wakes.active.clear();
        }
        self.host.runner().set_activity_listener(None);
        self.host.set_inputs_consumed_listener(None);
        self.host.set_group_listener(None);
        self.host.set_matter_changed_listener(None);
        *self
            .interaction_models
            .lock()
            .unwrap_or_else(|error| error.into_inner()) = None;
        if let Ok(turns) = self.active_turns.lock() {
            for entry in turns.values() {
                entry.cancel.cancel();
            }
        }
        if let Ok(workers) = self.active_workers.lock() {
            for entry in workers.values() {
                peer_runtime::harness::worker::record_worker_cancel_cause(
                    &entry.cancel_cause,
                    "host_shutdown",
                );
                entry.cancel.cancel();
            }
        }
        if let Ok(maint) = self.active_maintenance.lock() {
            for token in maint.values() {
                token.cancel();
            }
        }
        if let Ok(mut approvals) = self.live_approvals.lock() {
            for (_, waiter) in approvals.drain() {
                let _ = waiter.tx.send(LocalPermissionDecision::Cancel);
            }
        }
        if let Ok(mut expiries) = self.attention_expiries.lock() {
            for (_, (_, tok)) in expiries.drain() {
                tok.cancel();
            }
        }
    }

    pub fn release_all_leases(&self) {
        self.host.release_all_leases();
    }
}

struct DirectApprovalPermissionInput {
    due: Arc<Notify>,
    data_home: PathBuf,
    workspace_id: String,
    approvals: Arc<Mutex<HashMap<String, LiveApprovalWaiter>>>,
    peer: RpcPeer,
}

struct LiveApprovalRegistration<'a> {
    approvals: &'a Mutex<HashMap<String, LiveApprovalWaiter>>,
    id: &'a str,
}

impl Drop for LiveApprovalRegistration<'_> {
    fn drop(&mut self) {
        if let Ok(mut approvals) = self.approvals.lock() {
            approvals.remove(self.id);
        }
    }
}

impl PermissionInput for DirectApprovalPermissionInput {
    fn supports_project_creation_review(&self) -> bool {
        true
    }

    fn decide<'a>(
        &'a mut self,
        prompt: Value,
        cancel: &'a CancellationToken,
    ) -> Pin<Box<dyn Future<Output = LocalPermissionDecision> + 'a>> {
        Box::pin(async move {
            use LocalPermissionDecision::{Cancel, Unavailable};

            let approval = &prompt["approval"];
            let Some(id) = approval["approvalId"].as_str() else {
                return Unavailable;
            };
            if approval["workspaceId"] != self.workspace_id
                || !ApprovalStore::is_project_turn(approval)
                || approval["toolCallId"] != prompt["toolCallId"]
            {
                return Unavailable;
            }
            if !groups::observe_approval(&self.data_home, approval, false)
                || !routines::observe_approval(&self.data_home, approval, None)
            {
                return Unavailable;
            }
            if let Some(event) = groups::notification(&self.data_home) {
                let _ = self
                    .peer
                    .emit::<peer_contract::registry::GroupChatChanged>(event)
                    .await;
            }
            if let Some(event) = routines::notification() {
                let _ = self
                    .peer
                    .emit::<peer_contract::registry::RoutineChanged>(event)
                    .await;
            }
            let (tx, rx) = oneshot::channel();
            if let Ok(mut approvals) = self.approvals.lock() {
                if approvals.contains_key(id) {
                    return Unavailable;
                }
                approvals.insert(
                    id.to_owned(),
                    LiveApprovalWaiter {
                        workspace_id: self.workspace_id.clone(),
                        mirrored_in_workspace: false,
                        mirrored_challenge: None,
                        tx,
                    },
                );
            } else {
                return Unavailable;
            }
            let _registration = LiveApprovalRegistration {
                approvals: &self.approvals,
                id,
            };
            if self
                .peer
                .emit::<peer_contract::registry::ProjectBotChanged>(
                    peer_contract::events::BotChanged {
                        workspace_ids: vec![self.workspace_id.clone()],
                        ..Default::default()
                    },
                )
                .await
                .is_err()
            {
                return Unavailable;
            }
            self.due.notify_one();
            let _ = FOREGROUND_SLICE.try_with(|slice| slice.park(approval));
            let decision = tokio::select! {
                biased;
                _ = cancel.cancelled() => Cancel,
                decision = rx => decision.unwrap_or(Cancel),
            };
            if !groups::observe_approval(&self.data_home, approval, true)
                || !routines::observe_approval(&self.data_home, approval, Some(decision))
            {
                return Unavailable;
            }
            if let Some(event) = groups::notification(&self.data_home) {
                let _ = self
                    .peer
                    .emit::<peer_contract::registry::GroupChatChanged>(event)
                    .await;
            }
            if let Some(event) = routines::notification() {
                let _ = self
                    .peer
                    .emit::<peer_contract::registry::RoutineChanged>(event)
                    .await;
            }
            decision
        })
    }

    fn resume_after_decision(&mut self) -> Pin<Box<dyn Future<Output = ()> + '_>> {
        Box::pin(async {
            if let Ok(slice) = FOREGROUND_SLICE.try_with(Arc::clone) {
                slice.resume().await;
            }
        })
    }
}

struct BotApprovalPermissionInput {
    workspace_id: String,
    session_id: String,
    plan_id: String,
    task_name: Option<String>,
    matter_id: Option<String>,
    matter_dispatch_operation: Option<String>,
    data_home: PathBuf,
    peer: RpcPeer,
    live_approvals: Arc<Mutex<HashMap<String, LiveApprovalWaiter>>>,
    shutdown: CancellationToken,
}

fn current_bot_policy_stamp(data_home: &Path, workspace_id: &str) -> String {
    PolicyStore::new(data_home)
        .read_existing(workspace_id)
        .map(|pol| {
            format!(
                "bot:{}:{}:{}",
                pol.workspace_id, pol.conversation_id, pol.revision
            )
        })
        .unwrap_or_else(|_| "1".to_owned())
}

// The Host can drop the pending decision future on cancellation or policy drift.
struct WorkerApprovalMirror<'a> {
    store: ApprovalStore,
    row: Option<Value>,
    data_home: &'a Path,
    workspace_id: &'a str,
}

impl WorkerApprovalMirror<'_> {
    fn settle(&mut self, decision: LocalPermissionDecision) -> bool {
        let Some(row) = self.row.take() else {
            return false;
        };
        use LocalPermissionDecision::*;
        let drifted =
            row["policyRevision"] != current_bot_policy_stamp(self.data_home, self.workspace_id);
        let (state, decider, reason) = if drifted {
            (
                ApprovalState::Expired,
                ApprovalDecision::Policy,
                Some("permission_policy_changed"),
            )
        } else {
            match decision {
                Approve | ApproveSession => {
                    (ApprovalState::Approved, ApprovalDecision::LocalUser, None)
                }
                Deny | ApprovePersistent => (
                    ApprovalState::Denied,
                    ApprovalDecision::LocalUser,
                    Some("local_user_denied"),
                ),
                Timeout => (
                    ApprovalState::Expired,
                    ApprovalDecision::Policy,
                    Some("permission_timeout"),
                ),
                Unavailable => (
                    ApprovalState::Expired,
                    ApprovalDecision::Policy,
                    Some("permission_unavailable"),
                ),
                Cancel => (
                    ApprovalState::Cancelled,
                    ApprovalDecision::Policy,
                    Some("permission_cancelled"),
                ),
            }
        };
        self.store
            .decide(&row, state, decider, &now_iso(), reason, None)
            .is_ok()
    }
}

impl Drop for WorkerApprovalMirror<'_> {
    fn drop(&mut self) {
        let _ = self.settle(LocalPermissionDecision::Cancel);
    }
}

impl PermissionInput for BotApprovalPermissionInput {
    fn decide<'a>(
        &'a mut self,
        prompt: Value,
        cancel: &'a CancellationToken,
    ) -> Pin<Box<dyn Future<Output = LocalPermissionDecision> + 'a>> {
        Box::pin(async move {
            use LocalPermissionDecision::{Cancel, Unavailable};
            let source = &prompt["approval"];
            let (
                Some(id),
                Some(call),
                Some(capability),
                Some(conversation),
                Some(stream),
                Some(digest),
                Some(stamp),
                Some(created),
                Some(deadline),
            ) = (
                source["approvalId"].as_str(),
                prompt["toolCallId"].as_str(),
                source["capabilityId"].as_str(),
                source["conversationId"].as_str(),
                source["streamId"].as_str(),
                source["argsDigest"].as_str(),
                source["policyRevision"].as_str(),
                source["createdAt"].as_str(),
                source["deadlineAt"].as_str(),
            )
            else {
                return Unavailable;
            };
            if source["state"] != "open"
                || !source["workspaceId"].is_null()
                || prompt["capabilityId"] != capability
            {
                return Unavailable;
            }
            if current_bot_policy_stamp(&self.data_home, &self.workspace_id) != stamp {
                return Cancel;
            }
            let store = ApprovalStore::new(&self.data_home);
            let Ok(prepared) = store.prepare_worker_mirror(
                &HostApproval {
                    approval_id: id,
                    workspace_id: Some(&self.workspace_id),
                    conversation_id: conversation,
                    stream_id: stream,
                    plan_id: Some(&self.plan_id),
                    session_id: Some(&self.session_id),
                    capability_id: capability,
                    args_digest: digest,
                    policy_revision: stamp,
                    created_at: created,
                    deadline_at: Some(deadline),
                },
                WorkerApproval {
                    tool_call_id: call,
                    review: prompt["approvalReview"].as_str(),
                    risk_level: prompt["riskLevel"].as_str(),
                    allowed_decisions: &prompt["allowedDecisions"],
                    task_name: self.task_name.as_deref(),
                    matter_id: self.matter_id.as_deref(),
                    matter_dispatch_operation: self.matter_dispatch_operation.as_deref(),
                },
            ) else {
                return Unavailable;
            };
            // A reader can act on the first durable LF immediately. Register
            // the exact challenge first so even that decision reaches rx.
            let (tx, rx) = oneshot::channel();
            {
                let Ok(mut approvals) = self.live_approvals.lock() else {
                    return Unavailable;
                };
                if approvals.contains_key(id) {
                    return Unavailable;
                }
                approvals.insert(
                    id.to_owned(),
                    LiveApprovalWaiter {
                        workspace_id: self.workspace_id.clone(),
                        mirrored_in_workspace: true,
                        mirrored_challenge: Some(prepared.challenge().clone()),
                        tx,
                    },
                );
            }
            let _registration = LiveApprovalRegistration {
                approvals: &self.live_approvals,
                id,
            };
            let Ok(row) = prepared.publish() else {
                return Unavailable;
            };
            let mut mirror = WorkerApprovalMirror {
                store,
                row: Some(row),
                data_home: &self.data_home,
                workspace_id: &self.workspace_id,
            };

            let _ = self
                .peer
                .emit::<peer_contract::registry::ProjectBotChanged>(
                    peer_contract::events::BotChanged {
                        workspace_ids: vec![self.workspace_id.clone()],
                        ..Default::default()
                    },
                )
                .await;

            let sleep_timer = tokio::time::sleep(DEFAULT_PERMISSION_WAIT);
            tokio::pin!(sleep_timer);
            let mut decision = tokio::select! {
                biased;
                _ = cancel.cancelled() => Cancel,
                _ = self.shutdown.cancelled() => Cancel,
                _ = &mut sleep_timer => LocalPermissionDecision::Timeout,
                res = rx => res.unwrap_or(Cancel),
            };
            if current_bot_policy_stamp(&self.data_home, &self.workspace_id) != stamp {
                decision = Cancel;
            }
            if mirror.settle(decision) {
                decision
            } else {
                Unavailable
            }
        })
    }
}

#[cfg(test)]
pub(crate) mod wake_tests;

#[cfg(test)]
mod yielded_turn_tests {
    use super::*;
    use crate::{
        CoreEngine, CoreServerConfig, ResolvedTurnModel, project_bot_live::handle_stop_response,
    };
    use peer_runtime::model::{ModelConfig, wire::Wire};

    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::TcpListener,
    };

    #[tokio::test]
    async fn delegated_worker_loads_its_frozen_model_and_effort() {
        let home = tempfile::tempdir().unwrap();
        let mut config = CoreServerConfig::new("0.1.0-test", home.path().to_owned());
        let calls = Arc::new(Mutex::new(Vec::new()));
        let recorded = Arc::clone(&calls);
        config.model_loader = Some(Arc::new(move |_, id, effort, fast, _| {
            recorded
                .lock()
                .unwrap()
                .push((id.clone(), effort.clone(), fast));
            Box::pin(async move {
                Ok(ResolvedTurnModel {
                    model: NativeModel::new(
                        ModelConfig {
                            endpoint: "http://127.0.0.1:9/v1/chat/completions".into(),
                            model: "test-model".into(),
                            provider: "openai".into(),
                            wire: Wire::Chat,
                            generation: Default::default(),
                        },
                        None,
                        Duration::from_secs(1),
                    )
                    .unwrap(),
                    provider_id: id.unwrap_or_else(|| "default-model".into()),
                    effort: effort.unwrap_or_else(|| "low".into()),
                })
            })
        }));
        let cancel = CancellationToken::new();
        let engine = CoreEngine::new(config, cancel.clone(), None).unwrap();
        let mut origin = json!({ "modelSelection": { "worker": {
            "modelProviderId": "worker-entry", "providerId": "worker-channel", "family": "openai",
            "modelId": "test-model", "reasoningEffort": "high", "fastMode": true,
        } } });
        engine
            .project_host
            .load_worker_model("worker-workspace", &origin, &cancel)
            .await
            .unwrap();
        origin["modelSelection"]["worker"]
            .as_object_mut()
            .unwrap()
            .remove("reasoningEffort");
        engine
            .project_host
            .load_worker_model("worker-workspace", &origin, &cancel)
            .await
            .unwrap();
        assert_eq!(
            *calls.lock().unwrap(),
            vec![
                (Some("worker-entry".into()), Some("high".into()), true),
                (Some("worker-entry".into()), None, true),
            ]
        );
        origin["modelSelection"]["worker"]["modelProviderId"] = json!("recovery-entry");
        origin["runtimeAdmission"] = json!({"generation":"g","epoch":0,"identity":{
            "runRuntimeKind":"peer","runtimeInstanceId":"local:peer","modelProviderId":"recovery-entry",
            "model":"test-model","effort":"low","runId":"run","turnId":"turn","attemptId":"attempt"}});
        engine
            .project_host
            .load_worker_model("worker-workspace", &origin, &cancel)
            .await
            .unwrap();
        assert_eq!(
            calls.lock().unwrap().last(),
            Some(&(Some("recovery-entry".into()), Some("low".into()), true))
        );
        let calls_before = calls.lock().unwrap().len();
        origin["runtimeAdmission"]["identity"]["model"] = json!("sk-CANARY-SECRET-999");
        let error = engine
            .project_host
            .load_worker_model("worker-workspace", &origin, &cancel)
            .await
            .err()
            .unwrap();
        assert!(matches!(
            error,
            RoleLoadFailure::Model(FailureFacts {
                stage: Stage::Frozen,
                cause: Cause::ModelMismatch,
                ..
            })
        ));
        assert!(!format!("{error:?}").contains("CANARY"));
        assert_eq!(calls.lock().unwrap().len(), calls_before);
        let blocked = json!({"kind":"acp","acpProductId":"future"});
        let binding = serde_json::from_value(blocked.clone()).unwrap();
        for err in [
            engine
                .project_host
                .prepare_role_model(
                    "worker-workspace",
                    "project_agent",
                    Some(&binding),
                    true,
                    &cancel,
                )
                .await
                .err()
                .unwrap(),
            engine
                .project_host
                .load_worker_model(
                    "worker-workspace",
                    &json!({"runtimeOverride":blocked}),
                    &cancel,
                )
                .await
                .err()
                .unwrap(),
        ] {
            assert_eq!(err.code(), "runtime_kind_reserved");
        }
        assert_eq!(calls.lock().unwrap().len(), 3);
        let resolved = engine
            .project_host
            .worker_selection_json("worker-workspace", &cancel)
            .await;
        assert_eq!(resolved["modelProviderId"], "default-model");
        assert_eq!(resolved["reasoningEffort"], "low");
    }

    #[tokio::test]
    async fn stop_response_during_yield_handoff_prevents_next_dispatch() {
        let home = tempfile::tempdir().unwrap();
        let workspace = tempfile::tempdir().unwrap();
        for index in 0..14 {
            std::fs::create_dir(workspace.path().join(format!("handoff-{index}"))).unwrap();
        }
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!(
            "http://{}/v1/chat/completions",
            listener.local_addr().unwrap()
        );
        let mock = tokio::spawn(async move {
            for i in 0..14 {
                let (mut stream, _) = listener.accept().await.unwrap();
                // Drain the whole request before closing the connection after the SSE reply.
                let mut request = Vec::new();
                let mut chunk = [0; 4096];
                loop {
                    let n = stream.read(&mut chunk).await.unwrap();
                    assert!(n > 0);
                    request.extend_from_slice(&chunk[..n]);
                    if let Some(end) = request.windows(4).position(|w| w == b"\r\n\r\n") {
                        let header = std::str::from_utf8(&request[..end]).unwrap();
                        let length = header
                            .lines()
                            .filter_map(|l| l.split_once(':'))
                            .find(|(k, _)| k.eq_ignore_ascii_case("content-length"))
                            .unwrap()
                            .1
                            .trim()
                            .parse::<usize>()
                            .unwrap();
                        if request.len() >= end + 4 + length {
                            break;
                        }
                    }
                }
                let delta = json!({"choices":[{"index":0,"delta":{"tool_calls":[{
                    "index":0,"id":format!("handoff-{i}"),"type":"function",
                    "function":{"name":"list_files","arguments":json!({"path":format!("handoff-{i}")}).to_string()}
                }]},"finish_reason":"tool_calls"}]});
                let body = format!("data: {delta}\n\ndata: [DONE]\n\n");
                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",
                    body.len()
                );
                stream.write_all(response.as_bytes()).await.unwrap();
            }
            listener
        });
        let mut config = CoreServerConfig::new("0.1.0-test", home.path().to_owned());
        config.model_loader = Some(Arc::new(move |_, _, _, _, _| {
            let endpoint = endpoint.clone();
            Box::pin(async move {
                Ok(ResolvedTurnModel {
                    model: NativeModel::new(
                        ModelConfig {
                            endpoint,
                            model: "mock-gpt".into(),
                            provider: "openai".into(),
                            wire: Wire::Chat,
                            generation: Default::default(),
                        },
                        None,
                        Duration::from_secs(5),
                    )
                    .unwrap(),
                    provider_id: "mock-provider".into(),
                    effort: "default".into(),
                })
            })
        }));
        let engine = CoreEngine::new(config, CancellationToken::new(), None).unwrap();
        let ctx = engine.context_for_client(1);
        let runtime = &engine.project_host;
        runtime.enabled.store(true, Ordering::SeqCst);
        let (entry, profile) = runtime
            .host
            .bind_workspace(workspace.path(), Some("Handoff Bot"))
            .unwrap();
        let ws = &entry.workspace_id;
        wake_tests::catalog(home.path(), "mock-gpt");
        wake_tests::register_scoped(runtime, ws);
        let conv_id = runtime.host.logical_main(&profile).unwrap();
        runtime.host.ensure_lease(ws).unwrap();
        runtime.set_recovery_ready(ws);
        runtime
            .host
            .submit_user_input(ws, "stop-handoff", "Inspect this project", None)
            .unwrap();
        use peer_store::matter::v10 as db;
        let mut k = db::MatterKernelV10::open_live(home.path()).unwrap();
        let now = || chrono::Utc::now().timestamp_millis();
        let filter = db::DueScheduleFilter {
            sources: Some(vec![db::DueKind::Input]),
            ..Default::default()
        };
        let item = k
            .peek_next_due_work(now(), &filter)
            .unwrap()
            .ready_items
            .pop()
            .unwrap();
        let writer = k.workspace_writer_state(ws).unwrap().unwrap();
        let job = logical_input::claim(
            runtime.clone(),
            &mut k,
            item,
            now(),
            CancellationToken::new(),
            writer,
            runtime.host.lease_epoch(ws).unwrap(),
        )
        .unwrap();
        let commit = tokio::time::timeout(Duration::from_secs(30), job)
            .await
            .unwrap();
        commit(&mut k, now()).unwrap();
        let (state, turn, _) = wake_tests::attempt(home.path(), "stop-handoff");
        assert_eq!(state, "suspended");
        let turn = turn.unwrap();
        let records = logical_fixture::private_records(home.path(), &conv_id);
        let yielded = records
            .iter()
            .find(|r| r["kind"] == "agent_turn" && r["turnId"] == turn)
            .unwrap();
        assert_eq!(yielded["meta"]["traceSummary"]["steps"], 14, "{yielded}");
        assert_eq!(yielded["meta"]["traceSummary"]["failures"], 0);
        let result = handle_stop_response(&ctx, json!({"workspaceId":ws,"turnId":turn})).unwrap();
        assert_eq!(result["ok"], true, "{result}");
        assert_eq!(
            wake_tests::attempt(home.path(), "stop-handoff").0,
            "cancelled"
        );
        assert!(
            k.peek_next_due_work(now() + 120000, &filter)
                .unwrap()
                .ready_items
                .is_empty()
        );
        let listener = mock.await.unwrap();
        assert!(
            tokio::time::timeout(Duration::from_millis(100), listener.accept())
                .await
                .is_err()
        );
        assert!(
            runtime
                .host
                .find_reply_for_input(ws, "stop-handoff")
                .unwrap()
                .is_none()
        );
        engine.shutdown_and_drain().await;
    }

    #[tokio::test]
    async fn publish_tick_result_error_promotes_queued_matter_handoff_run() {
        let home = tempfile::tempdir().unwrap();
        let workspace = tempfile::tempdir().unwrap();
        let engine = CoreEngine::new(
            CoreServerConfig::new("0.1.0-test", home.path().to_owned()),
            CancellationToken::new(),
            None,
        )
        .unwrap();
        let ctx = engine.context_for_client(1);
        let runtime = Arc::clone(&ctx.project_host);
        let (entry, profile) = runtime
            .host
            .bind_workspace(workspace.path(), Some("ErrPromote"))
            .unwrap();
        let ws = &entry.workspace_id;
        let conv_id = profile.agent_conversation_id.unwrap();
        runtime.host.ensure_lease(ws).unwrap();

        let service = peer_project_agent::matter::MatterService::new(home.path());
        let turn = peer_project_agent::matter::LiveDispatch {
            scope: ws,
            workspace: workspace.path(),
            conversation_id: &conv_id,
            anchors: &["anchor-1".into()],
            holds_lease: true,
        };
        let opened = service
            .dispatch_supervised(
                runtime.host.supervisor(),
                &turn,
                &json!({
                    "operationId": "op-err-dispatch",
                    "title": "Queued handoff",
                    "goal": "Promote even if tick returns Err",
                    "doneMeans": "Promoted",
                    "specBody": "Spec\n","deliveryContract":"research_report",
                    "isolation": "none",
                }),
            )
            .unwrap();
        let handed = service
            .handoff_supervised(
                runtime.host.supervisor(),
                &turn,
                &json!({
                    "matterId": opened["matterId"],
                    "operationId": "op-err-handoff",
                    "brief": "Replacement run\n",
                }),
            )
            .unwrap();
        let next_run = handed["runId"].as_str().unwrap().to_owned();
        assert_eq!(
            runtime
                .host
                .supervisor()
                .find_plan_by_session(ws, &next_run)
                .unwrap()["delegationOrigin"]["phase"],
            "queued"
        );

        let turn_cancel = CancellationToken::new();
        runtime.publish_tick_result(
            ws,
            Some(&conv_id),
            (false, 0),
            &turn_cancel,
            Err(peer_project_agent::ProjectError::code(
                "runtime_acp_request_failed",
            )),
        );
        assert_eq!(
            runtime
                .host
                .supervisor()
                .find_plan_by_session(ws, &next_run)
                .unwrap()["delegationOrigin"]["phase"],
            "running"
        );
        engine.shutdown_and_drain().await;
    }
}

#[cfg(test)]
mod image_approval_tests {
    use super::*;
    use crate::{
        project_bot_live::handle_decide_approval,
        server::{CoreEngine, CoreServerConfig},
    };

    #[tokio::test]
    async fn open_image_read_requires_live_claim_and_only_task_writes_grant() {
        let home = tempfile::tempdir().unwrap();
        let path = home.path();
        let engine = CoreEngine::new(
            CoreServerConfig::new("0.1.0-test", path.to_owned()),
            CancellationToken::new(),
            None,
        )
        .unwrap();
        let ctx = engine.context_for_client(1);
        let workspace = "ws-image";
        let at = now_iso();
        let scope = json!({"capabilityId": "local.image.read", "action": "read_image_for_model",
            "path": path.join("shot.png"), "workspacePath": null,
            "fileIdentity": {"dev": 1, "ino": 2, "size": 3, "mtimeMs": 4.5, "ctimeMs": 5.5}});
        let dir = path.join("project-runtime").join(workspace);
        std::fs::create_dir_all(&dir).unwrap();
        let fixtures = ["once", "reject", "cancel", "invalid", "task"].map(|id| {
            json!({"approvalId": id, "workspaceId": workspace, "capabilityId": "local.image.read",
                "conversationId": "conversation", "state": "open", "summary": "image",
                "createdAt": at, "policyRevision": "1", "argsDigest": "0".repeat(64),
                "imageReadScope": if id == "invalid" { Value::Null } else { scope.clone() }})
        });
        std::fs::write(
            dir.join("approvals.jsonl"),
            fixtures
                .iter()
                .map(|row| format!("{row}\n"))
                .collect::<String>(),
        )
        .unwrap();
        let store = ApprovalStore::new(path);
        for (id, decision, duration, expected, expected_state, reason) in [
            (
                "once",
                "approve",
                "once",
                LocalPermissionDecision::Approve,
                ApprovalState::Approved,
                None,
            ),
            (
                "reject",
                "reject",
                "denied",
                LocalPermissionDecision::Deny,
                ApprovalState::Denied,
                Some("local_user_denied"),
            ),
            (
                "cancel",
                "cancel",
                "denied",
                LocalPermissionDecision::Cancel,
                ApprovalState::Cancelled,
                Some("permission_cancelled"),
            ),
            (
                "invalid",
                "approve",
                "task",
                LocalPermissionDecision::Deny,
                ApprovalState::Open,
                None,
            ),
            (
                "task",
                "approve",
                "task",
                LocalPermissionDecision::Approve,
                ApprovalState::Approved,
                None,
            ),
        ] {
            let (tx, rx) = oneshot::channel();
            ctx.project_host.live_approvals.lock().unwrap().insert(
                id.to_owned(),
                LiveApprovalWaiter {
                    workspace_id: workspace.to_owned(),
                    mirrored_in_workspace: true,
                    mirrored_challenge: None,
                    tx,
                },
            );
            let row = store
                .list(Some(workspace), None)
                .unwrap()
                .into_iter()
                .find(|row| row["approvalId"] == id)
                .unwrap();
            let mut params = json!({"workspaceId": workspace, "approvalId": id, "decision": decision, "duration": duration});
            if id == "invalid" {
                let result = handle_decide_approval(&ctx, params.clone()).await.unwrap();
                assert_eq!(
                    result,
                    json!({"ok": false, "code": "IMAGE_AUTHORIZATION_UNAVAILABLE"})
                );
                assert_eq!(ctx.project_host.is_live_approval_mirrored(id), Some(true));
                // Rejecting a malformed request must still settle the waiter.
                params["decision"] = json!("reject");
            }
            let state = if id == "invalid" {
                ApprovalState::Denied
            } else {
                expected_state
            };
            let reason = if id == "invalid" {
                Some("local_user_denied")
            } else {
                reason
            };
            let waiter = async {
                let actual = rx.await.unwrap();
                assert_eq!(actual, expected);
                store
                    .decide(
                        &row,
                        state,
                        ApprovalDecision::LocalUser,
                        &now_iso(),
                        reason,
                        None,
                    )
                    .unwrap()
            };
            let (result, decided) = tokio::join!(handle_decide_approval(&ctx, params), waiter);
            assert_eq!(result.unwrap(), json!({"ok": true, "approval": decided}));
            let rows = store.list(Some(workspace), None).unwrap();
            let grants: Vec<_> = rows
                .iter()
                .filter(|row| row.get("imageReadGrant").is_some())
                .collect();
            assert_eq!(grants.len(), usize::from(id == "task"), "{id}");
            if id == "task" {
                assert_eq!(grants[0]["imageReadGrant"]["scope"], scope);
            }
        }
        engine.shutdown_and_drain().await;
    }
}

#[cfg(test)]
mod handoff_recovery_tests;
#[cfg(test)]
pub(crate) use handoff_recovery_tests::fixture::seed_injected_model;

#[cfg(test)]
mod autonomous_progression_tests;

#[cfg(test)]
mod r46_scheduler_tests;

#[cfg(test)]
#[path = "../../peer-project-agent/tests/support/logical_fixture.rs"]
pub(crate) mod logical_fixture;

#[cfg(test)]
mod roster_observation {
    use super::*;
    use crate::{CoreEngine, CoreServerConfig, project_bot_read::handle_bot_list};

    #[tokio::test]
    async fn retain_subscriptions_until_a_complete_unfiltered_roster_confirms_absence() {
        let home = tempfile::tempdir().unwrap();
        let path = home.path();
        let engine = CoreEngine::new(
            CoreServerConfig::new("0.1.0-test", path.to_owned()),
            CancellationToken::new(),
            None,
        )
        .unwrap();
        let context = engine.context_for_client(1);
        let active = CancellationToken::new();
        engine
            .project_host
            .attention_expiries
            .lock()
            .unwrap()
            .insert("unseen".into(), ("pending".into(), active.clone()));
        let projects = path.join("projects");
        if projects.exists() {
            std::fs::rename(&projects, path.join("saved-projects")).unwrap();
        }
        std::fs::write(&projects, b"not a directory").unwrap();
        let list = |params| handle_bot_list(&context, params);
        assert!(list(json!({})).is_err());
        assert!(!active.is_cancelled());
        std::fs::rename(&projects, path.join("bad-source")).unwrap();
        std::fs::create_dir_all(projects.join("broken")).unwrap();
        std::fs::write(projects.join("broken/profile.json"), "{").unwrap();
        assert!(list(json!({})).is_err());
        let ws = "ws-healthy";
        let (profile, _) = peer_project_agent::BotProfileStore::new(path)
            .create(&peer_project_agent::CreateBotProfile {
                workspace_id: ws,
                display_name: "Healthy",
                managed: false,
                agent_conversation_id: "22222222-2222-4222-8222-000000000000",
                avatar_salt: "salt",
            })
            .unwrap();
        let mut k = peer_store::matter::v10::MatterKernelV10::open_live(path).unwrap();
        let l = k
            .register_bot(ws, profile.registration_id.as_deref().unwrap())
            .unwrap();
        assert_eq!(
            list(json!({"initialRoster":true})).unwrap()["isolatedProjects"],
            1
        );
        let ordinary = list(json!({})).unwrap();
        assert_eq!(ordinary["items"][0]["logicalConversationId"], l);
        assert!(ordinary.get("isolatedProjects").is_none());
        assert!(!active.is_cancelled());
        std::fs::rename(projects.join("broken"), path.join("bad-item")).unwrap();
        assert_eq!(
            list(json!({"query":"does not match"})).unwrap()["items"],
            json!([])
        );
        assert!(!active.is_cancelled());
        // The real list query has completed. Hold its receiver across D:
        // the stale complete list must not cancel the still-live subscription.
        let start = std::time::Instant::now();
        let deadline = start + std::time::Duration::from_millis(100);
        let late = {
            let _guard = peer_store::ReadDeadline::enter(deadline);
            crate::project_bot_read::prepare_list(&context, json!({})).unwrap()
        };
        let ready = start.elapsed();
        assert!(std::time::Instant::now() < deadline);
        let (release, wait) = tokio::sync::oneshot::channel();
        tokio::spawn(async move {
            tokio::time::sleep_until(deadline.into()).await;
            let _ = release.send(());
        });
        wait.await.unwrap();
        assert!(late.adopt(&context, deadline).is_err());
        eprintln!(
            "list ready={ready:?} deadline=100ms adoption={:?}",
            start.elapsed()
        );
        assert!(!active.is_cancelled());
        std::fs::rename(projects.join(ws), path.join("archived")).unwrap();
        assert_eq!(list(json!({})).unwrap()["items"], json!([]));
        assert!(active.is_cancelled());
        engine.shutdown_and_drain().await;
    }
}

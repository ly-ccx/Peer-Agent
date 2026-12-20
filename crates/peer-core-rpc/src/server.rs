use crate::{
    classic::{self, ModelLoader},
    classic_conversations,
    classic_goal::{self, ClassicGoalRegistry},
    classic_llm, classic_mcp, classic_skills,
    classic_streams::ClassicStreamRegistry,
    classic_usage, project, project_bot_live,
    project_host::ProjectHostRuntime,
    project_io::{self, ProjectIo},
    protocol::{
        CapabilitiesListResult, CoreCapabilitiesSummary, DEFAULT_REVERSE_TIMEOUT,
        DaemonStatusResult, ExternalCapabilityManifest, InitializeParams, InitializeResult,
        MAX_FRAME_BYTES, MAX_PENDING_HOST_CALLS, PROTOCOL_VERSION, PingParams, PingResult,
        RpcError, ServerInfo, ShutdownResult,
    },
    transport::{BoundedLineReader, FrameWriter, FrameWriterHandle, encode_frame},
};
use peer_project_agent::memory::migration::{
    MEMORY_WRITER_FLOOR, MemoryRootStatus, memory_root_status,
};
use peer_protocol::{JsonDecodeError, JsonLimits, decode_json_bounded};
use peer_runtime::{
    CancellationToken,
    conversation_host::{ConversationAccess, NativeConversationRuntime},
};
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet},
    fmt, io,
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};
use tokio::{
    io::{AsyncRead, AsyncWrite},
    sync::{Notify, mpsc, oneshot},
    task::JoinSet,
};

const MAX_INBOUND_STRING_BYTES: usize = MAX_FRAME_BYTES;
const SHUTDOWN_DRAIN_TIMEOUT: Duration = Duration::from_secs(2);
const MULTI_CLIENT_NOTIFY_TIMEOUT: Duration = Duration::from_millis(250);

fn handle_profile_update(ctx: &ServerContext, params: Value) -> Result<Value, RpcError> {
    crate::project_bot::handle_profile_update(ctx, params)
}

fn profile_admission_denial(denied: peer_runtime::harness::RuntimeDenied) -> Value {
    let mut receipt = json!({"ok":false,"code":denied.code,"diagnostics":denied.blockers});
    if let Some(diagnostic) = denied.diagnostic() {
        receipt["diagnostic"] = json!(diagnostic);
    }
    receipt
}

#[cfg(test)]
mod probe_receipt_tests {
    use super::*;
    use peer_protocol::runtime_harness::{RuntimeAdmissionDiagnostic, RuntimeKind};
    use peer_runtime::harness::{HarnessRole, RuntimeDenied};

    #[test]
    fn profile_denial_projects_unconfirmed_stop_with_its_original_code_and_phase() {
        let receipt = profile_admission_denial(RuntimeDenied {
            code: "runtime_stop_unconfirmed",
            role: HarnessRole::Direct,
            kind: RuntimeKind::Codex,
            version: None,
            blockers: vec![RuntimeAdmissionDiagnostic {
                code: "runtime_stop_unconfirmed".into(),
                missing_capability: "probe_version_cleanup".into(),
                reason: "Runtime probe failed during version_cleanup.".into(),
            }],
        });
        assert_eq!(receipt["code"], "runtime_stop_unconfirmed");
        assert_eq!(
            receipt["diagnostics"][0]["code"],
            "runtime_stop_unconfirmed"
        );
        assert_eq!(
            receipt["diagnostic"],
            json!({"stage":"version_cleanup","diagnosticCode":"runtime_stop_unconfirmed"})
        );
    }
}

fn classic_domains() -> Vec<String> {
    vec![
        "core".into(),
        "classic.chat".into(),
        "classic.goal".into(),
        "classic.conversations".into(),
        "classic.usage".into(),
        "classic.skills".into(),
        "routine".into(),
        "group.chat".into(),
        "classic.mcp".into(),
        "classic.llm".into(),
        "project.memory".into(),
        "project.objectives".into(),
        "project.profile".into(),
        "project.access".into(),
        "project.bot".into(),
        "project.matter".into(),
    ]
}

pub type RoutineClock = Arc<dyn Fn() -> chrono::DateTime<chrono::Utc> + Send + Sync>;

#[derive(Clone)]
pub struct CoreServerConfig {
    pub version: String,
    pub data_home: PathBuf,
    pub reverse_request_timeout: Duration,
    pub model_loader: Option<ModelLoader>,
    pub routine_clock: Option<RoutineClock>,
    pub routine_timeout: Duration,
}

impl fmt::Debug for CoreServerConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CoreServerConfig")
            .field("version", &self.version)
            .field("data_home", &self.data_home)
            .field("reverse_request_timeout", &self.reverse_request_timeout)
            .field("has_model_loader", &self.model_loader.is_some())
            .finish()
    }
}

impl CoreServerConfig {
    pub fn new(version: impl Into<String>, data_home: PathBuf) -> Self {
        Self {
            version: version.into(),
            data_home,
            reverse_request_timeout: DEFAULT_REVERSE_TIMEOUT,
            model_loader: None,
            routine_clock: None,
            routine_timeout: peer_runtime::background_deadline::UNATTENDED_TIMEOUT,
        }
    }
}

#[derive(Debug, Clone)]
pub struct DaemonRuntimeMeta {
    pub transport: String,
    pub endpoint: String,
    pub auth_token: String,
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

type PendingMap = HashMap<String, oneshot::Sender<Result<Value, RpcError>>>;

/// One connection owns both the reverse-call ID and its cancellation frame.
struct PendingReverseCall {
    pending: Arc<Mutex<PendingMap>>,
    writer: FrameWriter,
    id: String,
    sent: bool,
}

impl Drop for PendingReverseCall {
    fn drop(&mut self) {
        let unresolved = self
            .pending
            .lock()
            .is_ok_and(|mut map| map.remove(&self.id).is_some());
        if self.sent
            && unresolved
            && let Ok(runtime) = tokio::runtime::Handle::try_current()
        {
            let writer = self.writer.clone();
            let notice =
                json!({"jsonrpc":"2.0","method":"$/cancelRequest","params":{"id":self.id}});
            // Backpressure on cancellation must not extend the caller's deadline.
            runtime.spawn(async move {
                let _ = writer.send_value(&notice).await;
            });
        }
    }
}

struct ClientSlot {
    desktop_browser: Option<peer_browser::host_bridge::DesktopRegistration>,
    writer: FrameWriter,
    initialized: bool,
    client_info: Option<crate::protocol::ClientInfo>,
    external_capabilities: Vec<ExternalCapabilityManifest>,
    pending: Arc<Mutex<PendingMap>>,
}

pub struct PeerHub {
    next_client_id: AtomicU64,
    next_host_call_id: AtomicU64,
    clients: Mutex<HashMap<u64, ClientSlot>>,
    presence_runtime: Mutex<std::sync::Weak<ProjectHostRuntime>>,
}

impl PeerHub {
    fn new() -> Self {
        Self {
            next_client_id: AtomicU64::new(1),
            next_host_call_id: AtomicU64::new(1),
            clients: Mutex::new(HashMap::new()),
            presence_runtime: Mutex::new(std::sync::Weak::new()),
        }
    }

    fn register_client(&self, writer: FrameWriter) -> u64 {
        let client_id = self.next_client_id.fetch_add(1, Ordering::Relaxed);
        if let Ok(mut guard) = self.clients.lock() {
            guard.insert(
                client_id,
                ClientSlot {
                    desktop_browser: None,
                    writer,
                    initialized: false,
                    client_info: None,
                    external_capabilities: Vec::new(),
                    pending: Arc::new(Mutex::new(HashMap::new())),
                },
            );
        }
        client_id
    }

    fn unregister_client(&self, client_id: u64) -> usize {
        let (removed, remaining) = match self.clients.lock() {
            Ok(mut guard) => {
                let slot = guard.remove(&client_id);
                (slot, guard.len())
            }
            Err(_) => (None, 0),
        };
        if let Some(slot) = removed {
            Self::fail_pending_map(&slot.pending, "Host client disconnected");
        }
        remaining
    }

    fn mark_initialized(
        &self,
        client_id: u64,
        client_info: crate::protocol::ClientInfo,
        external_capabilities: Vec<ExternalCapabilityManifest>,
    ) -> Result<(), RpcError> {
        let mut guard = self
            .clients
            .lock()
            .map_err(|_| RpcError::internal_error("peer hub lock poisoned"))?;
        let Some(slot) = guard.get_mut(&client_id) else {
            return Err(RpcError::shutting_down());
        };
        if slot.initialized {
            return Err(RpcError::already_initialized());
        }
        slot.initialized = true;
        slot.client_info = Some(client_info);
        slot.external_capabilities = external_capabilities;
        Ok(())
    }

    fn is_client_initialized(&self, client_id: u64) -> bool {
        self.clients
            .lock()
            .ok()
            .and_then(|guard| guard.get(&client_id).map(|slot| slot.initialized))
            .unwrap_or(false)
    }

    fn connected_counts(&self) -> (usize, usize) {
        let Ok(guard) = self.clients.lock() else {
            return (0, 0);
        };
        let total = guard.len();
        let initialized = guard.values().filter(|slot| slot.initialized).count();
        (total, initialized)
    }

    fn snapshot_external_capabilities(&self) -> Result<Vec<ExternalCapabilityManifest>, RpcError> {
        let guard = self
            .clients
            .lock()
            .map_err(|_| RpcError::internal_error("peer hub lock poisoned"))?;
        let mut ordered_ids: Vec<u64> = guard
            .iter()
            .filter_map(|(id, slot)| if slot.initialized { Some(*id) } else { None })
            .collect();
        ordered_ids.sort_unstable();

        let mut seen_aliases = HashSet::new();
        let mut merged = Vec::new();
        for id in ordered_ids {
            if let Some(slot) = guard.get(&id) {
                for cap in &slot.external_capabilities {
                    if seen_aliases.insert(cap.alias.clone()) {
                        merged.push(cap.clone());
                    }
                }
            }
        }
        Ok(merged)
    }

    pub(crate) async fn broadcast_notification(
        &self,
        method: &str,
        params: Value,
    ) -> io::Result<()> {
        let writers: Vec<FrameWriter> = {
            let Ok(guard) = self.clients.lock() else {
                return Ok(());
            };
            let mut entries: Vec<(u64, FrameWriter)> = guard
                .iter()
                .filter_map(|(id, slot)| {
                    if slot.initialized {
                        Some((*id, slot.writer.clone()))
                    } else {
                        None
                    }
                })
                .collect();
            entries.sort_by_key(|(id, _)| *id);
            entries.into_iter().map(|(_, writer)| writer).collect()
        };
        if writers.is_empty() {
            return Ok(());
        }
        let payload = json!({
            "jsonrpc": "2.0",
            "method": method,
            "params": params,
        });
        let encoded = Arc::new(encode_frame(&payload)?);
        let results = futures_util::future::join_all(writers.iter().map(|writer| {
            tokio::time::timeout(
                MULTI_CLIENT_NOTIFY_TIMEOUT,
                writer.send_preencoded(encoded.clone()),
            )
        }))
        .await;
        if results.len() == 1 {
            return results
                .into_iter()
                .next()
                .unwrap()
                .map_err(|_| io::ErrorKind::TimedOut)?;
        }
        Ok(())
    }

    fn select_host_target(
        &self,
        preferred_client_id: Option<u64>,
        method: &str,
        params: &Value,
    ) -> Option<(FrameWriter, Arc<Mutex<PendingMap>>)> {
        let guard = self.clients.lock().ok()?;
        let pick_slot = |id: u64| -> Option<(FrameWriter, Arc<Mutex<PendingMap>>)> {
            guard
                .get(&id)
                .filter(|slot| slot.initialized)
                .map(|slot| (slot.writer.clone(), Arc::clone(&slot.pending)))
        };

        if method.starts_with("host.browser.") {
            let id = preferred_client_id?;
            guard.get(&id)?.desktop_browser.as_ref()?;
            return pick_slot(id);
        }

        if method == "host.ping" {
            if let Some(id) = preferred_client_id
                && let Some(target) = pick_slot(id)
            {
                return Some(target);
            }
            let mut ids: Vec<u64> = guard
                .iter()
                .filter_map(|(id, slot)| if slot.initialized { Some(*id) } else { None })
                .collect();
            ids.sort_unstable();
            return ids.first().and_then(|id| pick_slot(*id));
        }

        if method == "host.capability.execute" {
            let alias = params.get("alias").and_then(Value::as_str);
            let capability_id = params.get("capabilityId").and_then(Value::as_str);
            let matches_slot = |slot: &ClientSlot| {
                slot.initialized
                    && slot.external_capabilities.iter().any(|cap| {
                        alias.is_some_and(|a| cap.alias == a)
                            || capability_id.is_some_and(|cid| cap.capability_id == cid)
                    })
            };
            if let Some(id) = preferred_client_id
                && guard.get(&id).is_some_and(matches_slot)
            {
                return pick_slot(id);
            }
            let mut matching_ids: Vec<u64> = guard
                .iter()
                .filter_map(|(id, slot)| if matches_slot(slot) { Some(*id) } else { None })
                .collect();
            matching_ids.sort_unstable();
            return matching_ids.first().and_then(|id| pick_slot(*id));
        }

        // Other reverse host RPCs: prefer caller if initialized
        // and registered external capabilities (Desktop), else any client with
        // external capabilities, else preferred client or lowest initialized client.
        if let Some(id) = preferred_client_id
            && guard
                .get(&id)
                .is_some_and(|s| s.initialized && !s.external_capabilities.is_empty())
        {
            return pick_slot(id);
        }
        let mut ext_ids: Vec<u64> = guard
            .iter()
            .filter_map(|(id, slot)| {
                if slot.initialized && !slot.external_capabilities.is_empty() {
                    Some(*id)
                } else {
                    None
                }
            })
            .collect();
        ext_ids.sort_unstable();
        if let Some(id) = ext_ids.first() {
            return pick_slot(*id);
        }
        if let Some(id) = preferred_client_id
            && let Some(target) = pick_slot(id)
        {
            return Some(target);
        }
        let mut any_ids: Vec<u64> = guard
            .iter()
            .filter_map(|(id, slot)| if slot.initialized { Some(*id) } else { None })
            .collect();
        any_ids.sort_unstable();
        any_ids.first().and_then(|id| pick_slot(*id))
    }

    fn resolve_pending(&self, client_id: u64, id: &str, message: &Value) {
        let pending_arc = self
            .clients
            .lock()
            .ok()
            .and_then(|guard| guard.get(&client_id).map(|slot| Arc::clone(&slot.pending)));
        let Some(pending_arc) = pending_arc else {
            return;
        };
        let sender = pending_arc.lock().ok().and_then(|mut map| map.remove(id));
        let Some(tx) = sender else {
            return;
        };
        let outcome = if let Some(error_obj) = message.get("error") {
            let code = error_obj["code"].as_i64().unwrap_or(-32004) as i32;
            let msg = error_obj["message"]
                .as_str()
                .unwrap_or("Host request failed")
                .to_owned();
            let data = error_obj.get("data").cloned();
            Err(RpcError {
                code,
                message: msg,
                data,
            })
        } else {
            Ok(message.get("result").cloned().unwrap_or(Value::Null))
        };
        let _ = tx.send(outcome);
    }

    fn fail_pending_map(pending: &Arc<Mutex<PendingMap>>, reason: &str) {
        if let Ok(mut map) = pending.lock() {
            for (_, tx) in map.drain() {
                let _ = tx.send(Err(RpcError::host_call_failed(reason, None)));
            }
        }
    }

    fn fail_all_pending(&self, reason: &str) {
        let pending_maps: Vec<Arc<Mutex<PendingMap>>> = self
            .clients
            .lock()
            .ok()
            .map(|guard| {
                guard
                    .values()
                    .map(|slot| Arc::clone(&slot.pending))
                    .collect()
            })
            .unwrap_or_default();
        for pending in pending_maps {
            Self::fail_pending_map(&pending, reason);
        }
    }
}

#[derive(Clone)]
pub struct RpcPeer {
    hub: Arc<PeerHub>,
    client_id: Option<u64>,
    shutdown: CancellationToken,
    reverse_timeout: Duration,
}

impl RpcPeer {
    fn new(
        hub: Arc<PeerHub>,
        client_id: Option<u64>,
        shutdown: CancellationToken,
        reverse_timeout: Duration,
    ) -> Self {
        Self {
            hub,
            client_id,
            shutdown,
            reverse_timeout,
        }
    }

    pub async fn notify(&self, method: &str, params: Value) -> io::Result<()> {
        if matches!(
            method,
            "project.bot.changed"
                | "project.bot.conversationChanged"
                | "project.bot.activity"
                | "project.matter.changed"
                | "group.chat.changed"
                | "project.bot.globalPreferences.changed"
        ) && let Some(runtime) = self
            .hub
            .presence_runtime
            .lock()
            .ok()
            .and_then(|runtime| runtime.upgrade())
        {
            runtime.invalidate_presence(method, &params);
        }
        self.hub.broadcast_notification(method, params).await
    }

    pub fn shutdown_child_token(&self) -> CancellationToken {
        self.shutdown.child_token()
    }

    pub async fn call_host(
        &self,
        method: &str,
        params: Value,
        cancel: &CancellationToken,
    ) -> Result<Value, RpcError> {
        self.call_host_with_timeout(method, params, self.reverse_timeout, cancel)
            .await
    }

    pub async fn call_host_with_timeout(
        &self,
        method: &str,
        params: Value,
        timeout: Duration,
        cancel: &CancellationToken,
    ) -> Result<Value, RpcError> {
        if self.shutdown.is_cancelled() || cancel.is_cancelled() {
            return Err(RpcError::shutting_down());
        }
        let Some((writer, pending)) = self.hub.select_host_target(self.client_id, method, &params)
        else {
            return Err(RpcError::host_call_failed(
                format!("No connected host client handles '{method}'"),
                None,
            ));
        };

        let id = format!(
            "core-{}",
            self.hub.next_host_call_id.fetch_add(1, Ordering::Relaxed)
        );
        let (tx, rx) = oneshot::channel();
        {
            let mut guard = pending
                .lock()
                .map_err(|_| RpcError::internal_error("pending host call lock poisoned"))?;
            if guard.len() >= MAX_PENDING_HOST_CALLS {
                return Err(RpcError::host_call_failed(
                    "Too many concurrent host requests",
                    None,
                ));
            }
            guard.insert(id.clone(), tx);
        }

        let payload = json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params,
        });
        let mut call = PendingReverseCall {
            pending,
            writer,
            id,
            sent: false,
        };
        let exchange = async {
            call.writer.send_value(&payload).await.map_err(|err| {
                RpcError::host_call_failed(format!("Failed to write host request: {err}"), None)
            })?;
            call.sent = true;
            rx.await.unwrap_or_else(|_| {
                Err(RpcError::host_call_failed(
                    format!("Host request '{method}' closed before reply"),
                    None,
                ))
            })
        };
        tokio::select! {
            biased;
            _ = self.shutdown.cancelled() => Err(RpcError::shutting_down()),
            _ = cancel.cancelled() => Err(RpcError::host_call_failed("Host request cancelled", None)),
            _ = tokio::time::sleep(timeout) => Err(RpcError::host_call_failed(
                format!("Host request '{method}' timed out"), None)),
            res = exchange => res,
        }
    }
}

impl peer_browser::host_bridge::DesktopPort for RpcPeer {
    fn request<'a>(
        &'a self,
        method: &'static str,
        params: Value,
        cancel: &'a CancellationToken,
        limit: Duration,
    ) -> peer_browser::host_bridge::BoxFuture<'a, Result<Value, peer_browser::BrowserError>> {
        Box::pin(async move {
            self.call_host_with_timeout(method, params, limit, cancel)
                .await
                .map_err(|err| {
                    use peer_browser::BrowserError;
                    if cancel.is_cancelled() {
                        return BrowserError::Cancelled;
                    }
                    match err.message.as_str() {
                        "BROWSER_CANCELLED" | "Host request cancelled" => BrowserError::Cancelled,
                        "BROWSER_OWNER_MISMATCH" | "BROWSER_SCOPE_DENIED" => {
                            BrowserError::OriginDenied
                        }
                        "BROWSER_HOST_UNAVAILABLE" => BrowserError::GuiUnavailable,
                        "BROWSER_GUEST_UNREGISTERED" | "BROWSER_GUEST_UNAVAILABLE" => {
                            BrowserError::TargetKindUnavailable
                        }
                        "BROWSER_TARGET_BUSY" => BrowserError::Busy,
                        "PAUSED" => BrowserError::Paused,
                        "STALE" => BrowserError::StaleElementRef,
                        "UNSUPPORTED" => BrowserError::UnsupportedCapability,
                        message if message.ends_with("timed out") => BrowserError::Timeout,
                        _ => BrowserError::Disconnected,
                    }
                })
        })
    }
}

type LocalJob = Box<dyn FnOnce() + Send + 'static>;

pub struct BackgroundCounterGuard {
    counter: Arc<AtomicUsize>,
    notify: Arc<Notify>,
}

impl Drop for BackgroundCounterGuard {
    fn drop(&mut self) {
        if self.counter.fetch_sub(1, Ordering::SeqCst) == 1 {
            self.notify.notify_waiters();
        }
    }
}

#[derive(Clone)]
pub(crate) struct LocalBackgroundSpawner {
    local_tx: mpsc::UnboundedSender<LocalJob>,
    io_handle: Option<tokio::runtime::Handle>,
    active_background: Arc<AtomicUsize>,
    background_done: Arc<Notify>,
}

impl LocalBackgroundSpawner {
    fn bg_guard(&self) -> BackgroundCounterGuard {
        self.active_background.fetch_add(1, Ordering::SeqCst);
        BackgroundCounterGuard {
            counter: Arc::clone(&self.active_background),
            notify: Arc::clone(&self.background_done),
        }
    }

    pub(crate) fn spawn<F>(&self, spawn_fn: F) -> Result<(), RpcError>
    where
        F: FnOnce(BackgroundCounterGuard) + Send + 'static,
    {
        let guard = self.bg_guard();
        let res = self.local_tx.send(Box::new(move || {
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || spawn_fn(guard)));
        }));
        if res.is_err() {
            return Err(RpcError::shutting_down());
        }
        Ok(())
    }

    /// Spawn a `Send` task on the multi-threaded Tokio I/O pool (when available) so notifications
    /// and live activity streaming never block behind `peer-core-local-rt`.
    pub(crate) fn spawn_send<F>(&self, fut: F)
    where
        F: std::future::Future<Output = ()> + Send + 'static,
    {
        if let Some(handle) = &self.io_handle {
            handle.spawn(fut);
            return;
        }
        let _ = self.spawn(move |_guard| {
            tokio::task::spawn_local(fut);
        });
    }

    /// Run a `!Send` task (such as a delegated worker episode or background maintenance pass) on
    /// its own isolated `current_thread` runtime + `LocalSet` off `peer-core-local-rt` so workers
    /// and sync `git`/FS operations can never starve Main Bot cognition or activity forwarding.
    pub(crate) fn spawn_isolated_local<F, Fut>(&self, thread_name: &str, make_fut: F) -> bool
    where
        F: FnOnce() -> Fut + Send + 'static,
        Fut: std::future::Future<Output = ()> + 'static,
    {
        let guard = self.bg_guard();
        let runner = move || {
            let _guard = guard;
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
                if let Ok(rt) = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                {
                    let local = tokio::task::LocalSet::new();
                    rt.block_on(local.run_until(make_fut()));
                }
            }));
        };
        if let Some(handle) = &self.io_handle {
            handle.spawn_blocking(runner);
            return true;
        }
        std::thread::Builder::new()
            .name(thread_name.to_owned())
            .spawn(runner)
            .is_ok()
    }
}

pub struct CoreEngine {
    pub config: CoreServerConfig,
    pub started_at: Instant,
    pub hub: Arc<PeerHub>,
    pub shutdown: CancellationToken,
    pub daemon_meta: Option<DaemonRuntimeMeta>,
    pub(crate) remote_access: Option<Arc<crate::remote_access_rpc::RemoteAccess>>,
    memory_root_at_startup: MemoryRootStatus,
    computer_use: Arc<crate::computer_use_rpc::ComputerUseService>,
    draining: AtomicBool,
    pub access: ConversationAccess,
    pub runtime: Arc<NativeConversationRuntime>,
    pub streams: ClassicStreamRegistry,
    pub goals: ClassicGoalRegistry,
    pub llm: Arc<crate::llm_coordinator::LlmCoordinator>,
    pub mcp: Arc<crate::mcp_coordinator::McpCoordinator>,
    pub(crate) session: Arc<crate::settings_rpc::SessionState>,
    pub(crate) routing_probes: Arc<crate::model_routing_rpc::RoutingProbeCache>,
    pub(crate) skills_market: Arc<crate::classic_skills::SkillsMarketState>,
    pub(crate) input_prediction: Arc<crate::input_prediction_rpc::InputPredictionCoordinator>,
    pub(crate) fs_service: Arc<crate::fs_rpc::FsRpcState>,
    pub(crate) resource_edit: Arc<crate::resource_edit_rpc::ResourceEditService>,
    pub(crate) interactive_results: Arc<crate::interactive_rpc::InteractiveRpcService>,
    pub(crate) task_overview: Arc<crate::task_overview_rpc::TaskOverviewState>,
    pub(crate) notifications: Arc<crate::notifications_rpc::NotificationService>,
    pub project_host: Arc<ProjectHostRuntime>,
    routine_wake: Arc<Notify>,
    project_io: Arc<ProjectIo>,
    local_tx: mpsc::UnboundedSender<LocalJob>,
    local_stop: CancellationToken,
    active_background: Arc<AtomicUsize>,
    background_done: Arc<Notify>,
    local_thread: Mutex<Option<std::thread::JoinHandle<()>>>,
}

impl CoreEngine {
    pub fn new(
        config: CoreServerConfig,
        shutdown: CancellationToken,
        daemon_meta: Option<DaemonRuntimeMeta>,
    ) -> io::Result<Arc<Self>> {
        Self::new_inner(config, shutdown, daemon_meta, None)
    }

    pub fn new_with_computer_use(
        config: CoreServerConfig,
        shutdown: CancellationToken,
        daemon_meta: Option<DaemonRuntimeMeta>,
        computer_use: crate::ComputerUseRuntimeConfig,
    ) -> io::Result<Arc<Self>> {
        Self::new_inner(config, shutdown, daemon_meta, Some(computer_use))
    }

    fn new_inner(
        config: CoreServerConfig,
        shutdown: CancellationToken,
        daemon_meta: Option<DaemonRuntimeMeta>,
        computer_use: Option<crate::ComputerUseRuntimeConfig>,
    ) -> io::Result<Arc<Self>> {
        let computer_use =
            crate::computer_use_rpc::ComputerUseService::new(&config.data_home, computer_use)?;
        let memory_root_at_startup = memory_root_status(&config.data_home);
        let (local_tx, mut local_rx) = mpsc::unbounded_channel::<LocalJob>();
        let local_stop = CancellationToken::new();
        let thread_stop = local_stop.clone();
        let local_thread = std::thread::Builder::new()
            .name("peer-core-local-rt".into())
            .spawn(move || {
                if let Ok(rt) = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                {
                    let local = tokio::task::LocalSet::new();
                    rt.block_on(local.run_until(async move {
                        loop {
                            tokio::select! {
                                biased;
                                _ = thread_stop.cancelled() => break,
                                maybe_job = local_rx.recv() => match maybe_job {
                                    Some(job) => job(),
                                    None => break,
                                }
                            }
                        }
                    }));
                }
            })?;

        let hub = Arc::new(PeerHub::new());
        let shared_peer = RpcPeer::new(
            Arc::clone(&hub),
            None,
            shutdown.clone(),
            config.reverse_request_timeout,
        );
        let session = Arc::new(crate::settings_rpc::SessionState::new(&config.data_home));
        let access = ConversationAccess::new(session.initial_access_level());
        let runtime = Arc::new(NativeConversationRuntime::new(
            &config.data_home,
            access.clone(),
        ));
        let active_background = Arc::new(AtomicUsize::new(0));
        let background_done = Arc::new(Notify::new());
        let spawner = LocalBackgroundSpawner {
            local_tx: local_tx.clone(),
            io_handle: tokio::runtime::Handle::try_current().ok(),
            active_background: Arc::clone(&active_background),
            background_done: Arc::clone(&background_done),
        };
        let streams = ClassicStreamRegistry::new();
        let project_host = Arc::new(
            ProjectHostRuntime::new(
                config.data_home.clone(),
                &config.version,
                shared_peer,
                streams.clone(),
                spawner,
                config.model_loader.clone(),
                daemon_meta.is_some(),
            )
            .map_err(|err| io::Error::other(err.detail))?,
        );
        if let Ok(mut runtime) = hub.presence_runtime.lock() {
            *runtime = Arc::downgrade(&project_host);
        }
        project_host.watch_published_interaction_models();
        project_host.watch_memory_policy_files(shutdown.clone());
        project_host.start_presence();
        let routine_wake = Arc::new(Notify::new());
        if let Some(clock) = config.routine_clock.clone() {
            project_host.set_routine_clock(clock);
        }
        project_host.set_routine_timeout(config.routine_timeout);
        project_host.bind_routine_tools(Arc::clone(&routine_wake));
        if daemon_meta.is_some() {
            project_host
                .start_bot_bus()
                .map_err(|e| io::Error::other(e.detail))?;
            project_host.start_groups();
            project_host.start_routines(Arc::clone(&routine_wake));
        }

        let remote_access = daemon_meta.as_ref().and_then(|_| {
            crate::remote_access_rpc::RemoteAccess::open(&config.data_home, shutdown.clone()).ok()
        });
        let resource_edit = Arc::new(crate::resource_edit_rpc::ResourceEditService::new(
            config.data_home.clone(),
        ));
        let interactive_results = Arc::new(crate::interactive_rpc::InteractiveRpcService::new(
            config.data_home.clone(),
        ));
        let task_overview = Arc::new(crate::task_overview_rpc::TaskOverviewState::new(
            &config.data_home,
        ));
        let notifications = Arc::new(crate::notifications_rpc::NotificationService::new(
            &config.data_home,
        ));
        let engine = Arc::new(Self {
            config,
            started_at: Instant::now(),
            hub,
            shutdown,
            daemon_meta,
            remote_access,
            memory_root_at_startup,
            computer_use: Arc::new(computer_use),
            draining: AtomicBool::new(false),
            access,
            runtime,
            streams,
            goals: ClassicGoalRegistry::new(),
            llm: Arc::new(crate::llm_coordinator::LlmCoordinator::new()),
            mcp: Arc::new(crate::mcp_coordinator::McpCoordinator::new()),
            session,
            routing_probes: Arc::new(crate::model_routing_rpc::RoutingProbeCache::new()),
            skills_market: Arc::new(crate::classic_skills::SkillsMarketState::new()),
            input_prediction: Arc::new(
                crate::input_prediction_rpc::InputPredictionCoordinator::new(),
            ),
            fs_service: Arc::new(crate::fs_rpc::FsRpcState::new()),
            resource_edit,
            interactive_results,
            task_overview,
            notifications,
            project_host,
            routine_wake,
            project_io: Arc::new(ProjectIo::default()),
            local_tx,
            local_stop,
            active_background,
            background_done,
            local_thread: Mutex::new(Some(local_thread)),
        });
        if let Some(access) = &engine.remote_access {
            access.bind_core(Arc::downgrade(&engine));
        }
        Ok(engine)
    }

    /// The Noise adapter can reuse Core project operations without becoming a local RPC client.
    pub(crate) async fn remote_project_operation(
        self: &Arc<Self>,
        method: &'static str,
        params: Value,
    ) -> Result<Value, RpcError> {
        if crate::control::local_only(method)
            || method == "project.bot.search" && params.get("version").is_some()
        {
            return Err(RpcError::method_not_found(method));
        }
        let (lane, handler) = project_io::operation(method, &params)
            .ok_or_else(|| RpcError::method_not_found(method))?;
        self.project_io
            .run(
                self.context_for_client(0),
                method.into(),
                lane,
                params,
                handler,
            )
            .await
    }

    pub(crate) async fn remote_computer_use_stop(self: &Arc<Self>) -> Result<Value, RpcError> {
        let service = Arc::clone(&self.computer_use);
        let shutdown = self.shutdown.clone();
        tokio::task::spawn_blocking(move || {
            service.handle(
                "computerUse.emergencyStop",
                json!({"version": 1}),
                0,
                &shutdown,
            )
        })
        .await
        .map_err(|_| RpcError::internal_error("Computer Use host unavailable"))?
    }

    pub fn is_draining(&self) -> bool {
        self.draining.load(Ordering::SeqCst)
    }

    pub fn context_for_client(self: &Arc<Self>, client_id: u64) -> Arc<ServerContext> {
        Arc::new(ServerContext {
            config: self.config.clone(),
            started_at: self.started_at,
            engine: Arc::clone(self),
            client_id,
            browser_discovery_stop: self.shutdown.child_token(),
            computer_use_disconnect: self.shutdown.child_token(),
            peer: RpcPeer::new(
                Arc::clone(&self.hub),
                Some(client_id),
                self.shutdown.clone(),
                self.config.reverse_request_timeout,
            ),
            access: self.access.clone(),
            runtime: Arc::clone(&self.runtime),
            streams: self.streams.clone(),
            goals: self.goals.clone(),
            project_host: Arc::clone(&self.project_host),
            bot_search: Mutex::new(peer_project_agent::bot_search::BotSearch::new(
                &self.config.data_home,
            )),
            local_tx: self.local_tx.clone(),
            active_background: Arc::clone(&self.active_background),
            background_done: Arc::clone(&self.background_done),
        })
    }

    async fn drain_background(&self) {
        loop {
            let done = self.background_done.notified();
            if self.active_background.load(Ordering::SeqCst) == 0 {
                return;
            }
            done.await;
        }
    }

    pub async fn shutdown_and_drain(&self) {
        self.draining.store(true, Ordering::SeqCst);
        self.shutdown.cancel();
        let engine = Arc::clone(&self.computer_use);
        let _ = tokio::task::spawn_blocking(move || engine.shutdown()).await;
        self.project_host.begin_shutdown();
        self.llm.shutdown();
        self.mcp.shutdown();
        self.input_prediction.shutdown();
        self.fs_service.shutdown();
        self.resource_edit.shutdown();
        self.interactive_results.shutdown();
        self.goals.cancel_all();
        self.streams.cancel_all();
        self.hub.fail_all_pending("Core server shutting down");
        let _ = tokio::time::timeout(SHUTDOWN_DRAIN_TIMEOUT, self.drain_background()).await;
        let _ = peer_runtime::harness::RuntimePool::global()
            .release(&self.config.data_home, None)
            .await;
        self.local_stop.cancel();
        let handle = self
            .local_thread
            .lock()
            .ok()
            .and_then(|mut guard| guard.take());
        if let Some(handle) = handle {
            let _ = tokio::task::spawn_blocking(move || {
                let _ = handle.join();
            })
            .await;
        }
        self.project_host.release_all_leases();
    }
}

pub struct ServerContext {
    pub config: CoreServerConfig,
    pub started_at: Instant,
    engine: Arc<CoreEngine>,
    client_id: u64,
    pub(crate) browser_discovery_stop: CancellationToken,
    computer_use_disconnect: CancellationToken,
    pub peer: RpcPeer,
    pub access: ConversationAccess,
    pub runtime: Arc<NativeConversationRuntime>,
    pub streams: ClassicStreamRegistry,
    pub goals: ClassicGoalRegistry,
    pub project_host: Arc<ProjectHostRuntime>,
    pub(crate) bot_search: Mutex<peer_project_agent::bot_search::BotSearch>,
    local_tx: mpsc::UnboundedSender<LocalJob>,
    active_background: Arc<AtomicUsize>,
    background_done: Arc<Notify>,
}

impl ServerContext {
    pub(crate) fn llm(&self) -> &Arc<crate::llm_coordinator::LlmCoordinator> {
        &self.engine.llm
    }
    pub(crate) fn mcp(&self) -> &Arc<crate::mcp_coordinator::McpCoordinator> {
        &self.engine.mcp
    }
    pub(crate) fn session(&self) -> &Arc<crate::settings_rpc::SessionState> {
        &self.engine.session
    }
    pub(crate) fn routing_probes(&self) -> &Arc<crate::model_routing_rpc::RoutingProbeCache> {
        &self.engine.routing_probes
    }
    pub(crate) fn skills_market(&self) -> &Arc<crate::classic_skills::SkillsMarketState> {
        &self.engine.skills_market
    }
    pub(crate) fn input_prediction(
        &self,
    ) -> &Arc<crate::input_prediction_rpc::InputPredictionCoordinator> {
        &self.engine.input_prediction
    }
    pub(crate) fn fs_service(&self) -> &Arc<crate::fs_rpc::FsRpcState> {
        &self.engine.fs_service
    }
    pub(crate) fn task_overview(&self) -> &Arc<crate::task_overview_rpc::TaskOverviewState> {
        &self.engine.task_overview
    }
    pub(crate) fn notifications(&self) -> &Arc<crate::notifications_rpc::NotificationService> {
        &self.engine.notifications
    }
    pub(crate) fn client_id(&self) -> u64 {
        self.client_id
    }
    pub(crate) fn daemon_status_value(&self) -> Result<Value, RpcError> {
        self.daemon_status()
    }
    pub(crate) fn hub(&self) -> &Arc<PeerHub> {
        &self.engine.hub
    }
    pub(crate) fn shutdown_token(&self) -> CancellationToken {
        self.engine.shutdown.clone()
    }
    /// Select response formatting only. Client labels confer no authority.
    pub(crate) fn control_format(&self) -> bool {
        self.engine.hub.clients.lock().ok().is_some_and(|slots| {
            slots
                .get(&self.client_id)
                .and_then(|s| s.client_info.as_ref())
                .is_some_and(|c| c.name == "peer-control-cli")
        })
    }
    pub(crate) fn daemon_runtime(&self) -> bool {
        self.engine.daemon_meta.is_some()
    }
    pub(crate) async fn project_write_guard(
        &self,
        params: &Value,
    ) -> tokio::sync::OwnedMutexGuard<()> {
        self.engine.project_io.write_key(params).await
    }

    pub fn snapshot_external_capabilities(
        &self,
    ) -> Result<Vec<ExternalCapabilityManifest>, RpcError> {
        self.engine.hub.snapshot_external_capabilities()
    }

    pub fn dispatch_local<F>(&self, job: F) -> Result<(), RpcError>
    where
        F: FnOnce() + Send + 'static,
    {
        self.local_tx
            .send(Box::new(job))
            .map_err(|_| RpcError::shutting_down())
    }

    pub fn spawn_local_background<F>(&self, spawn_fn: F) -> Result<(), RpcError>
    where
        F: FnOnce(BackgroundCounterGuard) + Send + 'static,
    {
        LocalBackgroundSpawner {
            local_tx: self.local_tx.clone(),
            io_handle: tokio::runtime::Handle::try_current().ok(),
            active_background: Arc::clone(&self.active_background),
            background_done: Arc::clone(&self.background_done),
        }
        .spawn(spawn_fn)
    }

    fn authenticate_bundle(
        &self,
        bundle: crate::protocol::BundleIdentity,
        pid: Option<u32>,
    ) -> Result<String, RpcError> {
        #[cfg(target_os = "macos")]
        if let Some(pid) = pid
            && self.engine.daemon_meta.is_some()
            && bundle
                .executable
                .parent()
                .and_then(std::path::Path::parent)
                .is_some_and(|c| c.join("Resources") == bundle.resources)
            && let Ok(hash) = peer_runtime::credentials::bind_signed_bundle(
                &bundle.executable,
                pid,
                &bundle.native_cdhash,
            )
        {
            return Ok(hash);
        }
        #[cfg(not(target_os = "macos"))]
        let _ = (bundle, pid);
        Err(RpcError::unauthorized(
            "BINDING_INVALID: restart and update the bundle binding",
        ))
    }

    fn initialize(&self, params_value: Value, pid: Option<u32>) -> Result<Value, RpcError> {
        let mut params: InitializeParams = serde_json::from_value(params_value)
            .map_err(|err| RpcError::invalid_params(format!("Invalid initialize params: {err}")))?;
        params.validate()?;

        if self.engine.is_draining() {
            return Err(RpcError::shutting_down());
        }
        if let Some(meta) = &self.engine.daemon_meta {
            let provided = params.auth_token.as_deref().unwrap_or("");
            if !constant_time_eq(provided.as_bytes(), meta.auth_token.as_bytes()) {
                return Err(RpcError::unauthorized(
                    "Invalid or missing daemon authToken",
                ));
            }
        }
        if self.engine.hub.is_client_initialized(self.client_id) {
            return Err(RpcError::already_initialized());
        }
        let bound_cdhash = params
            .bundle
            .map(|bundle| self.authenticate_bundle(bundle, pid))
            .transpose()?;
        // Older Desktop clients can still connect with their other capabilities.
        // Retired external-browser tools cannot re-enter the runtime projection.
        params.external_capabilities.retain(|cap| {
            !cap.capability_id.starts_with("local.web.external.")
                && !cap.alias.starts_with("browser_external_")
                && !cap.capability_id.starts_with("local.computer_use.")
                && cap.alias != peer_runtime::computer_use_provider::ALIAS
        });
        let aliases: Vec<String> = params
            .external_capabilities
            .iter()
            .map(|c| c.alias.clone())
            .collect();
        self.engine.hub.mark_initialized(
            self.client_id,
            params.client,
            params.external_capabilities,
        )?;

        let result = InitializeResult {
            bound_cdhash,
            protocol_version: PROTOCOL_VERSION,
            server: ServerInfo {
                name: "peer-core".into(),
                version: self.config.version.clone(),
            },
            pid: std::process::id(),
            memory_writer_guard: Some(crate::protocol::MemoryWriterGuard {
                writer_floor: MEMORY_WRITER_FLOOR,
                status: self.engine.memory_root_at_startup.code().into(),
                read_only: self.engine.memory_root_at_startup != MemoryRootStatus::Legacy,
            }),
            capabilities: CoreCapabilitiesSummary {
                project_session_coordination_version: Some(
                    peer_protocol::PARENT_COORDINATION_VERSION,
                ),
                domains: classic_domains(),
                planned_domains: vec!["bot".into()],
                bidirectional_host_calls: true,
                registered_external_capabilities: aliases,
            },
        };
        serde_json::to_value(result).map_err(|err| RpcError::internal_error(err.to_string()))
    }

    fn begin_shutdown(&self, params: &Value) -> Result<(Value, bool), RpcError> {
        if self.engine.daemon_meta.is_none() {
            self.engine.draining.store(true, Ordering::SeqCst);
            let value = serde_json::to_value(ShutdownResult {
                ok: true,
                draining: true,
                disconnected: None,
                daemon_shutdown: None,
                remaining_clients: None,
            })
            .map_err(|err| RpcError::internal_error(err.to_string()))?;
            return Ok((value, true));
        }

        if !self.engine.hub.is_client_initialized(self.client_id) {
            return Err(RpcError::not_initialized());
        }
        let shutdown_daemon = params.get("shutdownDaemon").and_then(Value::as_bool) == Some(true)
            || params.get("scope").and_then(Value::as_str) == Some("daemon");
        let shutdown_if_last = params.get("shutdownIfLast").and_then(Value::as_bool) == Some(true);
        let (total, _) = self.engine.hub.connected_counts();
        let remaining = total.saturating_sub(1);
        let will_stop = shutdown_daemon || (shutdown_if_last && remaining == 0);
        if will_stop {
            self.engine.draining.store(true, Ordering::SeqCst);
        }
        let value = serde_json::to_value(ShutdownResult {
            ok: true,
            draining: will_stop,
            disconnected: Some(true),
            daemon_shutdown: Some(will_stop),
            remaining_clients: Some(remaining),
        })
        .map_err(|err| RpcError::internal_error(err.to_string()))?;
        Ok((value, will_stop))
    }

    fn daemon_status(&self) -> Result<Value, RpcError> {
        let (connected_clients, initialized_clients) = self.engine.hub.connected_counts();
        let (transport, endpoint) = match &self.engine.daemon_meta {
            Some(meta) => (meta.transport.clone(), Some(meta.endpoint.clone())),
            None => ("stdio".to_owned(), None),
        };
        let host_status = self.project_host.status(None);
        let owned_workspaces: Vec<String> = host_status
            .get("ownedWorkspaces")
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default();
        let uptime_ms = u64::try_from(self.started_at.elapsed().as_millis()).unwrap_or(u64::MAX);
        serde_json::to_value(DaemonStatusResult {
            ok: true,
            daemon: self.engine.daemon_meta.is_some(),
            pid: std::process::id(),
            server_version: self.config.version.clone(),
            uptime_ms,
            connected_clients,
            initialized_clients,
            transport,
            endpoint,
            project_bot_host_enabled: self.project_host.is_enabled(),
            owned_workspaces,
        })
        .map_err(|err| RpcError::internal_error(err.to_string()))
    }

    async fn handle_request(
        self: &Arc<Self>,
        method: &str,
        params: Value,
    ) -> Result<Value, RpcError> {
        if self.engine.is_draining() {
            return Err(RpcError::shutting_down());
        }
        if !self.engine.hub.is_client_initialized(self.client_id) {
            return Err(RpcError::not_initialized());
        }
        if crate::computer_use_rpc::ComputerUseService::handles(method) {
            let desktop = self
                .engine
                .hub
                .clients
                .lock()
                .map_err(|_| RpcError::internal_error("Peer hub unavailable"))?
                .get(&self.client_id)
                .and_then(|slot| slot.client_info.as_ref())
                .is_some_and(|client| client.name == "peer-desktop");
            if !desktop {
                return Err(RpcError::unauthorized("Local Desktop host required"));
            }
            let ctx = self.clone();
            let method = method.to_owned();
            return tokio::task::spawn_blocking(move || {
                ctx.engine.computer_use.handle(
                    &method,
                    params,
                    ctx.client_id,
                    &ctx.computer_use_disconnect,
                )
            })
            .await
            .map_err(|_| RpcError::internal_error("Computer Use host unavailable"))?;
        }
        if method == "browser.host.checkObservation" && params.get("artifactRef").is_some() {
            let image: peer_store::vault_rules::browser::GoalImagePresentation =
                serde_json::from_value(params)
                    .map_err(|_| RpcError::invalid_params("Invalid goal image scope"))?;
            let connection = self
                .engine
                .hub
                .clients
                .lock()
                .map_err(|_| RpcError::internal_error("Peer hub unavailable"))?
                .get(&self.client_id)
                .and_then(|slot| slot.desktop_browser.as_ref())
                .map(|host| host.generation().to_owned())
                .ok_or_else(|| RpcError::unauthorized("Registered Desktop host required"))?;
            let home = self.config.data_home.clone();
            let current = tokio::task::spawn_blocking(move || {
                peer_store::PolicyStore::new(&home)
                    .verify_desktop_goal_image(&connection, &image)
                    .is_ok()
            })
            .await
            .unwrap_or(false);
            return Ok(json!({"current":current}));
        }
        if matches!(
            method,
            "browser.host.checkObservation" | "browser.host.revokeObservation"
        ) {
            let revoke = method == "browser.host.revokeObservation";
            #[derive(serde::Deserialize)]
            #[serde(rename_all = "camelCase", deny_unknown_fields)]
            struct Request {
                connection: String,
                bot: String,
                conversation: String,
                tool_call_id: String,
                document_epoch: u64,
                origin: String,
            }
            let request: Request = serde_json::from_value(params)
                .map_err(|_| RpcError::invalid_params("Invalid observation scope"))?;
            let registered = self
                .engine
                .hub
                .clients
                .lock()
                .map_err(|_| RpcError::internal_error("Peer hub unavailable"))?
                .get(&self.client_id)
                .and_then(|slot| slot.desktop_browser.as_ref())
                .is_some_and(|host| host.generation() == request.connection);
            if !registered {
                return Err(RpcError::unauthorized("Registered Desktop host required"));
            }
            let home = self.config.data_home.clone();
            let current = tokio::task::spawn_blocking(move || {
                use peer_store::vault_rules::browser::destination;
                let store = peer_store::PolicyStore::new(&home);
                let classic_workspace =
                    if peer_store::vault_rules::browser::is_classic_owner(&request.bot) {
                        let meta = peer_store::ConversationStore::new(&home)
                            .read_metadata(&request.conversation)
                            .ok()?
                            .metadata?;
                        let workspace = PathBuf::from(meta["workspacePath"].as_str()?);
                        if peer_store::vault_rules::browser::classic_owner(
                            &workspace,
                            &request.conversation,
                        )
                        .ok()?
                            != request.bot
                        {
                            return None;
                        }
                        Some(workspace)
                    } else {
                        None
                    };
                let gate = match &classic_workspace {
                    Some(workspace) => store.classic_image_gate(workspace, &request.conversation),
                    None => store.browser_image_gate(&request.bot),
                }
                .ok()?;
                let receipt = gate
                    .observation(&request.bot, &request.conversation, &request.tool_call_id)
                    .ok()?;
                let scope = receipt.observation.origin;
                let target = peer_protocol::browser::TargetKind::EmbeddedWorkbench;
                let matches = receipt.document_epoch == request.document_epoch
                    && scope.target_kind == target
                    && destination(&request.origin, target, &scope.profile_id)
                        .ok()
                        .as_ref()
                        == Some(&scope);
                if !matches || !revoke {
                    return Some(matches);
                }
                drop(gate);
                // The write transaction independently verifies the immutable call and owner binding.
                let operation = format!("revoke-{}", request.tool_call_id);
                let result = match classic_workspace {
                    Some(workspace) => store.revoke_classic_browser_call(
                        &workspace,
                        &request.conversation,
                        &request.tool_call_id,
                        &operation,
                    ),
                    None => store.revoke_browser_call(
                        &request.bot,
                        &request.conversation,
                        &request.tool_call_id,
                        &operation,
                    ),
                }
                .ok()?;
                result["ok"].as_bool()
            })
            .await
            .unwrap_or(None)
            .unwrap_or(false);
            return Ok(if revoke {
                json!({"revoked":current})
            } else {
                json!({"current":current})
            });
        }
        if matches!(
            method,
            "browser.control" | "project.memory.purge" | "memory.consolidate"
        ) || (method == "project.bot.submitInput" && params.get("browserSelection").is_some())
        {
            let interactive = self
                .engine
                .hub
                .clients
                .lock()
                .map_err(|_| RpcError::internal_error("Peer hub unavailable"))?
                .get(&self.client_id)
                .and_then(|s| s.client_info.as_ref())
                .is_some_and(|c| matches!(c.name.as_str(), "peer-desktop" | "peer-cli"));
            if !interactive {
                return Err(RpcError::unauthorized("Interactive local host required"));
            }
            if method == "browser.control" {
                return crate::browser_control::handle(self, params).await;
            }
        }
        if method == "browser.host.register" {
            if params != json!({}) {
                return Err(RpcError::invalid_params(
                    "Unexpected registration parameters",
                ));
            }
            let mut clients = self
                .engine
                .hub
                .clients
                .lock()
                .map_err(|_| RpcError::internal_error("peer hub lock poisoned"))?;
            let slot = clients
                .get_mut(&self.client_id)
                .ok_or_else(RpcError::shutting_down)?;
            if slot
                .client_info
                .as_ref()
                .is_none_or(|client| client.name != "peer-desktop")
            {
                return Err(RpcError::unauthorized("Desktop host required"));
            }
            let desktop = slot.desktop_browser.get_or_insert_with(|| {
                peer_browser::host_bridge::DesktopRegistration::install(
                    &self.config.data_home,
                    Arc::new(self.peer.clone()),
                )
            });
            return Ok(json!({"connection":desktop.generation()}));
        }
        if matches!(
            method,
            "project.memory.pin"
                | "project.memory.forget"
                | "project.memory.restore"
                | "project.memory.edit"
        ) {
            let status = memory_root_status(&self.config.data_home);
            if status != MemoryRootStatus::Legacy
                && !(method == "project.memory.edit" && status == MemoryRootStatus::Published)
            {
                let mut error = RpcError::invalid_request("Memory writes are unavailable");
                error.data = Some(serde_json::json!({ "code": status.code(), "readOnly": true }));
                return Err(error);
            }
        }
        if (method.starts_with("classic.conversations.") || method.starts_with("classic.chat."))
            && let Some(id) = params["conversationId"]
                .as_str()
                .or_else(|| params["id"].as_str())
            && peer_store::ConversationStore::new(&self.config.data_home)
                .read_metadata(id)
                .is_ok_and(|snapshot| {
                    snapshot.metadata.is_some_and(|meta| {
                        matches!(
                            meta["role"].as_str(),
                            Some(
                                "matter_thread" | "group_speaker" | "bus_delivery" | "routine_run"
                            )
                        )
                    })
                })
        {
            return Err(RpcError::unauthorized(
                "Use the scoped project conversation",
            ));
        }
        let external_capabilities = self.snapshot_external_capabilities()?;
        if matches!(
            method,
            m if m.starts_with("bus.") && crate::control::local_only(m)
        ) {
            let (lane, handler) = project_io::operation(method, &params)
                .ok_or_else(|| RpcError::method_not_found(method))?;
            return self
                .engine
                .project_io
                .run(Arc::clone(self), method.into(), lane, params, handler)
                .await;
        }
        if method.starts_with("bus.") || method.starts_with("lease.") {
            let ctx = self.clone();
            let method = method.to_owned();
            return tokio::task::spawn_blocking(move || {
                crate::bot_bus_rpc::handle(&ctx, &method, params)
            })
            .await
            .map_err(|_| RpcError::internal_error("BUS_STORAGE_UNAVAILABLE"))?;
        }
        if let Some(method) = method.strip_prefix("routine.") {
            let ctx = Arc::clone(self);
            let method_owned = method.to_owned();
            let reply = tokio::task::spawn_blocking(move || {
                crate::routines::handle(&ctx, &method_owned, params)
            })
            .await
            .map_err(|_| RpcError::internal_error("ROUTINE_UNAVAILABLE"))?;
            if let Ok(value) = &reply
                && value["ok"] == true
            {
                let id = value["routine"]["id"]
                    .as_str()
                    .or_else(|| value["run"]["routineId"].as_str())
                    .or_else(|| value["run"]["automationId"].as_str());
                let revision = value["routine"]["revision"]
                    .as_u64()
                    .or_else(|| value["run"]["definitionRevision"].as_u64());
                if let Some((id, revision)) = id.zip(revision) {
                    let _ = self
                        .peer
                        .notify(
                            "routine.changed",
                            json!({"routineId":id,"revision":revision}),
                        )
                        .await;
                    crate::task_overview_rpc::emit_changed(
                        self,
                        "routine_changed",
                        json!({"routineId": id, "revision": revision}),
                    )
                    .await;
                } else if method == "set_runtime_paused" {
                    let _ = self
                        .peer
                        .notify(
                            "routine.changed",
                            json!({
                                "type": "runtime_state_changed",
                                "globallyPaused": value["globallyPaused"],
                            }),
                        )
                        .await;
                }
                if (method == "proposal.propose" || method == "proposal.act")
                    && let Some(cid) = value["conversationId"].as_str()
                {
                    classic_conversations::emit_conversation_changed(
                        self,
                        cid,
                        None,
                        "metadata-updated",
                    )
                    .await;
                }
            }
            self.engine.routine_wake.notify_one();
            return reply;
        }
        if let Some(method) = method.strip_prefix("group.chat.") {
            return crate::group_chat::handle(self, method, params).await;
        }
        if method == "project.profile.update"
            && let Some(binding) = params.get("runtimeBinding").filter(|v| !v.is_null())
        {
            use peer_protocol::runtime_harness::{RuntimeBinding, RuntimeKind};
            let Ok(binding) = serde_json::from_value::<RuntimeBinding>(binding.clone()) else {
                return Ok(json!({"ok":false,"code":"invalid_runtime_binding"}));
            };
            if matches!(
                binding.kind,
                RuntimeKind::Codex | RuntimeKind::ClaudeCode | RuntimeKind::Acp
            ) {
                let store =
                    peer_runtime::manifest::RuntimeInstanceStore::new(&self.config.data_home);
                let instance = match store.freeze(Some(&binding)) {
                    Ok(instance) => instance,
                    Err(error) => return Ok(json!({"ok":false,"code":error.code})),
                };
                let admission =
                    peer_runtime::harness::RuntimeCatalog::admit_configured(&instance, &binding)
                        .await;
                if let Err(denied) = admission {
                    return Ok(profile_admission_denial(denied));
                }
            }
        }
        if method == "project.bot.submitInput" {
            self.input_prediction().preempt();
        }
        if let Some((lane, handle)) = project_io::operation(method, &params) {
            let handle = if method == "project.profile.update" {
                handle_profile_update
            } else {
                handle
            };
            return self
                .engine
                .project_io
                .run(Arc::clone(self), method.into(), lane, params, handle)
                .await;
        }
        if crate::fs_rpc::handles(method) {
            return crate::fs_rpc::handle(self, method, params).await;
        }
        if crate::resource_edit_rpc::ResourceEditService::handles(method) {
            return self.engine.resource_edit.handle(self, method, params).await;
        }
        if crate::interactive_rpc::InteractiveRpcService::handles(method) {
            return self
                .engine
                .interactive_results
                .handle(self, method, params)
                .await;
        }
        if let Some(operation) = method.strip_prefix("runtime.pool.") {
            return crate::runtime_rpc::pool(self, operation, params).await;
        }
        if let Some(operation) = method.strip_prefix("runtime.instances.") {
            return crate::runtime_rpc::instances(self, operation, params).await;
        }
        if let Some(operation) = method.strip_prefix("remoteAccess.") {
            let access = self.engine.remote_access.as_ref().ok_or_else(|| {
                RpcError::internal_error("Remote access requires an available local daemon")
            })?;
            return access.request(operation, params).await;
        }
        match method {
            "core.ping" => {
                let parsed: PingParams = if params.is_null() {
                    PingParams::default()
                } else {
                    serde_json::from_value(params).map_err(|err| {
                        RpcError::invalid_params(format!("Invalid ping params: {err}"))
                    })?
                };
                let host_probe = if parsed.probe_host {
                    Some(
                        self.peer
                            .call_host("host.ping", json!({}), &self.peer.shutdown)
                            .await
                            .map_err(|err| {
                                RpcError::host_call_failed(
                                    format!("host.ping failed: {}", err.message),
                                    Some(err.to_error_object()),
                                )
                            })?,
                    )
                } else {
                    None
                };
                let uptime_ms =
                    u64::try_from(self.started_at.elapsed().as_millis()).unwrap_or(u64::MAX);
                serde_json::to_value(PingResult {
                    ok: true,
                    server_version: self.config.version.clone(),
                    uptime_ms,
                    pid: std::process::id(),
                    host_probe,
                })
                .map_err(|err| RpcError::internal_error(err.to_string()))
            }
            "core.capabilities.list" => serde_json::to_value(CapabilitiesListResult {
                domains: classic_domains(),
                external_capabilities,
            })
            .map_err(|err| RpcError::internal_error(err.to_string())),
            "core.daemon.status" => self.daemon_status(),
            "core.bootstrap" => crate::settings_rpc::handle_core_bootstrap(self, params).await,
            "session.get" => crate::settings_rpc::handle_session_get(self, params),
            "capabilities.list" => crate::settings_rpc::handle_capabilities_list(self, params),
            "runtime.projection.get" => {
                crate::settings_rpc::handle_runtime_projection_get(self, params)
            }
            "settings.get" => crate::settings_rpc::handle_settings_get(self).await,
            "settings.update" => crate::settings_rpc::handle_settings_update(self, params).await,
            "settings.export" => crate::settings_rpc::handle_settings_export(self, params).await,
            "settings.import" => crate::settings_rpc::handle_settings_import(self, params).await,
            "developer_settings.get" => {
                crate::settings_rpc::handle_developer_settings_get(self).await
            }
            "developer_settings.update" => {
                crate::settings_rpc::handle_developer_settings_update(self, params).await
            }
            "developer_settings.reset" => {
                crate::settings_rpc::handle_developer_settings_reset(self).await
            }
            "developer_settings.diagnostics" => {
                crate::settings_rpc::handle_developer_settings_diagnostics(self, params)
            }
            "locale.set" => crate::settings_rpc::handle_locale_set(self, params).await,
            "pending_task.write" => {
                crate::settings_rpc::handle_pending_task_write(self, params).await
            }
            "pending_task.consume" => {
                crate::settings_rpc::handle_pending_task_consume(self, params).await
            }
            "pending_task.peek" => {
                crate::settings_rpc::handle_pending_task_peek(self, params).await
            }
            "pending_task.clear" => crate::settings_rpc::handle_pending_task_clear(self).await,
            "workspace.list" => crate::workspace_rpc::handle_list(self).await,
            "workspace.ensure_default" => crate::workspace_rpc::handle_ensure_default(self).await,
            "workspace.preview_default" => {
                crate::workspace_rpc::handle_preview_default(self, params).await
            }
            "workspace.add" => crate::workspace_rpc::handle_add(self, params).await,
            "workspace.set_active" => crate::workspace_rpc::handle_set_active(self, params).await,
            "workspace.remove" => crate::workspace_rpc::handle_remove(self, params).await,
            "workspace.update" => crate::workspace_rpc::handle_update(self, params).await,
            "workspace.add_linked_folder" => {
                crate::workspace_rpc::handle_add_linked_folder(self, params).await
            }
            "workspace.remove_linked_folder" => {
                crate::workspace_rpc::handle_remove_linked_folder(self, params).await
            }
            "workspace.set_primary" => crate::workspace_rpc::handle_set_primary(self, params).await,
            "workspace.info" => crate::workspace_rpc::handle_info(params).await,
            "workspace.search_files" => crate::workspace_rpc::handle_search_files(params).await,
            "projects.list" => crate::workspace_rpc::handle_projects_list(self, params).await,
            "model_routing.get" => crate::model_routing_rpc::handle_get(self).await,
            "model_routing.update" => crate::model_routing_rpc::handle_update(self, params).await,
            "model_routing.preview" => crate::model_routing_rpc::handle_preview(self).await,
            "input_prediction.request" => {
                crate::input_prediction_rpc::handle_request(self, params).await
            }
            "input_prediction.cancel" => crate::input_prediction_rpc::handle_cancel(self, params),
            "input_prediction.validate" => {
                crate::input_prediction_rpc::handle_validate(self, params).await
            }
            "input_prediction.status" => {
                crate::input_prediction_rpc::handle_status(self, params).await
            }
            "classic.chat.send" => {
                self.input_prediction().preempt();
                classic::handle_send(self, params).await
            }
            "classic.chat.start_task" => {
                self.input_prediction().preempt();
                classic::handle_start_task(self, params).await
            }
            "classic.chat.abort" => classic::handle_abort(self, params),
            "classic.chat.reattach" => classic::handle_reattach(self, params),
            "classic.chat.listActive" => classic::handle_list_active(self),
            "classic.chat.compact" => classic::handle_compact(self, params).await,
            "classic.chat.compaction.get" => classic::handle_compaction_get(self, params),
            "classic.chat.context_restored" => {
                classic_conversations::handle_context_restored(self, params).await
            }
            "task_overview.list" => crate::task_overview_rpc::handle_list(self, params),
            "task_overview.mark_read" => {
                crate::task_overview_rpc::handle_mark_read(self, params).await
            }
            "diagnostics.prompt_snapshots.list" => {
                crate::diagnostics_rpc::handle_snapshots_list(self, params)
            }
            "diagnostics.prompt_snapshots.get" => {
                crate::diagnostics_rpc::handle_snapshots_get(self, params)
            }
            "diagnostics.prompt_context_epochs.list" => {
                crate::diagnostics_rpc::handle_context_epochs_list(self, params)
            }
            "diagnostics.prompt_context_epochs.events" => {
                crate::diagnostics_rpc::handle_context_epochs_events(self, params)
            }
            "diagnostics.prompt_context_epochs.chain" => {
                crate::diagnostics_rpc::handle_context_epochs_chain(self, params)
            }
            "selection.quote" => crate::selection_rpc::handle_quote(self, params),
            "selection.create_child" => {
                crate::selection_rpc::handle_create_child(self, params).await
            }
            "selection.list_children" => crate::selection_rpc::handle_list_children(self, params),
            "selection.read_child" => crate::selection_rpc::handle_read_child(self, params),
            "selection.save_draft" => crate::selection_rpc::handle_save_draft(self, params),
            "notifications.set_foreground" => {
                crate::notifications_rpc::handle_set_foreground(self, params)
            }
            "notifications.mark_read" => crate::notifications_rpc::handle_mark_read(self, params),
            "notifications.evaluate" => {
                crate::notifications_rpc::handle_evaluate(self, params).await
            }
            "conversation.browser_partition" => {
                classic_conversations::handle_browser_partition(self, params)
            }
            "classic.permission.decide" => classic::handle_permission_decide(self, params),
            "classic.access.set" => classic::handle_access_set(self, params),
            "classic.goal.start" => classic_goal::handle_start(self, params).await,
            "classic.goal.resume" => classic_goal::handle_resume(self, params).await,
            "classic.goal.pause" => classic_goal::handle_pause(self, params).await,
            "classic.goal.clear" => classic_goal::handle_clear(self, params).await,
            "classic.goal.getState" => classic_goal::handle_get_state(self, params),
            "classic.conversations.list" => classic_conversations::handle_list(self, params),
            "classic.conversations.search" => classic_conversations::handle_search(self, params),
            "classic.conversations.create" => {
                classic_conversations::handle_create(self, params).await
            }
            "classic.conversations.get" => classic_conversations::handle_get(self, params),
            "classic.conversations.updateTitle" => {
                classic_conversations::handle_update_title(self, params).await
            }
            "classic.conversations.updateMode" => {
                classic_conversations::handle_update_mode(self, params).await
            }
            "classic.conversations.updateFastMode" => {
                classic_conversations::handle_update_fast_mode(self, params).await
            }
            "classic.conversations.updatePreferredExecutionIsolation" => {
                classic_conversations::handle_update_preferred_execution_isolation(self, params)
                    .await
            }
            "classic.conversations.updateModelEffort" => {
                classic_conversations::handle_update_model_effort(self, params).await
            }
            "classic.conversations.appendMessage" => {
                classic_conversations::handle_append_message(self, params).await
            }
            "classic.conversations.updateLastMessage" => {
                classic_conversations::handle_update_last_message(self, params).await
            }
            "classic.conversations.replaceMessages" => {
                classic_conversations::handle_replace_messages(self, params).await
            }
            "classic.conversations.archive" => {
                classic_conversations::handle_archive(self, params).await
            }
            "classic.conversations.restore" => {
                classic_conversations::handle_restore(self, params).await
            }
            "classic.conversations.pin" => classic_conversations::handle_pin(self, params).await,
            "classic.conversations.unpin" => {
                classic_conversations::handle_unpin(self, params).await
            }
            "classic.conversations.reorderPinned" => {
                classic_conversations::handle_reorder_pinned(self, params).await
            }
            "classic.conversations.autoArchive" => {
                classic_conversations::handle_auto_archive(self, params).await
            }
            "classic.conversations.delete" => {
                classic_conversations::handle_delete(self, params).await
            }
            "classic.conversations.addUsage" => {
                classic_conversations::handle_add_usage(self, params).await
            }
            "classic.conversations.markRead" => {
                classic_conversations::handle_mark_read(self, params).await
            }
            "classic.conversations.set_active" => {
                classic_conversations::handle_set_active(self, params).await
            }
            "usage.snapshot" => crate::runtime_rpc::usage(self, params).await,
            "runtime.manifests.list" => crate::runtime_rpc::manifests(params),
            "runtime.install" => crate::runtime_rpc::install(self, params).await,
            "runtime.list" => crate::runtime_rpc::list(params),
            "runtime.probe" => crate::runtime_rpc::probe(self, params).await,
            "classic.usage.stats" => classic_usage::handle_stats(self, params).await,
            "classic.usage.daily" => classic_usage::handle_daily(self, params).await,
            "classic.usage.day" => classic_usage::handle_day(self, params).await,
            "classic.usage.channelBudget" => {
                classic_usage::handle_channel_budget(self, params).await
            }
            "classic.usage.saveChannelBudget" => {
                classic_usage::handle_save_channel_budget(self, params)
            }
            "classic.usage.cacheHitRate" => classic_usage::handle_cache_hit_rate(self).await,
            "classic.skills.list" | "classic.skills.refresh" => {
                classic_skills::handle_list(self, params)
            }
            "classic.skills.getDetail" | "classic.skills.get_detail" => {
                classic_skills::handle_get_detail(self, params)
            }
            "classic.skills.saveFromPrompt" | "classic.skills.save_from_prompt" => {
                classic_skills::handle_save_from_prompt(self, params)
            }
            "classic.skills.enable" => classic_skills::handle_set_enabled(self, params, true),
            "classic.skills.disable" => classic_skills::handle_set_enabled(self, params, false),
            "classic.skills.listAvailable" | "classic.skills.list_available" => {
                classic_skills::handle_list_available(self, params)
            }
            "classic.skills.link" => classic_skills::handle_link(self, params),
            "classic.skills.unlink" => classic_skills::handle_unlink(self, params),
            "classic.skills.uninstall" => classic_skills::handle_uninstall(self, params),
            "classic.skills.install_targets" => {
                classic_skills::handle_install_targets(self, params).await
            }
            "classic.skills.upload_zip" => classic_skills::handle_upload_zip(self, params).await,
            "classic.skills.marketplace_list" => {
                classic_skills::handle_marketplace_list(self, params).await
            }
            "classic.skills.marketplace_detail" => {
                classic_skills::handle_marketplace_detail(self, params).await
            }
            "classic.skills.marketplace_install" => {
                classic_skills::handle_marketplace_install(self, params).await
            }
            "classic.skills.skillhub_query" => {
                classic_skills::handle_skillhub_query(self, params).await
            }
            "classic.skills.skillhub_detail" => {
                classic_skills::handle_skillhub_detail(params).await
            }
            "classic.skills.skillhub_status" => classic_skills::handle_skillhub_status(self),
            "classic.skills.skillhub_sync" => classic_skills::handle_skillhub_sync(self),
            "classic.skills.skillhub_install" => {
                classic_skills::handle_skillhub_install(self, params).await
            }
            "classic.skills.skillhub_categories" => {
                classic_skills::handle_skillhub_categories(params).await
            }
            "classic.skills.qoder_query" => classic_skills::handle_qoder_query(params).await,
            "classic.skills.qoder_detail" => classic_skills::handle_qoder_detail(params).await,
            "classic.skills.qoder_install" => {
                classic_skills::handle_qoder_install(self, params).await
            }
            "classic.skills.qoder_taxonomies" => {
                classic_skills::handle_qoder_taxonomies(params).await
            }
            "classic.mcp.listInstalled" | "classic.mcp.list_installed" => {
                classic_mcp::handle_list_installed(self)
            }
            "classic.mcp.listCapabilities" | "classic.mcp.list_capabilities" => {
                classic_mcp::handle_list_capabilities(self)
            }
            "classic.mcp.listCredentials" | "classic.mcp.list_credentials" => {
                classic_mcp::handle_list_credentials(self)
            }
            "classic.mcp.putCredential" | "classic.mcp.credential_put" => {
                classic_mcp::handle_put_credential(self, params).await
            }
            "classic.mcp.deleteCredential" | "classic.mcp.credential_delete" => {
                classic_mcp::handle_delete_credential(self, params).await
            }
            "classic.mcp.upsertServer" | "classic.mcp.upsert_server" | "classic.mcp.install" => {
                classic_mcp::handle_upsert_server(self, params)
            }
            "classic.mcp.uninstall" => classic_mcp::handle_uninstall(self, params).await,
            "classic.mcp.setEnabled" | "classic.mcp.set_enabled" => {
                classic_mcp::handle_set_enabled(self, params)
            }
            "classic.mcp.setToolVisibility" | "classic.mcp.set_tool_visibility" => {
                classic_mcp::handle_set_tool_visibility(self, params)
            }
            "classic.mcp.testConnection" | "classic.mcp.test_connection" => {
                classic_mcp::handle_test_connection(self, params).await
            }
            "classic.mcp.refreshManifest" | "classic.mcp.refresh_manifest" => {
                classic_mcp::handle_refresh_manifest(self, params).await
            }
            "classic.mcp.connectAndRegister" | "classic.mcp.connect_and_register" => {
                classic_mcp::handle_connect_and_register(self, params).await
            }
            "classic.mcp.readResource" | "classic.mcp.read_resource" => {
                classic_mcp::handle_read_resource(self, params).await
            }
            "classic.mcp.getPrompt" | "classic.mcp.get_prompt" => {
                classic_mcp::handle_get_prompt(self, params).await
            }
            "classic.mcp.oauthStart" | "classic.mcp.oauth_start" | "classic.mcp.startOAuth" => {
                classic_mcp::handle_oauth_start(self, params).await
            }
            "classic.mcp.oauthFinish" | "classic.mcp.oauth_finish" | "classic.mcp.finishOAuth" => {
                classic_mcp::handle_oauth_finish(self, params).await
            }
            "classic.mcp.oauthCancel" | "classic.mcp.oauth_cancel" | "classic.mcp.cancelOAuth" => {
                classic_mcp::handle_oauth_cancel(self, params).await
            }
            "classic.llm.subscriptionModels" => {
                classic_llm::handle_subscription_models(self, params).await
            }
            "classic.llm.catalog" => classic_llm::handle_catalog(self),
            "classic.llm.complete" => classic_llm::handle_complete(self, params).await,
            "classic.llm.quota" => classic_llm::handle_quota(self, params).await,
            "classic.llm.channels.list" => classic_llm::handle_channels_list(),
            "classic.llm.service_templates.list" => classic_llm::handle_service_templates_list(),
            "classic.llm.providers.list" => classic_llm::handle_providers_list(self),
            "classic.llm.providers.groups" => classic_llm::handle_providers_groups(self),
            "classic.llm.providers.add" => classic_llm::handle_providers_add(self, params).await,
            "classic.llm.providers.update" => {
                classic_llm::handle_providers_update(self, params).await
            }
            "classic.llm.providers.duplicate" => {
                classic_llm::handle_providers_duplicate(self, params).await
            }
            "classic.llm.providers.add_model" => {
                classic_llm::handle_providers_add_model(self, params).await
            }
            "classic.llm.providers.duplicate_model" => {
                classic_llm::handle_providers_duplicate_model(self, params).await
            }
            "classic.llm.providers.remove" => {
                classic_llm::handle_providers_remove(self, params).await
            }
            "classic.llm.providers.remove_group" => {
                classic_llm::handle_providers_remove_group(self, params).await
            }
            "classic.llm.providers.set_default" => {
                classic_llm::handle_providers_set_default(self, params).await
            }
            "classic.llm.providers.test" => classic_llm::handle_providers_test(self, params).await,
            "classic.llm.models.list" => classic_llm::handle_models_list(self, params).await,
            "classic.llm.models.fetch" => classic_llm::handle_models_fetch(self, params).await,
            "classic.llm.pricing.backfill" => classic_llm::handle_pricing_backfill(self).await,
            "classic.llm.account_usage" => classic_llm::handle_account_usage(self, params).await,
            "classic.llm.oauth.start" => classic_llm::handle_oauth_start(self, params).await,
            "classic.llm.oauth.cancel" => classic_llm::handle_oauth_cancel(self, params).await,
            "classic.llm.oauth.pending" => classic_llm::handle_oauth_pending(self),
            "classic.llm.infer" => classic_llm::handle_infer(self, params).await,
            "classic.llm.countTokens" => classic_llm::handle_count_tokens(self, params).await,
            "project.memory.pin" => project::handle_memory_pin(self, params),
            "project.memory.forget" => project::handle_memory_forget(self, params),
            "project.memory.restore" => project::handle_memory_restore(self, params),
            "project.memory.edit" => project::handle_memory_edit(self, params),
            "project.memory.setSwitches" => project::handle_memory_set_switches(self, params),
            "project.session.submit_coordination_decision" => {
                project_bot_live::handle_submit_coordination_decision(self, params)
            }
            "project.bot.hostConfigure" => {
                project_bot_live::handle_host_configure(self, params).await
            }
            "project.bot.ensureGlobal" => project_bot_live::handle_ensure_global(self, params),
            "project.bot.globalPreferences.get" => {
                project_bot_live::handle_global_preferences(self)
            }
            "project.bot.globalPreferences.update" => {
                project_bot_live::handle_update_global_preferences(self, params).await
            }
            "project.bot.create" => project_bot_live::handle_create(self, params).await,
            "project.bot.delete" => project_bot_live::handle_delete(self, params).await,
            "project.bot.rebindFolder" => {
                project_bot_live::handle_rebind_folder(self, params).await
            }
            "project.bot.stopResponse" => project_bot_live::handle_stop_response(self, params),
            "project.bot.cancelSession" => project_bot_live::handle_cancel_session(self, params),
            "project.bot.resumeSession" => {
                project_bot_live::handle_resume_session(self, params).await
            }
            "project.bot.verifySession" => {
                project_bot_live::handle_verify_session(self, params).await
            }
            "project.bot.decideObligation" => {
                project_bot_live::handle_decide_obligation(self, params).await
            }
            "project.bot.requestClaimClosure" => {
                project_bot_live::handle_request_claim_closure(self, params).await
            }
            "project.bot.decideApproval" => {
                project_bot_live::handle_decide_approval(self, params).await
            }
            "project.bot.startFamiliarize" => {
                project_bot_live::handle_start_familiarize(self, params)
            }
            "project.bot.confirmResult" => project_bot_live::handle_confirm_result(self, params),
            "project.bot.acceptReadme" => project_bot_live::handle_accept_readme(self, params),
            "project.bot.retry" => project_bot_live::handle_retry(self, params).await,
            "project.bot.takeoverHost" => project_bot_live::handle_takeover_host(self, params),
            "project.bot.recovery" => project_bot_live::handle_recovery(self, params).await,
            "project.bot.wake" => project_bot_live::handle_wake(self, params),
            "sandbox.status" | "sandbox.hooks.list" => {
                crate::sandbox_rpc::handle(method, params).await
            }
            _ => Err(RpcError::method_not_found(method)),
        }
    }
}

pub async fn serve_stdio(config: CoreServerConfig, shutdown: CancellationToken) -> io::Result<()> {
    serve_io(tokio::io::stdin(), tokio::io::stdout(), config, shutdown).await
}

pub async fn serve_io<R, W>(
    reader: R,
    writer: W,
    config: CoreServerConfig,
    shutdown: CancellationToken,
) -> io::Result<()>
where
    R: AsyncRead + Unpin + Send + 'static,
    W: AsyncWrite + Unpin + Send + 'static,
{
    let _version_guard = crate::daemon::matter_service_guard(&config.data_home)?;
    match crate::daemon::lock_daemon_lifetime(&config.data_home) {
        Ok(_lock) => crate::daemon::retire_legacy_evidence(&config.data_home),
        Err(error) => eprintln!(
            "peer core evidence retirement deferred ({:?})",
            error.kind()
        ),
    }
    let engine = CoreEngine::new(config, shutdown, None)?;
    let conn_result = serve_connection(Arc::clone(&engine), reader, writer).await;
    engine.shutdown_and_drain().await;
    conn_result
}

pub async fn serve_connection<R, W>(engine: Arc<CoreEngine>, reader: R, writer: W) -> io::Result<()>
where
    R: AsyncRead + Unpin + Send + 'static,
    W: AsyncWrite + Unpin + Send + 'static,
{
    serve_peer(engine, reader, writer, None).await
}

pub(crate) async fn serve_peer<R, W>(
    engine: Arc<CoreEngine>,
    reader: R,
    writer: W,
    pid: Option<u32>,
) -> io::Result<()>
where
    R: AsyncRead + Unpin + Send + 'static,
    W: AsyncWrite + Unpin + Send + 'static,
{
    let mut line_reader = BoundedLineReader::new(reader);
    let writer_handle = FrameWriterHandle::spawn(writer);
    let client_writer = writer_handle.writer();
    let client_id = engine.hub.register_client(client_writer.clone());
    let context = engine.context_for_client(client_id);
    let shutdown = engine.shutdown.clone();
    let mut tasks = JoinSet::new();
    let mut stop_daemon = false;
    let mut disconnecting = false;

    let loop_result: io::Result<()> = loop {
        while tasks.try_join_next().is_some() {}

        let next = tokio::select! {
            biased;
            _ = client_writer.closed() => {
                break Err(io::Error::new(
                    io::ErrorKind::BrokenPipe,
                    "JSON-RPC output writer closed",
                ));
            }
            line = line_reader.next_line(&shutdown) => line,
        };
        let frame = match next {
            Ok(Some(frame)) => frame,
            Ok(None) => break Ok(()),
            Err(err) => {
                // Report frame limit errors cleanly before closing if the pipe is still open.
                let _ = client_writer
                    .send_value(
                        &RpcError::invalid_request(err.to_string()).to_response(Value::Null),
                    )
                    .await;
                break Err(err);
            }
        };

        if frame.iter().all(u8::is_ascii_whitespace) {
            continue;
        }

        let decoded = match decode_json_bounded(
            &frame,
            JsonLimits {
                bytes: MAX_FRAME_BYTES,
                nodes: 32_768,
                depth: 64,
                string_bytes: MAX_INBOUND_STRING_BYTES,
            },
        ) {
            Ok(doc) => doc.value,
            Err(JsonDecodeError::LimitExceeded) => {
                let err_id = extract_raw_request_id(&frame);
                if let Err(write_err) = client_writer
                    .send_value(
                        &RpcError::invalid_request("JSON frame limit exceeded").to_response(err_id),
                    )
                    .await
                {
                    break Err(write_err);
                }
                continue;
            }
            Err(JsonDecodeError::InvalidJson) => {
                let err_id = extract_raw_request_id(&frame);
                if let Err(write_err) = client_writer
                    .send_value(&RpcError::parse_error("Invalid JSON").to_response(err_id))
                    .await
                {
                    break Err(write_err);
                }
                continue;
            }
        };

        let Some(obj) = decoded.as_object() else {
            if let Err(write_err) = client_writer
                .send_value(
                    &RpcError::invalid_request("JSON-RPC payload must be an object")
                        .to_response(Value::Null),
                )
                .await
            {
                break Err(write_err);
            }
            continue;
        };

        let reply_id = extract_valid_id(obj.get("id"));
        if obj.get("jsonrpc").and_then(Value::as_str) != Some("2.0") {
            let err_id = reply_id.flatten().unwrap_or(Value::Null);
            if let Err(write_err) = client_writer
                .send_value(
                    &RpcError::invalid_request("jsonrpc version must be '2.0'").to_response(err_id),
                )
                .await
            {
                break Err(write_err);
            }
            continue;
        }

        // Handle responses to core -> host reverse requests directly on the read loop
        // so concurrent in-flight request tasks never deadlock awaiting host responses.
        if !obj.contains_key("method") {
            let has_result = obj.contains_key("result");
            let has_error = obj.contains_key("error");
            if (has_result ^ has_error)
                && let Some(id_str) = obj.get("id").and_then(Value::as_str)
            {
                engine.hub.resolve_pending(client_id, id_str, &decoded);
                continue;
            }
            let err_id = reply_id.flatten().unwrap_or(Value::Null);
            if let Err(write_err) = client_writer
                .send_value(
                    &RpcError::invalid_request("Malformed JSON-RPC message").to_response(err_id),
                )
                .await
            {
                break Err(write_err);
            }
            continue;
        }

        let Some(method) = obj.get("method").and_then(Value::as_str) else {
            let err_id = reply_id.flatten().unwrap_or(Value::Null);
            if let Err(write_err) = client_writer
                .send_value(
                    &RpcError::invalid_request("JSON-RPC method must be a string")
                        .to_response(err_id),
                )
                .await
            {
                break Err(write_err);
            }
            continue;
        };

        let params = obj.get("params").cloned().unwrap_or(Value::Null);
        match reply_id {
            // Invalid `id` type present on a request.
            None if obj.contains_key("id") => {
                if let Err(write_err) = client_writer
                    .send_value(
                        &RpcError::invalid_request("Invalid JSON-RPC request id")
                            .to_response(Value::Null),
                    )
                    .await
                {
                    break Err(write_err);
                }
            }
            // Notification (no `"id"` field).
            None => {
                if method == "core.shutdown"
                    && let Ok((_, will_stop)) = context.begin_shutdown(&params)
                {
                    disconnecting = true;
                    stop_daemon = will_stop;
                    break Ok(());
                }
            }
            // Request with valid `"id"`.
            Some(Some(id)) => match method {
                "core.initialize" => {
                    let response = format_reply(id, context.initialize(params, pid));
                    if let Err(write_err) = client_writer.send_value(&response).await {
                        break Err(write_err);
                    }
                }
                "core.rebindBundle" if engine.hub.is_client_initialized(client_id) => {
                    let result = serde_json::from_value(params)
                        .map_err(|_| RpcError::invalid_params("Invalid bundle"))
                        .and_then(|bundle| context.authenticate_bundle(bundle, pid))
                        .map(|h| json!({"boundCdhash":h}));
                    client_writer.send_value(&format_reply(id, result)).await?;
                }
                "core.shutdown" => match context.begin_shutdown(&params) {
                    Ok((val, will_stop)) => {
                        disconnecting = true;
                        stop_daemon = will_stop;
                        let response = format_reply(id, Ok(val));
                        let send_res = client_writer.send_value(&response).await;
                        break send_res;
                    }
                    Err(err) => {
                        let response = format_reply(id, Err(err));
                        if let Err(write_err) = client_writer.send_value(&response).await {
                            break Err(write_err);
                        }
                    }
                },
                _ => {
                    let ctx = Arc::clone(&context);
                    let w = client_writer.clone();
                    let method_owned = method.to_owned();
                    tasks.spawn(async move {
                        let res = ctx.handle_request(&method_owned, params).await;
                        let response = format_reply(id.clone(), res);
                        if let Err(err) = w.send_value(&response).await
                            && err.kind() == io::ErrorKind::InvalidData
                        {
                            let fallback =
                                RpcError::internal_error(err.to_string()).to_response(id);
                            let _ = w.send_value(&fallback).await;
                        }
                    });
                }
            },
            // Unreachable because reply_id == Some(None) doesn't happen, satisfy exhaustiveness.
            Some(None) => unreachable!(),
        }
    };

    drop(line_reader);
    // The shutdown reply is queued. Begin draining without waiting for
    // requests on this connection to time out; the writer still flushes it.
    if stop_daemon {
        engine.shutdown.cancel();
    }
    context.browser_discovery_stop.cancel();
    context.computer_use_disconnect.cancel();
    let computer_use = Arc::clone(&engine.computer_use);
    let _ = tokio::task::spawn_blocking(move || computer_use.disconnect(client_id)).await;
    engine.fs_service.remove_client(client_id);
    engine.resource_edit.remove_client(client_id);
    engine.interactive_results.remove_client(client_id);
    engine.hub.unregister_client(client_id);
    if tokio::time::timeout(SHUTDOWN_DRAIN_TIMEOUT, async {
        while tasks.join_next().await.is_some() {}
    })
    .await
    .is_err()
    {
        tasks.abort_all();
        while tasks.join_next().await.is_some() {}
    }
    let shutting_down = disconnecting || engine.is_draining();
    drop(context);
    drop(client_writer);
    let flush_result = writer_handle.finish().await;

    match (loop_result, flush_result) {
        (Err(err), _) => Err(err),
        (Ok(()), Err(flush_err))
            if shutting_down
                && matches!(
                    flush_err.kind(),
                    io::ErrorKind::BrokenPipe | io::ErrorKind::UnexpectedEof
                ) =>
        {
            Ok(())
        }
        (Ok(()), Err(flush_err)) => Err(flush_err),
        (Ok(()), Ok(())) => Ok(()),
    }
}

fn format_reply(id: Value, result: Result<Value, RpcError>) -> Value {
    match result {
        Ok(value) => json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": value,
        }),
        Err(err) => err.to_response(id),
    }
}

/// Returns `Some(Some(id))` if `"id"` key is present and valid (`String | Number | Null`),
/// `None` if `"id"` is absent OR invalid (callers check `obj.contains_key("id")`).
fn extract_valid_id(id: Option<&Value>) -> Option<Option<Value>> {
    let val = id?;
    if val.is_string() || val.is_i64() || val.is_u64() || val.is_null() {
        Some(Some(val.clone()))
    } else {
        None
    }
}

/// Best-effort bounded scan of an oversized or unparseable JSON-RPC frame prefix to recover
/// the caller's top-level `"id"` so clients immediately reject instead of hanging until timeout.
fn extract_raw_request_id(frame: &[u8]) -> Value {
    let prefix_len = frame.len().min(1024);
    let Ok(prefix) = std::str::from_utf8(&frame[..prefix_len]) else {
        return Value::Null;
    };
    let Some(pos) = prefix.find("\"id\"") else {
        return Value::Null;
    };
    let rest = prefix[pos + 4..].trim_start();
    let Some(rest) = rest.strip_prefix(':') else {
        return Value::Null;
    };
    let rest = rest.trim_start();
    if let Some(after_quote) = rest.strip_prefix('"') {
        let mut out = String::new();
        let mut escaped = false;
        for ch in after_quote.chars().take(128) {
            if escaped {
                out.push(ch);
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                return Value::String(out);
            } else {
                out.push(ch);
            }
        }
        return Value::Null;
    }
    let digits_len = rest
        .bytes()
        .enumerate()
        .take_while(|&(i, b)| b.is_ascii_digit() || (i == 0 && b == b'-'))
        .count();
    if digits_len > 0 {
        let token = &rest[..digits_len];
        if let Ok(n) = token.parse::<i64>() {
            return Value::Number(n.into());
        }
        if let Ok(n) = token.parse::<u64>() {
            return Value::Number(n.into());
        }
    }
    Value::Null
}

#[cfg(test)]
mod reverse_cancellation_tests {
    use super::*;
    use tokio::io::{AsyncBufReadExt, BufReader};

    #[tokio::test]
    async fn timed_out_and_cancelled_calls_notify_only_the_selected_connection() {
        let hub = Arc::new(PeerHub::new());
        let (writer, reader) = tokio::io::duplex(8192);
        let writer = FrameWriterHandle::spawn(writer);
        let id = hub.register_client(writer.writer());
        hub.clients
            .lock()
            .unwrap()
            .get_mut(&id)
            .unwrap()
            .initialized = true;
        let peer = RpcPeer::new(
            hub.clone(),
            Some(id),
            CancellationToken::new(),
            Duration::from_secs(3),
        );
        let mut frames = BufReader::new(reader).lines();
        for explicit in [true, false] {
            let cancel = CancellationToken::new();
            let call = {
                let peer = peer.clone();
                let token = cancel.clone();
                tokio::spawn(async move {
                    peer.call_host_with_timeout(
                        "host.ping",
                        json!({}),
                        if explicit {
                            Duration::from_secs(5)
                        } else {
                            Duration::from_millis(40)
                        },
                        &token,
                    )
                    .await
                })
            };
            let request: Value =
                serde_json::from_str(&frames.next_line().await.unwrap().unwrap()).unwrap();
            if explicit {
                cancel.cancel();
            }
            assert!(call.await.unwrap().is_err());
            let notice: Value =
                serde_json::from_str(&frames.next_line().await.unwrap().unwrap()).unwrap();
            assert_eq!(
                notice,
                json!({"jsonrpc":"2.0","method":"$/cancelRequest","params":{"id":request["id"]}})
            );
            hub.resolve_pending(
                id,
                request["id"].as_str().unwrap(),
                &json!({"result":"late"}),
            );
            assert!(
                hub.clients.lock().unwrap()[&id]
                    .pending
                    .lock()
                    .unwrap()
                    .is_empty()
            );
        }
        hub.unregister_client(id);
        writer.finish().await.unwrap();
    }
}

#[cfg(test)]
mod shutdown_tests {
    use super::*;
    use crate::classic::ResolvedTurnModel;
    use peer_runtime::model::{ModelConfig, NativeModel, wire::Wire};
    use tokio::net::TcpListener;

    #[tokio::test]
    async fn shutdown_drains_the_in_flight_project_wake_and_settles_its_execution() {
        let home = tempfile::tempdir().unwrap();
        let workspace = tempfile::tempdir().unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!(
            "http://{}/v1/chat/completions",
            listener.local_addr().unwrap()
        );
        let mut config = CoreServerConfig::new("0.1.0-test", home.path().to_owned());
        config.model_loader = Some(Arc::new(move |_, _, _, _, _| {
            let endpoint = endpoint.clone();
            Box::pin(async move {
                Ok(ResolvedTurnModel {
                    provider_id: "wake-test".into(),
                    effort: "low".into(),
                    model: NativeModel::new(
                        ModelConfig {
                            endpoint,
                            provider: "openai".into(),
                            model: "wake-test".into(),
                            wire: Wire::Chat,
                            generation: Default::default(),
                        },
                        None,
                        Duration::from_secs(30),
                    )
                    .unwrap(),
                })
            })
        }));
        let engine = CoreEngine::new(config, CancellationToken::new(), None).unwrap();
        let host = engine.project_host.host();
        let (entry, profile) = host.bind_workspace(workspace.path(), None).unwrap();
        let scope = &entry.workspace_id;
        let conversation = host.logical_main(&profile).unwrap();
        host.inbox()
            .append(
                scope,
                &[json!({"eventId":"shutdown-test","kind":"objective_signal"})],
            )
            .unwrap();
        engine
            .project_host
            .configure(json!({"enabled": true}))
            .await
            .unwrap();
        let (_socket, _) = tokio::time::timeout(Duration::from_secs(10), listener.accept())
            .await
            .unwrap()
            .unwrap();
        let db = rusqlite::Connection::open(home.path().join(peer_store::matter::MATTER_DATABASE))
            .unwrap();
        let read_execution = || -> peer_protocol::ConversationExecution {
            let raw:String=db.query_row("SELECT s.coordination_json FROM foreground_execution_state s JOIN turn_attempts a USING(attempt_id,logical_conversation_id) WHERE a.attempt_kind='background' AND s.logical_conversation_id=? AND a.model_turn_id=s.turn_id",[&conversation],|r|r.get(0)).unwrap();
            serde_json::from_str(&raw).unwrap()
        };
        let active = read_execution();
        assert!(!active.permits_new_run());
        let returned_while_active = tokio::select! {
            biased;
            _ = engine.drain_background() => true,
            _ = std::future::ready(()) => false,
        };
        engine.shutdown_and_drain().await;
        let stopped = read_execution();
        assert!(
            !returned_while_active,
            "shutdown drain ignored an active wake: {stopped:?}"
        );
        assert_eq!(stopped.identity, active.identity);
        assert!(stopped.permits_new_run(), "{stopped:?}");
    }
}

#[cfg(test)]
mod worker_stream_tests {
    use super::*;
    use crate::classic::WorkerConversationOutput;
    use peer_runtime::conversation_host::{ConversationEvent::*, ConversationOutput};
    use tokio::io::{AsyncBufReadExt, BufReader};

    #[tokio::test]
    async fn delegated_stream_routes_retries_and_settles_in_isolation() {
        let hub = Arc::new(PeerHub::new());
        let (writer, reader) = tokio::io::duplex(32768);
        let writer = FrameWriterHandle::spawn(writer);
        let id = hub.register_client(writer.writer());
        hub.clients
            .lock()
            .unwrap()
            .get_mut(&id)
            .unwrap()
            .initialized = true;
        let cancel = CancellationToken::new();
        let peer = RpcPeer::new(hub, None, CancellationToken::new(), Duration::from_secs(3));
        let mut frames = BufReader::new(reader).lines();
        let streams = ClassicStreamRegistry::new();
        streams
            .register_stream("main", "bot", "message", CancellationToken::new())
            .unwrap();
        let mut output = WorkerConversationOutput::new(peer, streams.clone(), cancel.clone());
        let started = || Started {
            conversation_id: "child",
        };
        output.publish(started()).await.unwrap();
        let snapshot = || streams.reattach(None, Some("child"));
        let sid = snapshot()["streamId"].clone();
        output.publish(ThinkingDelta("旧")).await.unwrap();
        output.publish(AssistantDelta("残文")).await.unwrap();
        assert!(
            output
                .model_retry(peer_runtime::model::ModelRetryNotice {
                    attempt: 2,
                    max_attempts: 3,
                    delay_ms: 100,
                    error_category: "timeout",
                    provider_code: None,
                })
                .await
                .unwrap()
        );
        assert_eq!(snapshot()["segments"], json!([]));
        assert_eq!(snapshot()["accumulatedText"], "");
        assert_eq!(snapshot()["accumulatedThinking"], "");
        output.publish(ThinkingDelta("分析")).await.unwrap();
        output.publish(AssistantDelta("一")).await.unwrap();
        output.publish(AssistantDelta("二")).await.unwrap();
        output
            .publish(ToolPrepared {
                call_id: "c",
                tool: "read",
                arguments: &json!({}),
            })
            .await
            .unwrap();
        output
            .publish(PermissionSettled {
                call_id: "c",
                granted: true,
                reason: "allowed",
            })
            .await
            .unwrap();
        output
            .publish(ToolSettled {
                call_id: "c",
                result: &json!({"status":"success"}),
                evidence_ref: None,
            })
            .await
            .unwrap();
        output.publish(AssistantDelta("三")).await.unwrap();
        let live = snapshot();
        assert_eq!(live["accumulatedText"], "一二三");
        assert_eq!(live["accumulatedThinking"], "分析");
        assert_eq!(live["segments"][2]["toolCallId"], "c");
        assert!(live["segments"][2]["result"].is_string());
        assert_eq!(
            streams.list_active()["conversationIds"],
            json!(["bot", "child"])
        );
        output.finish(None).await;
        for (i, kind) in [
            "active-changed",
            "thinking",
            "delta",
            "delta",
            "thinking",
            "delta",
            "delta",
            "tool-call",
            "permission-settled",
            "tool-result",
            "delta",
            "done",
            "active-changed",
        ]
        .into_iter()
        .enumerate()
        {
            let line = tokio::time::timeout(Duration::from_secs(2), frames.next_line())
                .await
                .unwrap()
                .unwrap()
                .unwrap();
            let frame: Value = serde_json::from_str(&line).unwrap();
            assert_eq!(frame["method"], format!("chat:stream:{kind}"));
            assert_eq!(frame["params"]["conversationId"], "child");
            assert_eq!(frame["params"]["streamId"], sid);
            if i == 3 {
                assert_eq!(frame["params"]["resetPreview"], true);
            }
            if i == 10 {
                assert_eq!(frame["params"]["streamRevision"], live["streamRevision"]);
            }
        }
        assert_eq!(snapshot()["terminalStatus"], "done");
        output.publish(started()).await.unwrap();
        let previous = snapshot();
        output.publish(started()).await.unwrap();
        assert_eq!(
            streams.reattach(previous["streamId"].as_str(), None)["terminalStatus"],
            "done"
        );
        output.finish(Some("failed")).await;
        assert_eq!(snapshot()["terminalStatus"], "error");
        output.publish(started()).await.unwrap();
        cancel.cancel();
        output.finish(None).await;
        assert_eq!(snapshot()["terminalStatus"], "aborted");
        assert_eq!(streams.list_active()["conversationIds"], json!(["bot"]));
    }
}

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

    #[test]
    fn handle_request_future_stays_compact_and_safe_for_windows_1mib_stack() {
        fn future_size<F: std::future::Future>(_: &F) -> usize {
            std::mem::size_of::<F>()
        }
        let tmp = tempfile::tempdir().expect("tempdir");
        let engine = CoreEngine::new(
            CoreServerConfig::new("0.1.0-test", tmp.path().to_path_buf()),
            CancellationToken::new(),
            None,
        )
        .expect("engine");
        let ctx = engine.context_for_client(1);
        let fut = ctx.handle_request("core.ping", Value::Null);
        let sz = future_size(&fut);
        assert!(
            sz <= 4_096,
            "handle_request future size is {sz} bytes (> 4 KiB; risks Windows 1 MiB debug stack overflow)"
        );
    }

    #[test]
    fn serve_io_handles_rpcs_inside_windows_1mib_thread_stack() {
        // Reproduces Windows MSVC's 1 MiB default main-thread stack under current_thread Tokio
        // runtime (matching `peer-native core --daemon` / `--stdio` in `peer-cli/src/cancellation.rs`).
        let handle = std::thread::Builder::new()
            .name("win-1mib-stack-check".to_owned())
            .stack_size(1024 * 1024)
            .spawn(|| {
                let rt = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .expect("current_thread runtime");
                rt.block_on(async {
                    let tmp = tempfile::tempdir().expect("tempdir");
                    let (client_stream, server_stream) = tokio::io::duplex(64 * 1024);
                    let (client_read, client_write) = tokio::io::split(client_stream);
                    let (server_read, server_write) = tokio::io::split(server_stream);

                    let shutdown = CancellationToken::new();
                    let server_cfg = CoreServerConfig::new("0.1.0-test", tmp.path().to_path_buf());
                    let server_task = tokio::spawn(serve_io(
                        server_read,
                        server_write,
                        server_cfg,
                        shutdown.clone(),
                    ));

                    let client_cfg =
                        crate::LocalCoreClientConfig::new(tmp.path()).with_heartbeat_interval(None);
                    let client =
                        crate::LocalCoreClient::connect_io(client_read, client_write, client_cfg)
                            .await
                            .expect("connect_io");

                    let ping = client
                        .request("core.ping", json!({ "probeHost": false }))
                        .await
                        .expect("core.ping on 1 MiB stack");
                    assert_eq!(ping["ok"], true);

                    let status = client
                        .request("core.daemon.status", json!({}))
                        .await
                        .expect("core.daemon.status on 1 MiB stack");
                    assert!(status.is_object());

                    let settings = client
                        .request("settings.get", json!({}))
                        .await
                        .expect("settings.get on 1 MiB stack");
                    assert!(settings.is_object());

                    let workspaces = client
                        .request("workspace.list", json!({}))
                        .await
                        .expect("workspace.list on 1 MiB stack");
                    assert!(workspaces.is_object() || workspaces.is_array());

                    let providers = client
                        .request("classic.llm.providers.list", json!({}))
                        .await
                        .expect("classic.llm.providers.list on 1 MiB stack");
                    assert!(providers.is_object() || providers.is_array());

                    client.shutdown(false).await.expect("shutdown");
                    shutdown.cancel();
                    server_task
                        .await
                        .expect("server join")
                        .expect("server clean exit");
                });
            })
            .expect("spawn 1 MiB stack thread");

        handle
            .join()
            .expect("1 MiB thread must complete without stack overflow");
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

        if method == "host.runtime.openLoginTerminal" {
            return pick_slot(preferred_client_id?);
        }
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

    #[cfg(test)]
    pub(crate) fn test_noop() -> Self {
        Self::new(
            Arc::new(PeerHub::new()),
            None,
            CancellationToken::new(),
            Duration::from_secs(1),
        )
    }

    pub(crate) async fn notify_caller(&self, method: &str, params: Value) -> io::Result<()> {
        let writer = self
            .client_id
            .and_then(|id| {
                self.hub
                    .clients
                    .lock()
                    .ok()?
                    .get(&id)
                    .filter(|slot| slot.initialized)
                    .map(|slot| slot.writer.clone())
            })
            .ok_or(io::ErrorKind::NotConnected)?;
        tokio::time::timeout(
            MULTI_CLIENT_NOTIFY_TIMEOUT,
            writer.send_value(&json!({"jsonrpc":"2.0","method":method,"params":params})),
        )
        .await
        .map_err(|_| io::ErrorKind::TimedOut)?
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
    admission: Arc<Mutex<bool>>,
    local_tx: mpsc::UnboundedSender<LocalJob>,
    io_handle: Option<tokio::runtime::Handle>,
    active_background: Arc<AtomicUsize>,
    background_done: Arc<Notify>,
}

impl LocalBackgroundSpawner {
    fn bg_guard(&self) -> Option<BackgroundCounterGuard> {
        let closed = self.admission.lock().ok()?;
        if *closed {
            return None;
        }
        self.active_background.fetch_add(1, Ordering::SeqCst);
        Some(BackgroundCounterGuard {
            counter: Arc::clone(&self.active_background),
            notify: Arc::clone(&self.background_done),
        })
    }

    pub(crate) fn spawn<F>(&self, spawn_fn: F) -> Result<(), RpcError>
    where
        F: FnOnce(BackgroundCounterGuard) + Send + 'static,
    {
        let guard = self.bg_guard().ok_or_else(RpcError::shutting_down)?;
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
        let Some(guard) = self.bg_guard() else {
            return false;
        };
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
    admission: Arc<Mutex<bool>>,
    pub config: CoreServerConfig,
    pub started_at: Instant,
    pub hub: Arc<PeerHub>,
    pub shutdown: CancellationToken,
    pub daemon_meta: Option<DaemonRuntimeMeta>,
    pub(crate) remote_access: std::sync::OnceLock<Arc<crate::remote_access_rpc::RemoteAccess>>,
    pub(crate) recovery: crate::recovery::Recovery,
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
    pub(crate) routine_wake: Arc<Notify>,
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
        let admission = Arc::new(Mutex::new(false));
        let spawner = LocalBackgroundSpawner {
            admission: admission.clone(),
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
            remote_access: Default::default(),
            recovery: crate::recovery::Recovery::new(),
            memory_root_at_startup,
            computer_use: Arc::new(computer_use),
            admission,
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
        if engine.daemon_meta.is_some() {
            engine.project_host.install_group_listener();
            engine.recovery.begin(&engine);
            let shrink_home = engine.config.data_home.clone();
            let shrink_cancel = engine.shutdown.clone();
            let _ = engine.local_tx.send(Box::new(move || {
                tokio::task::spawn_local(async move {
                    tokio::select! {
                        biased;
                        _ = shrink_cancel.cancelled() => return,
                        _ = tokio::time::sleep(Duration::from_secs(3)) => {}
                    }
                    let _ = tokio::task::spawn_blocking(move || {
                        peer_store::shrink_idle_memory(&shrink_home);
                    })
                    .await;
                });
            }));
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

    pub(crate) async fn retire_if_idle(self: &Arc<Self>, clients: usize) -> bool {
        let generation = self.hub.next_client_id.load(Ordering::SeqCst);
        let idle = || {
            !self.is_draining()
                && self.hub.next_client_id.load(Ordering::SeqCst) == generation
                && self.hub.connected_counts() == (clients, clients)
                && self.active_background.load(Ordering::SeqCst) == 0
                && self.recovery.ready_for_exit()
                && self.streams.list_active()["streams"] == json!([])
                && self.project_host.idle_for_exit()
        };
        for phase in 0..2 {
            if !idle() {
                return false;
            }
            let core = self.clone();
            if !tokio::task::spawn_blocking(move || {
                core.remote_access.get().is_some_and(|r| r.idle_for_exit())
                    && core.project_host.durable_idle()
            })
            .await
            .unwrap_or(false)
            {
                return false;
            }
            if phase == 0 {
                tokio::time::sleep(Duration::from_millis(120)).await;
            }
        }
        let Ok(mut closed) = self.admission.lock() else {
            return false;
        };
        if *closed || !idle() {
            return false;
        }
        *closed = true;
        self.draining.store(true, Ordering::SeqCst);
        true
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
        if self.daemon_meta.is_some() {
            self.recovery.drain().await
        }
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
            admission: self.engine.admission.clone(),
            local_tx: self.local_tx.clone(),
            io_handle: tokio::runtime::Handle::try_current().ok(),
            active_background: Arc::clone(&self.active_background),
            background_done: Arc::clone(&self.background_done),
        }
        .spawn(spawn_fn)
    }

    async fn authenticate_bundle(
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
            && let Ok(Ok(hash)) = crate::verification::bounded(move || {
                peer_runtime::credentials::bind_signed_bundle(
                    &bundle.executable,
                    pid,
                    &bundle.native_cdhash,
                )
            })
            .await
        {
            return Ok(hash);
        }
        #[cfg(not(target_os = "macos"))]
        let _ = (bundle, pid);
        Err(RpcError::unauthorized(
            "BINDING_INVALID: restart and update the bundle binding",
        ))
    }

    async fn initialize(&self, params_value: Value, pid: Option<u32>) -> Result<Value, RpcError> {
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
        let bound_cdhash = match params.bundle {
            Some(bundle) => Some(self.authenticate_bundle(bundle, pid).await?),
            None => None,
        };
        if self.engine.is_draining() {
            return Err(RpcError::shutting_down());
        }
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

    async fn begin_shutdown(
        &self,
        params: &Value,
        no_requests: bool,
    ) -> Result<(Value, bool), RpcError> {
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
        let will_stop = if params["shutdownIfIdle"] == true {
            no_requests && remaining == 0 && self.engine.retire_if_idle(1).await
        } else {
            shutdown_daemon || (shutdown_if_last && remaining == 0)
        };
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

    /// Dispatches an initialized JSON-RPC request through boxed domain futures so
    /// unoptimized debug builds never assemble a monolithic multi-hundred-KiB
    /// async state machine on the thread stack (preventing Windows 1 MiB stack overflow).
    async fn handle_request(
        self: &Arc<Self>,
        method: &str,
        params: Value,
    ) -> Result<Value, RpcError> {
        if self.engine.daemon_meta.is_some()
            && self.engine.hub.is_client_initialized(self.client_id)
        {
            if method == "core.recoveryStatus" {
                return Ok(self.engine.recovery.progress());
            }
            self.engine.recovery.admit(method, &params).await?;
        }
        self.dispatch_request(method, params).await
    }

    #[inline(never)]
    fn dispatch_request<'a>(self: &'a Arc<Self>, method: &'a str, params: Value) -> RpcFuture<'a> {
        if self.engine.is_draining() {
            return ready_rpc(Err(RpcError::shutting_down()));
        }
        if !self.engine.hub.is_client_initialized(self.client_id) {
            return ready_rpc(Err(RpcError::not_initialized()));
        }
        if crate::computer_use_rpc::ComputerUseService::handles(method) {
            return Box::pin(self.handle_computer_use_request(method, params));
        }
        if matches!(
            method,
            "browser.host.checkObservation" | "browser.host.revokeObservation"
        ) {
            return Box::pin(self.handle_browser_observation_request(method, params));
        }
        if matches!(
            method,
            "browser.control"
                | "project.memory.purge"
                | "memory.consolidate"
                | "project.worktree.ownerClearFenceAndRemove"
                | "project.worktree.listFencedCleanupCandidates"
        ) || (method == "project.bot.submitInput" && params.get("browserSelection").is_some())
        {
            let interactive = match self.engine.hub.clients.lock() {
                Ok(guard) => guard
                    .get(&self.client_id)
                    .and_then(|s| s.client_info.as_ref())
                    .is_some_and(|c| matches!(c.name.as_str(), "peer-desktop" | "peer-cli")),
                Err(_) => return ready_rpc(Err(RpcError::internal_error("Peer hub unavailable"))),
            };
            if !interactive {
                return ready_rpc(Err(RpcError::unauthorized(
                    "Interactive local host required",
                )));
            }
            if method == "browser.control" {
                return Box::pin(crate::browser_control::handle(self, params));
            }
        }
        if method == "browser.host.register" {
            return ready_rpc(self.handle_browser_host_register(params));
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
                return ready_rpc(Err(error));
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
            return ready_rpc(Err(RpcError::unauthorized(
                "Use the scoped project conversation",
            )));
        }
        let external_capabilities = match self.snapshot_external_capabilities() {
            Ok(caps) => caps,
            Err(err) => return ready_rpc(Err(err)),
        };
        if matches!(
            method,
            m if m.starts_with("bus.") && crate::control::local_only(m)
        ) {
            let Some((lane, handler)) = project_io::operation(method, &params) else {
                return ready_rpc(Err(RpcError::method_not_found(method)));
            };
            return Box::pin(self.engine.project_io.run(
                Arc::clone(self),
                method.into(),
                lane,
                params,
                handler,
            ));
        }
        if method.starts_with("bus.") || method.starts_with("lease.") {
            return Box::pin(self.handle_bus_or_lease_request(method, params));
        }
        if let Some(routine_method) = method.strip_prefix("routine.") {
            return Box::pin(self.handle_routine_request(routine_method, params));
        }
        if let Some(group_method) = method.strip_prefix("group.chat.") {
            return Box::pin(crate::group_chat::handle(self, group_method, params));
        }
        if method == "project.profile.update"
            && params.get("runtimeBinding").is_some_and(|v| !v.is_null())
        {
            return Box::pin(self.handle_profile_update_with_runtime_binding(params));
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
            return Box::pin(self.engine.project_io.run(
                Arc::clone(self),
                method.into(),
                lane,
                params,
                handle,
            ));
        }
        if crate::fs_rpc::handles(method) {
            return Box::pin(crate::fs_rpc::handle(self, method, params));
        }
        if crate::resource_edit_rpc::ResourceEditService::handles(method) {
            return Box::pin(self.engine.resource_edit.handle(self, method, params));
        }
        if crate::interactive_rpc::InteractiveRpcService::handles(method) {
            return Box::pin(self.engine.interactive_results.handle(self, method, params));
        }
        if let Some(operation) = method.strip_prefix("runtime.pool.") {
            return Box::pin(crate::runtime_rpc::pool(self, operation, params));
        }
        if let Some(operation) = method.strip_prefix("runtime.instances.") {
            return Box::pin(crate::runtime_rpc::instances(self, operation, params));
        }
        if let Some(operation) = method.strip_prefix("remoteAccess.") {
            let Some(access) = self.engine.remote_access.get() else {
                return ready_rpc(Err(RpcError::internal_error(
                    "Remote access requires an available local daemon",
                )));
            };
            return Box::pin(access.request(operation, params));
        }

        if method.starts_with("classic.conversations.") {
            return self.dispatch_classic_conversations_rpc(method, params);
        }
        if method.starts_with("classic.skills.") {
            return self.dispatch_classic_skills_rpc(method, params);
        }
        if method.starts_with("classic.mcp.") {
            return self.dispatch_classic_mcp_rpc(method, params);
        }
        if method.starts_with("classic.llm.") {
            return self.dispatch_classic_llm_rpc(method, params);
        }
        if method.starts_with("workspace.") || method == "projects.list" {
            return self.dispatch_workspace_rpc(method, params);
        }
        if method.starts_with("project.") || method.starts_with("sandbox.") {
            return self.dispatch_project_and_sandbox_rpc(method, params);
        }
        if method.starts_with("classic.usage.")
            || method.starts_with("runtime.")
            || method == "usage.snapshot"
        {
            return self.dispatch_usage_and_runtime_rpc(method, params);
        }
        if method.starts_with("classic.")
            || method.starts_with("task_overview.")
            || method.starts_with("diagnostics.")
            || method.starts_with("selection.")
            || method.starts_with("notifications.")
            || method == "conversation.browser_partition"
        {
            return self.dispatch_classic_chat_and_workbench_rpc(method, params);
        }
        self.dispatch_core_and_settings_rpc(method, params, external_capabilities)
    }

    async fn handle_computer_use_request(
        self: &Arc<Self>,
        method: &str,
        params: Value,
    ) -> Result<Value, RpcError> {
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
        tokio::task::spawn_blocking(move || {
            ctx.engine.computer_use.handle(
                &method,
                params,
                ctx.client_id,
                &ctx.computer_use_disconnect,
            )
        })
        .await
        .map_err(|_| RpcError::internal_error("Computer Use host unavailable"))?
    }

    async fn handle_browser_observation_request(
        self: &Arc<Self>,
        method: &str,
        params: Value,
    ) -> Result<Value, RpcError> {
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
        Ok(if revoke {
            json!({"revoked":current})
        } else {
            json!({"current":current})
        })
    }

    fn handle_browser_host_register(&self, params: Value) -> Result<Value, RpcError> {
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
        Ok(json!({"connection":desktop.generation()}))
    }

    async fn handle_bus_or_lease_request(
        self: &Arc<Self>,
        method: &str,
        params: Value,
    ) -> Result<Value, RpcError> {
        let ctx = self.clone();
        let method = method.to_owned();
        tokio::task::spawn_blocking(move || crate::bot_bus_rpc::handle(&ctx, &method, params))
            .await
            .map_err(|_| RpcError::internal_error("BUS_STORAGE_UNAVAILABLE"))?
    }

    async fn handle_routine_request(
        self: &Arc<Self>,
        method: &str,
        params: Value,
    ) -> Result<Value, RpcError> {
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
        reply
    }

    async fn handle_profile_update_with_runtime_binding(
        self: &Arc<Self>,
        params: Value,
    ) -> Result<Value, RpcError> {
        if let Some(binding) = params.get("runtimeBinding").filter(|v| !v.is_null()) {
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
        let Some((lane, _)) = project_io::operation("project.profile.update", &params) else {
            return Err(RpcError::method_not_found("project.profile.update"));
        };
        self.engine
            .project_io
            .run(
                Arc::clone(self),
                "project.profile.update".into(),
                lane,
                params,
                handle_profile_update,
            )
            .await
    }

    async fn handle_core_ping(self: &Arc<Self>, params: Value) -> Result<Value, RpcError> {
        let parsed: PingParams = if params.is_null() {
            PingParams::default()
        } else {
            serde_json::from_value(params)
                .map_err(|err| RpcError::invalid_params(format!("Invalid ping params: {err}")))?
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
        let uptime_ms = u64::try_from(self.started_at.elapsed().as_millis()).unwrap_or(u64::MAX);
        serde_json::to_value(PingResult {
            ok: true,
            server_version: self.config.version.clone(),
            uptime_ms,
            pid: std::process::id(),
            host_probe,
        })
        .map_err(|err| RpcError::internal_error(err.to_string()))
    }

    #[inline(never)]
    fn dispatch_core_and_settings_rpc<'a>(
        self: &'a Arc<Self>,
        method: &'a str,
        params: Value,
        external_capabilities: Vec<ExternalCapabilityManifest>,
    ) -> RpcFuture<'a> {
        match method {
            "core.ping" => Box::pin(self.handle_core_ping(params)),
            "core.capabilities.list" => ready_rpc(
                serde_json::to_value(CapabilitiesListResult {
                    domains: classic_domains(),
                    external_capabilities,
                })
                .map_err(|err| RpcError::internal_error(err.to_string())),
            ),
            "core.daemon.status" => ready_rpc(self.daemon_status()),
            "core.bootstrap" => Box::pin(crate::settings_rpc::handle_core_bootstrap(self, params)),
            "session.get" => ready_rpc(crate::settings_rpc::handle_session_get(self, params)),
            "capabilities.list" => {
                ready_rpc(crate::settings_rpc::handle_capabilities_list(self, params))
            }
            "runtime.projection.get" => ready_rpc(
                crate::settings_rpc::handle_runtime_projection_get(self, params),
            ),
            "settings.get" if params["initialRoster"] == true => {
                Box::pin(crate::settings_rpc::startup_settings(self))
            }
            "settings.get" => Box::pin(crate::settings_rpc::handle_settings_get(self)),
            "settings.update" => {
                Box::pin(crate::settings_rpc::handle_settings_update(self, params))
            }
            "settings.export" => {
                Box::pin(crate::settings_rpc::handle_settings_export(self, params))
            }
            "settings.import" => {
                Box::pin(crate::settings_rpc::handle_settings_import(self, params))
            }
            "developer_settings.get" => {
                Box::pin(crate::settings_rpc::handle_developer_settings_get(self))
            }
            "developer_settings.update" => Box::pin(
                crate::settings_rpc::handle_developer_settings_update(self, params),
            ),
            "developer_settings.reset" => {
                Box::pin(crate::settings_rpc::handle_developer_settings_reset(self))
            }
            "developer_settings.diagnostics" => ready_rpc(
                crate::settings_rpc::handle_developer_settings_diagnostics(self, params),
            ),
            "locale.set" => Box::pin(crate::settings_rpc::handle_locale_set(self, params)),
            "pending_task.write" => {
                Box::pin(crate::settings_rpc::handle_pending_task_write(self, params))
            }
            "pending_task.consume" => Box::pin(crate::settings_rpc::handle_pending_task_consume(
                self, params,
            )),
            "pending_task.peek" => {
                Box::pin(crate::settings_rpc::handle_pending_task_peek(self, params))
            }
            "pending_task.clear" => Box::pin(crate::settings_rpc::handle_pending_task_clear(self)),
            "model_routing.get" => Box::pin(crate::model_routing_rpc::handle_get(self)),
            "model_routing.update" => {
                Box::pin(crate::model_routing_rpc::handle_update(self, params))
            }
            "model_routing.preview" => Box::pin(crate::model_routing_rpc::handle_preview(self)),
            "input_prediction.request" => {
                Box::pin(crate::input_prediction_rpc::handle_request(self, params))
            }
            "input_prediction.cancel" => {
                ready_rpc(crate::input_prediction_rpc::handle_cancel(self, params))
            }
            "input_prediction.validate" => {
                Box::pin(crate::input_prediction_rpc::handle_validate(self, params))
            }
            "input_prediction.status" => {
                Box::pin(crate::input_prediction_rpc::handle_status(self, params))
            }
            _ => ready_rpc(Err(RpcError::method_not_found(method))),
        }
    }

    #[inline(never)]
    fn dispatch_workspace_rpc<'a>(
        self: &'a Arc<Self>,
        method: &'a str,
        params: Value,
    ) -> RpcFuture<'a> {
        match method {
            "workspace.list" => Box::pin(crate::workspace_rpc::handle_list(self)),
            "workspace.ensure_default" => {
                Box::pin(crate::workspace_rpc::handle_ensure_default(self))
            }
            "workspace.preview_default" => {
                Box::pin(crate::workspace_rpc::handle_preview_default(self, params))
            }
            "workspace.add" => Box::pin(crate::workspace_rpc::handle_add(self, params)),
            "workspace.set_active" => {
                Box::pin(crate::workspace_rpc::handle_set_active(self, params))
            }
            "workspace.remove" => Box::pin(crate::workspace_rpc::handle_remove(self, params)),
            "workspace.update" => Box::pin(crate::workspace_rpc::handle_update(self, params)),
            "workspace.add_linked_folder" => {
                Box::pin(crate::workspace_rpc::handle_add_linked_folder(self, params))
            }
            "workspace.remove_linked_folder" => Box::pin(
                crate::workspace_rpc::handle_remove_linked_folder(self, params),
            ),
            "workspace.set_primary" => {
                Box::pin(crate::workspace_rpc::handle_set_primary(self, params))
            }
            "workspace.info" => Box::pin(crate::workspace_rpc::handle_info(params)),
            "workspace.search_files" => Box::pin(crate::workspace_rpc::handle_search_files(params)),
            "projects.list" => Box::pin(crate::workspace_rpc::handle_projects_list(self, params)),
            _ => ready_rpc(Err(RpcError::method_not_found(method))),
        }
    }

    #[inline(never)]
    fn dispatch_classic_chat_and_workbench_rpc<'a>(
        self: &'a Arc<Self>,
        method: &'a str,
        params: Value,
    ) -> RpcFuture<'a> {
        match method {
            "classic.chat.send" => {
                self.input_prediction().preempt();
                Box::pin(classic::handle_send(self, params))
            }
            "classic.chat.start_task" => {
                self.input_prediction().preempt();
                Box::pin(classic::handle_start_task(self, params))
            }
            "classic.chat.abort" => ready_rpc(classic::handle_abort(self, params)),
            "classic.chat.reattach" => ready_rpc(classic::handle_reattach(self, params)),
            "classic.chat.listActive" => ready_rpc(classic::handle_list_active(self)),
            "classic.chat.compact" => Box::pin(classic::handle_compact(self, params)),
            "classic.chat.compaction.get" => {
                ready_rpc(classic::handle_compaction_get(self, params))
            }
            "classic.chat.context_restored" => {
                Box::pin(classic_conversations::handle_context_restored(self, params))
            }
            "task_overview.list" => ready_rpc(crate::task_overview_rpc::handle_list(self, params)),
            "task_overview.mark_read" => {
                Box::pin(crate::task_overview_rpc::handle_mark_read(self, params))
            }
            "diagnostics.prompt_snapshots.list" => {
                ready_rpc(crate::diagnostics_rpc::handle_snapshots_list(self, params))
            }
            "diagnostics.prompt_snapshots.get" => {
                ready_rpc(crate::diagnostics_rpc::handle_snapshots_get(self, params))
            }
            "diagnostics.prompt_context_epochs.list" => ready_rpc(
                crate::diagnostics_rpc::handle_context_epochs_list(self, params),
            ),
            "diagnostics.prompt_context_epochs.events" => ready_rpc(
                crate::diagnostics_rpc::handle_context_epochs_events(self, params),
            ),
            "diagnostics.prompt_context_epochs.chain" => ready_rpc(
                crate::diagnostics_rpc::handle_context_epochs_chain(self, params),
            ),
            "selection.quote" => ready_rpc(crate::selection_rpc::handle_quote(self, params)),
            "selection.create_child" => {
                Box::pin(crate::selection_rpc::handle_create_child(self, params))
            }
            "selection.list_children" => {
                ready_rpc(crate::selection_rpc::handle_list_children(self, params))
            }
            "selection.read_child" => {
                ready_rpc(crate::selection_rpc::handle_read_child(self, params))
            }
            "selection.save_draft" => {
                ready_rpc(crate::selection_rpc::handle_save_draft(self, params))
            }
            "notifications.set_foreground" => ready_rpc(
                crate::notifications_rpc::handle_set_foreground(self, params),
            ),
            "notifications.mark_read" => {
                ready_rpc(crate::notifications_rpc::handle_mark_read(self, params))
            }
            "notifications.evaluate" => {
                Box::pin(crate::notifications_rpc::handle_evaluate(self, params))
            }
            "conversation.browser_partition" => ready_rpc(
                classic_conversations::handle_browser_partition(self, params),
            ),
            "classic.permission.decide" => {
                ready_rpc(classic::handle_permission_decide(self, params))
            }
            "classic.access.set" => ready_rpc(classic::handle_access_set(self, params)),
            "classic.goal.start" => Box::pin(classic_goal::handle_start(self, params)),
            "classic.goal.resume" => Box::pin(classic_goal::handle_resume(self, params)),
            "classic.goal.pause" => Box::pin(classic_goal::handle_pause(self, params)),
            "classic.goal.clear" => Box::pin(classic_goal::handle_clear(self, params)),
            "classic.goal.getState" => ready_rpc(classic_goal::handle_get_state(self, params)),
            _ => ready_rpc(Err(RpcError::method_not_found(method))),
        }
    }

    #[inline(never)]
    fn dispatch_classic_conversations_rpc<'a>(
        self: &'a Arc<Self>,
        method: &'a str,
        params: Value,
    ) -> RpcFuture<'a> {
        match method {
            "classic.conversations.list" => {
                ready_rpc(classic_conversations::handle_list(self, params))
            }
            "classic.conversations.search" => {
                ready_rpc(classic_conversations::handle_search(self, params))
            }
            "classic.conversations.create" => {
                Box::pin(classic_conversations::handle_create(self, params))
            }
            "classic.conversations.get" => {
                ready_rpc(classic_conversations::handle_get(self, params))
            }
            "classic.conversations.updateTitle" => {
                Box::pin(classic_conversations::handle_update_title(self, params))
            }
            "classic.conversations.updateMode" => {
                Box::pin(classic_conversations::handle_update_mode(self, params))
            }
            "classic.conversations.updateFastMode" => {
                Box::pin(classic_conversations::handle_update_fast_mode(self, params))
            }
            "classic.conversations.updatePreferredExecutionIsolation" => Box::pin(
                classic_conversations::handle_update_preferred_execution_isolation(self, params),
            ),
            "classic.conversations.updateModelEffort" => Box::pin(
                classic_conversations::handle_update_model_effort(self, params),
            ),
            "classic.conversations.appendMessage" => {
                Box::pin(classic_conversations::handle_append_message(self, params))
            }
            "classic.conversations.updateLastMessage" => Box::pin(
                classic_conversations::handle_update_last_message(self, params),
            ),
            "classic.conversations.replaceMessages" => {
                Box::pin(classic_conversations::handle_replace_messages(self, params))
            }
            "classic.conversations.archive" => {
                Box::pin(classic_conversations::handle_archive(self, params))
            }
            "classic.conversations.restore" => {
                Box::pin(classic_conversations::handle_restore(self, params))
            }
            "classic.conversations.pin" => {
                Box::pin(classic_conversations::handle_pin(self, params))
            }
            "classic.conversations.unpin" => {
                Box::pin(classic_conversations::handle_unpin(self, params))
            }
            "classic.conversations.reorderPinned" => {
                Box::pin(classic_conversations::handle_reorder_pinned(self, params))
            }
            "classic.conversations.autoArchive" => {
                Box::pin(classic_conversations::handle_auto_archive(self, params))
            }
            "classic.conversations.delete" => {
                Box::pin(classic_conversations::handle_delete(self, params))
            }
            "classic.conversations.addUsage" => {
                Box::pin(classic_conversations::handle_add_usage(self, params))
            }
            "classic.conversations.markRead" => {
                Box::pin(classic_conversations::handle_mark_read(self, params))
            }
            "classic.conversations.set_active" => {
                Box::pin(classic_conversations::handle_set_active(self, params))
            }
            _ => ready_rpc(Err(RpcError::method_not_found(method))),
        }
    }

    #[inline(never)]
    fn dispatch_usage_and_runtime_rpc<'a>(
        self: &'a Arc<Self>,
        method: &'a str,
        params: Value,
    ) -> RpcFuture<'a> {
        match method {
            "usage.snapshot" => Box::pin(crate::runtime_rpc::usage(self, params)),
            "runtime.projection.get" => ready_rpc(
                crate::settings_rpc::handle_runtime_projection_get(self, params),
            ),
            "runtime.manifests.list" => ready_rpc(crate::runtime_rpc::manifests(params)),
            "runtime.loginPlan" | "runtime.openLoginTerminal" => {
                Box::pin(crate::runtime_rpc::open_login_terminal(
                    method == "runtime.loginPlan",
                    self,
                    params,
                ))
            }
            "runtime.install" => Box::pin(crate::runtime_rpc::install(self, params)),
            "runtime.list" => ready_rpc(crate::runtime_rpc::list(params)),
            "runtime.probe" => Box::pin(crate::runtime_rpc::probe(self, params)),
            "classic.usage.stats" => Box::pin(classic_usage::handle_stats(self, params)),
            "classic.usage.daily" => Box::pin(classic_usage::handle_daily(self, params)),
            "classic.usage.day" => Box::pin(classic_usage::handle_day(self, params)),
            "classic.usage.channelBudget" => {
                Box::pin(classic_usage::handle_channel_budget(self, params))
            }
            "classic.usage.saveChannelBudget" => {
                ready_rpc(classic_usage::handle_save_channel_budget(self, params))
            }
            "classic.usage.cacheHitRate" => Box::pin(classic_usage::handle_cache_hit_rate(self)),
            _ => ready_rpc(Err(RpcError::method_not_found(method))),
        }
    }

    #[inline(never)]
    fn dispatch_classic_skills_rpc<'a>(
        self: &'a Arc<Self>,
        method: &'a str,
        params: Value,
    ) -> RpcFuture<'a> {
        match method {
            "classic.skills.list" | "classic.skills.refresh" => {
                ready_rpc(classic_skills::handle_list(self, params))
            }
            "classic.skills.getDetail" | "classic.skills.get_detail" => {
                ready_rpc(classic_skills::handle_get_detail(self, params))
            }
            "classic.skills.saveFromPrompt" | "classic.skills.save_from_prompt" => {
                ready_rpc(classic_skills::handle_save_from_prompt(self, params))
            }
            "classic.skills.enable" => {
                ready_rpc(classic_skills::handle_set_enabled(self, params, true))
            }
            "classic.skills.disable" => {
                ready_rpc(classic_skills::handle_set_enabled(self, params, false))
            }
            "classic.skills.listAvailable" | "classic.skills.list_available" => {
                ready_rpc(classic_skills::handle_list_available(self, params))
            }
            "classic.skills.link" => ready_rpc(classic_skills::handle_link(self, params)),
            "classic.skills.unlink" => ready_rpc(classic_skills::handle_unlink(self, params)),
            "classic.skills.uninstall" => ready_rpc(classic_skills::handle_uninstall(self, params)),
            "classic.skills.install_targets" => {
                Box::pin(classic_skills::handle_install_targets(self, params))
            }
            "classic.skills.upload_zip" => {
                Box::pin(classic_skills::handle_upload_zip(self, params))
            }
            "classic.skills.marketplace_list" => {
                Box::pin(classic_skills::handle_marketplace_list(self, params))
            }
            "classic.skills.marketplace_detail" => {
                Box::pin(classic_skills::handle_marketplace_detail(self, params))
            }
            "classic.skills.marketplace_install" => {
                Box::pin(classic_skills::handle_marketplace_install(self, params))
            }
            "classic.skills.skillhub_query" => {
                Box::pin(classic_skills::handle_skillhub_query(self, params))
            }
            "classic.skills.skillhub_detail" => {
                Box::pin(classic_skills::handle_skillhub_detail(params))
            }
            "classic.skills.skillhub_status" => {
                ready_rpc(classic_skills::handle_skillhub_status(self))
            }
            "classic.skills.skillhub_sync" => ready_rpc(classic_skills::handle_skillhub_sync(self)),
            "classic.skills.skillhub_install" => {
                Box::pin(classic_skills::handle_skillhub_install(self, params))
            }
            "classic.skills.skillhub_categories" => {
                Box::pin(classic_skills::handle_skillhub_categories(params))
            }
            "classic.skills.qoder_query" => Box::pin(classic_skills::handle_qoder_query(params)),
            "classic.skills.qoder_detail" => Box::pin(classic_skills::handle_qoder_detail(params)),
            "classic.skills.qoder_install" => {
                Box::pin(classic_skills::handle_qoder_install(self, params))
            }
            "classic.skills.qoder_taxonomies" => {
                Box::pin(classic_skills::handle_qoder_taxonomies(params))
            }
            _ => ready_rpc(Err(RpcError::method_not_found(method))),
        }
    }

    #[inline(never)]
    fn dispatch_classic_mcp_rpc<'a>(
        self: &'a Arc<Self>,
        method: &'a str,
        params: Value,
    ) -> RpcFuture<'a> {
        match method {
            "classic.mcp.listInstalled" | "classic.mcp.list_installed" => {
                ready_rpc(classic_mcp::handle_list_installed(self))
            }
            "classic.mcp.listCapabilities" | "classic.mcp.list_capabilities" => {
                ready_rpc(classic_mcp::handle_list_capabilities(self))
            }
            "classic.mcp.listCredentials" | "classic.mcp.list_credentials" => {
                ready_rpc(classic_mcp::handle_list_credentials(self))
            }
            "classic.mcp.putCredential" | "classic.mcp.credential_put" => {
                Box::pin(classic_mcp::handle_put_credential(self, params))
            }
            "classic.mcp.deleteCredential" | "classic.mcp.credential_delete" => {
                Box::pin(classic_mcp::handle_delete_credential(self, params))
            }
            "classic.mcp.upsertServer" | "classic.mcp.upsert_server" | "classic.mcp.install" => {
                ready_rpc(classic_mcp::handle_upsert_server(self, params))
            }
            "classic.mcp.uninstall" => Box::pin(classic_mcp::handle_uninstall(self, params)),
            "classic.mcp.setEnabled" | "classic.mcp.set_enabled" => {
                ready_rpc(classic_mcp::handle_set_enabled(self, params))
            }
            "classic.mcp.setToolVisibility" | "classic.mcp.set_tool_visibility" => {
                ready_rpc(classic_mcp::handle_set_tool_visibility(self, params))
            }
            "classic.mcp.testConnection" | "classic.mcp.test_connection" => {
                Box::pin(classic_mcp::handle_test_connection(self, params))
            }
            "classic.mcp.refreshManifest" | "classic.mcp.refresh_manifest" => {
                Box::pin(classic_mcp::handle_refresh_manifest(self, params))
            }
            "classic.mcp.connectAndRegister" | "classic.mcp.connect_and_register" => {
                Box::pin(classic_mcp::handle_connect_and_register(self, params))
            }
            "classic.mcp.readResource" | "classic.mcp.read_resource" => {
                Box::pin(classic_mcp::handle_read_resource(self, params))
            }
            "classic.mcp.getPrompt" | "classic.mcp.get_prompt" => {
                Box::pin(classic_mcp::handle_get_prompt(self, params))
            }
            "classic.mcp.oauthStart" | "classic.mcp.oauth_start" | "classic.mcp.startOAuth" => {
                Box::pin(classic_mcp::handle_oauth_start(self, params))
            }
            "classic.mcp.oauthFinish" | "classic.mcp.oauth_finish" | "classic.mcp.finishOAuth" => {
                Box::pin(classic_mcp::handle_oauth_finish(self, params))
            }
            "classic.mcp.oauthCancel" | "classic.mcp.oauth_cancel" | "classic.mcp.cancelOAuth" => {
                Box::pin(classic_mcp::handle_oauth_cancel(self, params))
            }
            _ => ready_rpc(Err(RpcError::method_not_found(method))),
        }
    }

    #[inline(never)]
    fn dispatch_classic_llm_rpc<'a>(
        self: &'a Arc<Self>,
        method: &'a str,
        params: Value,
    ) -> RpcFuture<'a> {
        match method {
            "classic.llm.subscriptionModels" => {
                Box::pin(classic_llm::handle_subscription_models(self, params))
            }
            "classic.llm.catalog" => ready_rpc(classic_llm::handle_catalog(self)),
            "classic.llm.complete" => Box::pin(classic_llm::handle_complete(self, params)),
            "classic.llm.quota" => Box::pin(classic_llm::handle_quota(self, params)),
            "classic.llm.channels.list" => ready_rpc(classic_llm::handle_channels_list()),
            "classic.llm.service_templates.list" => {
                ready_rpc(classic_llm::handle_service_templates_list())
            }
            "classic.llm.providers.list" => ready_rpc(classic_llm::handle_providers_list(self)),
            "classic.llm.providers.groups" => ready_rpc(classic_llm::handle_providers_groups(self)),
            "classic.llm.providers.add" => {
                Box::pin(classic_llm::handle_providers_add(self, params))
            }
            "classic.llm.providers.update" => {
                Box::pin(classic_llm::handle_providers_update(self, params))
            }
            "classic.llm.providers.duplicate" => {
                Box::pin(classic_llm::handle_providers_duplicate(self, params))
            }
            "classic.llm.providers.add_model" => {
                Box::pin(classic_llm::handle_providers_add_model(self, params))
            }
            "classic.llm.providers.duplicate_model" => {
                Box::pin(classic_llm::handle_providers_duplicate_model(self, params))
            }
            "classic.llm.providers.remove" => {
                Box::pin(classic_llm::handle_providers_remove(self, params))
            }
            "classic.llm.providers.remove_group" => {
                Box::pin(classic_llm::handle_providers_remove_group(self, params))
            }
            "classic.llm.providers.set_default" => {
                Box::pin(classic_llm::handle_providers_set_default(self, params))
            }
            "classic.llm.providers.test" => {
                Box::pin(classic_llm::handle_providers_test(self, params))
            }
            "classic.llm.models.list" => Box::pin(classic_llm::handle_models_list(self, params)),
            "classic.llm.models.fetch" => Box::pin(classic_llm::handle_models_fetch(self, params)),
            "classic.llm.pricing.backfill" => Box::pin(classic_llm::handle_pricing_backfill(self)),
            "classic.llm.account_usage" => {
                Box::pin(classic_llm::handle_account_usage(self, params))
            }
            "classic.llm.oauth.start" => Box::pin(classic_llm::handle_oauth_start(self, params)),
            "classic.llm.oauth.cancel" => Box::pin(classic_llm::handle_oauth_cancel(self, params)),
            "classic.llm.oauth.pending" => ready_rpc(classic_llm::handle_oauth_pending(self)),
            "classic.llm.infer" => Box::pin(classic_llm::handle_infer(self, params)),
            "classic.llm.countTokens" => Box::pin(classic_llm::handle_count_tokens(self, params)),
            _ => ready_rpc(Err(RpcError::method_not_found(method))),
        }
    }

    #[inline(never)]
    fn dispatch_project_and_sandbox_rpc<'a>(
        self: &'a Arc<Self>,
        method: &'a str,
        params: Value,
    ) -> RpcFuture<'a> {
        match method {
            "project.memory.pin" => ready_rpc(project::handle_memory_pin(self, params)),
            "project.memory.forget" => ready_rpc(project::handle_memory_forget(self, params)),
            "project.memory.restore" => ready_rpc(project::handle_memory_restore(self, params)),
            "project.memory.edit" => ready_rpc(project::handle_memory_edit(self, params)),
            "project.memory.setSwitches" => {
                ready_rpc(project::handle_memory_set_switches(self, params))
            }
            "project.session.submit_coordination_decision" => ready_rpc(
                project_bot_live::handle_submit_coordination_decision(self, params),
            ),
            "project.bot.hostConfigure" => {
                Box::pin(project_bot_live::handle_host_configure(self, params))
            }
            "project.bot.ensureGlobal" => {
                let ctx = Arc::clone(self);
                Box::pin(async move {
                    tokio::task::spawn_blocking(move || {
                        project_bot_live::handle_ensure_global(&ctx, params)
                    })
                    .await
                    .map_err(|_| RpcError::internal_error("global identity check failed"))?
                })
            }
            "project.bot.globalPreferences.get" => {
                ready_rpc(project_bot_live::handle_global_preferences(self))
            }
            "project.bot.globalPreferences.update" => Box::pin(
                project_bot_live::handle_update_global_preferences(self, params),
            ),
            "project.bot.create" => Box::pin(project_bot_live::handle_create(self, params)),
            "project.bot.delete" => Box::pin(project_bot_live::handle_delete(self, params)),
            "project.bot.rebindFolder" => {
                Box::pin(project_bot_live::handle_rebind_folder(self, params))
            }
            "project.bot.stopResponse" => {
                ready_rpc(project_bot_live::handle_stop_response(self, params))
            }
            "project.bot.cancelSession" => {
                ready_rpc(project_bot_live::handle_cancel_session(self, params))
            }
            "project.bot.resumeSession" => {
                Box::pin(project_bot_live::handle_resume_session(self, params))
            }
            "project.bot.verifySession" => {
                Box::pin(project_bot_live::handle_verify_session(self, params))
            }
            "project.bot.decideObligation" => {
                Box::pin(project_bot_live::handle_decide_obligation(self, params))
            }
            "project.worktree.ownerClearFenceAndRemove" => {
                ready_rpc(crate::project_worktree::handle(self, params, true))
            }
            "project.bot.requestClaimClosure" => {
                Box::pin(project_bot_live::handle_request_claim_closure(self, params))
            }
            "project.bot.decideApproval" => {
                Box::pin(project_bot_live::handle_decide_approval(self, params))
            }
            "project.bot.startFamiliarize" => {
                ready_rpc(project_bot_live::handle_start_familiarize(self, params))
            }
            "project.bot.confirmResult" => {
                ready_rpc(project_bot_live::handle_confirm_result(self, params))
            }
            "project.bot.acceptReadme" => {
                ready_rpc(project_bot_live::handle_accept_readme(self, params))
            }
            "project.bot.retry" => Box::pin(project_bot_live::handle_retry(self, params)),
            "project.bot.takeoverHost" => {
                ready_rpc(project_bot_live::handle_takeover_host(self, params))
            }
            "project.bot.recovery" => Box::pin(project_bot_live::handle_recovery(self, params)),
            "project.bot.wake" => ready_rpc(project_bot_live::handle_wake(self, params)),
            "sandbox.status" | "sandbox.hooks.list" => {
                Box::pin(crate::sandbox_rpc::handle(method, params))
            }
            _ => ready_rpc(Err(RpcError::method_not_found(method))),
        }
    }
}

type RpcFuture<'a> =
    std::pin::Pin<Box<dyn std::future::Future<Output = Result<Value, RpcError>> + Send + 'a>>;

fn ready_rpc<'a>(res: Result<Value, RpcError>) -> RpcFuture<'a> {
    Box::pin(std::future::ready(res))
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
    let client_id = {
        let Ok(closed) = engine.admission.lock() else {
            return Ok(());
        };
        if *closed {
            return Ok(());
        }
        engine.hub.register_client(client_writer.clone())
    };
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
        if method == "core.shutdown" {
            // Requests can finish while next_line is parked. A completed
            // handle is not an in-flight caller. Never abort a live request.
            while tasks.try_join_next().is_some() {}
        }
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
                    && let Ok((_, will_stop)) =
                        context.begin_shutdown(&params, tasks.is_empty()).await
                {
                    disconnecting = true;
                    stop_daemon = will_stop;
                    break Ok(());
                }
            }
            // Request with valid `"id"`.
            Some(Some(id)) => match method {
                "core.initialize" => {
                    let response = format_reply(id, context.initialize(params, pid).await);
                    if let Err(write_err) = client_writer.send_value(&response).await {
                        break Err(write_err);
                    }
                }
                "core.rebindBundle" if engine.hub.is_client_initialized(client_id) => {
                    let result = match serde_json::from_value(params) {
                        Ok(bundle) => context
                            .authenticate_bundle(bundle, pid)
                            .await
                            .map(|h| json!({"boundCdhash":h})),
                        Err(_) => Err(RpcError::invalid_params("Invalid bundle")),
                    };
                    client_writer.send_value(&format_reply(id, result)).await?;
                }
                "core.shutdown" => match context.begin_shutdown(&params, tasks.is_empty()).await {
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
        Ok(value) => {
            // Move a potentially large window into the envelope without a serde round trip.
            let mut reply = json!({"jsonrpc":"2.0","id":id});
            reply["result"] = value;
            reply
        }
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

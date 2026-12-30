//! Production pure-Rust full-duplex multiplexed local Peer Core client (ADR 165 §5.2).
//!
//! Provides a strictly safe, `Clone`-able `&self` API for native desktop shells
//! (`longbridge/nsh`, GPUI, Tauri, or UniFFI SwiftUI bridges) to drive `peer-native`
//! directly over UDS / Windows Named Pipe (`TransportMode::Daemon`) or `--stdio`
//! (`TransportMode::Stdio`) with zero Electron dependencies.

mod directory;
pub mod host_handler;
pub mod lifecycle;
pub mod p01_bundle;
pub mod start_phase;

#[cfg(test)]
mod tests;

pub use host_handler::{
    BrowserHostCallback, CapabilityExecuteCallback, CustomHostMethodCallback,
    DefaultReverseHostHandler, DesktopExternalCapabilities, HostCapabilityExecuteRequest,
    HostCapabilityExecuteResult, HostLeaseEvent, HostNotificationEvent, NotificationShowCallback,
    OAuthPromptEvent, OpenExternalCallback, ReverseHostFuture, ReverseHostHandler,
};
pub use p01_bundle::{
    BundleFingerprint, BundleIdentity, BundleRebindOutcome, DEFAULT_MACOS_TEAM_OU, FileFingerprint,
    VerifiedBundleRecord, collect_bundle_identity_for_executable, collect_current_bundle_identity,
    collect_current_bundle_verified, compute_bundle_fingerprint, compute_file_fingerprint,
};

use crate::{
    daemon::DaemonDescriptor,
    protocol::{ExternalCapabilityManifest, InitializeResult, MAX_FRAME_BYTES, RpcError},
    transport::{BoundedLineReader, FrameWriter, FrameWriterHandle, WritePriority},
};
use peer_project_agent::memory::migration::MEMORY_WRITER_FLOOR;
use peer_runtime::CancellationToken;
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    fmt, io,
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};
use tokio::{
    io::{AsyncRead, AsyncWrite},
    sync::{broadcast, oneshot},
};

const DEFAULT_REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
const DEFAULT_HEALTH_PROBE_TIMEOUT: Duration = Duration::from_millis(2_500);
const DEFAULT_HEARTBEAT_INTERVAL: Duration = Duration::from_secs(30);
const DEFAULT_WRITE_ENQUEUE_TIMEOUT: Duration = Duration::from_secs(5);
const DEFAULT_DAEMON_READY_TIMEOUT: Duration = Duration::from_secs(8);
const DEFAULT_HANDOFF_TIMEOUT: Duration = Duration::from_secs(3);
const DEFAULT_SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(3);
const DEFAULT_RECONNECT_BASE_DELAY: Duration = Duration::from_millis(150);
const MAX_RECONNECT_BACKOFF: Duration = Duration::from_secs(10);
const DEFAULT_MAX_RECONNECT_ATTEMPTS: u32 = 3;
const DEFAULT_EVENT_CHANNEL_CAPACITY: usize = 1024;
const CANCEL_NOTIFY_TIMEOUT: Duration = Duration::from_millis(500);

/// Returns `true` when `method` belongs to the high-priority control plane write lane
/// so stop/cancel/ping/shutdown frames preempt queued bulk data frames.
pub fn is_priority_control_method(method: &str) -> bool {
    matches!(
        method,
        "project.bot.stopResponse"
            | "project.bot.cancelSession"
            | "$/cancelRequest"
            | "core.ping"
            | "core.shutdown"
    )
}

fn write_priority_for_method(method: &str) -> WritePriority {
    if is_priority_control_method(method) {
        WritePriority::Control
    } else {
        WritePriority::Normal
    }
}

/// Local transport mode between the native shell and `peer-native`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TransportMode {
    /// Shared per-`data_home` daemon (`peer-native core --daemon`) over UDS / Named Pipe.
    #[default]
    Daemon,
    /// Dedicated single-session child process (`peer-native core --stdio`).
    Stdio,
}

/// Observable connection lifecycle state of [`LocalCoreClient`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConnectionState {
    Connecting,
    Connected {
        generation: u64,
        pid: u32,
        server_version: String,
        transport: TransportMode,
        endpoint: Option<String>,
    },
    Reconnecting {
        attempt: u32,
    },
    Disconnected {
        reason: String,
    },
    Shutdown,
}

/// Real-time event broadcast to subscribers of [`LocalCoreClient::subscribe`].
#[derive(Debug, Clone)]
pub enum LocalCoreEvent {
    /// Asynchronous JSON-RPC notification pushed from Peer Core.
    Notification { method: String, params: Value },
    /// Connection lifecycle state transition.
    StateChanged(ConnectionState),
    /// Event subscriber lagged behind by `lagged` broadcast messages and must
    /// perform an idempotent snapshot resync.
    ResyncRequired { lagged: u64 },
}

impl LocalCoreEvent {
    /// Attempts to decode a Core-pushed OAuth prompt (`llm.oauth.prompt`,
    /// `mcp.oauth.prompt`, or `oauth.prompt`).
    pub fn as_oauth_prompt(&self) -> Option<OAuthPromptEvent> {
        match self {
            Self::Notification { method, params } => {
                OAuthPromptEvent::from_notification(method, params)
            }
            Self::StateChanged(_) | Self::ResyncRequired { .. } => None,
        }
    }

    /// Attempts to decode a Core-pushed desktop notification (`host.notification.show`).
    pub fn as_host_notification(&self) -> Option<HostNotificationEvent> {
        match self {
            Self::Notification { method, params } => {
                HostNotificationEvent::from_notification(method, params)
            }
            Self::StateChanged(_) | Self::ResyncRequired { .. } => None,
        }
    }

    /// Attempts to decode a workspace lease/yield notification (`lease.changed`,
    /// `host.lease`, `host.yield`).
    pub fn as_host_lease(&self) -> Option<HostLeaseEvent> {
        match self {
            Self::Notification { method, params } => {
                HostLeaseEvent::from_notification(method, params)
            }
            Self::StateChanged(_) | Self::ResyncRequired { .. } => None,
        }
    }
}

/// Structured error returned by [`LocalCoreClient`] operations.
#[derive(Debug, Clone, PartialEq)]
pub enum LocalCoreError {
    /// Remote JSON-RPC error returned by Peer Core.
    Rpc(RpcError),
    /// Business RPC or startup readiness timed out.
    Timeout { method: String, timeout: Duration },
    /// Outbound bounded write queue reached capacity and applied explicit backpressure.
    Backpressure { method: String, reason: String },
    /// Caller cancelled the request via its [`CancellationToken`].
    Cancelled,
    /// Connection closed or unavailable before the request completed.
    Disconnected { reason: String },
    /// Client has been explicitly shut down.
    Shutdown,
    /// Legacy `matters.sqlite` (`user_version` 0..=9) requires offline cutover.
    OfflineCutoverRequired { code: String, message: String },
    /// Running daemon does not satisfy the required memory writer floor (`>= 16`).
    MemoryWriterFloorUnsupported { required: u32, actual: Option<u32> },
    /// Running daemon version does not match `expected_version` and handoff is disallowed.
    VersionMismatch { expected: String, actual: String },
    /// Graceful daemon retirement (`retire_daemon`) failed before the handoff deadline.
    DaemonHandoffFailed { message: String },
    /// macOS P01 signed-bundle binding validation failed (fail-closed).
    BundleBindingInvalid { message: String },
    /// Could not locate the `peer-native` executable.
    BinaryNotFound { searched: Vec<PathBuf> },
    /// Failed to spawn or start the `peer-native` process.
    SpawnFailed { message: String },
    /// Local IPC transport I/O error.
    Io { message: String },
    /// Protocol framing or JSON serialization/deserialization violation.
    Protocol { message: String },
}

impl fmt::Display for LocalCoreError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Rpc(err) => write!(f, "Peer Core RPC error ({}): {}", err.code, err.message),
            Self::Timeout { method, timeout } => {
                write!(
                    f,
                    "Peer Core RPC '{method}' timed out after {}ms",
                    timeout.as_millis()
                )
            }
            Self::Backpressure { method, reason } => {
                write!(f, "Peer Core RPC '{method}' backpressure: {reason}")
            }
            Self::Cancelled => write!(f, "Peer Core RPC request cancelled"),
            Self::Disconnected { reason } => write!(f, "Peer Core disconnected: {reason}"),
            Self::Shutdown => write!(f, "LocalCoreClient is shut down"),
            Self::OfflineCutoverRequired { code, message } => {
                write!(f, "Offline cutover required ({code}): {message}")
            }
            Self::MemoryWriterFloorUnsupported { required, actual } => write!(
                f,
                "Peer Core memory writer floor unsupported (required >= {required}, actual {actual:?})"
            ),
            Self::VersionMismatch { expected, actual } => write!(
                f,
                "Peer Core version mismatch (expected '{expected}', actual '{actual}')"
            ),
            Self::DaemonHandoffFailed { message } => {
                write!(f, "Peer Core daemon handoff failed: {message}")
            }
            Self::BundleBindingInvalid { message } => {
                write!(f, "BINDING_INVALID: {message}")
            }
            Self::BinaryNotFound { searched } => {
                let paths: Vec<String> = searched.iter().map(|p| p.display().to_string()).collect();
                write!(
                    f,
                    "peer-native binary not found (searched: {})",
                    paths.join(", ")
                )
            }
            Self::SpawnFailed { message } => write!(f, "failed to spawn Peer Core: {message}"),
            Self::Io { message } => write!(f, "Peer Core I/O error: {message}"),
            Self::Protocol { message } => write!(f, "Peer Core protocol error: {message}"),
        }
    }
}

impl std::error::Error for LocalCoreError {}

/// Configuration for connecting [`LocalCoreClient`].
#[derive(Clone)]
pub struct LocalCoreClientConfig {
    pub data_home: PathBuf,
    pub binary_path: Option<PathBuf>,
    pub transport: TransportMode,
    pub client_name: String,
    pub client_version: String,
    pub external_capabilities: Vec<ExternalCapabilityManifest>,
    pub expected_version: Option<String>,
    pub allow_version_handoff: bool,
    pub min_memory_writer_floor: u32,
    pub request_timeout: Duration,
    pub health_probe_timeout: Duration,
    pub heartbeat_interval: Option<Duration>,
    pub write_enqueue_timeout: Duration,
    pub daemon_ready_timeout: Duration,
    pub handoff_timeout: Duration,
    pub shutdown_timeout: Duration,
    pub max_reconnect_attempts: u32,
    pub reconnect_base_delay: Duration,
    pub event_channel_capacity: usize,
    pub macos_team_ou: String,
    pub auto_collect_macos_bundle: bool,
    pub explicit_bundle: Option<BundleIdentity>,
    pub host_handler: Option<Arc<dyn ReverseHostHandler>>,
    pub extra_env: Vec<(String, String)>,
}

impl fmt::Debug for LocalCoreClientConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LocalCoreClientConfig")
            .field("data_home", &self.data_home)
            .field("binary_path", &self.binary_path)
            .field("transport", &self.transport)
            .field("client_name", &self.client_name)
            .field("client_version", &self.client_version)
            .field("expected_version", &self.expected_version)
            .field("allow_version_handoff", &self.allow_version_handoff)
            .field("min_memory_writer_floor", &self.min_memory_writer_floor)
            .field("request_timeout", &self.request_timeout)
            .field("heartbeat_interval", &self.heartbeat_interval)
            .field("write_enqueue_timeout", &self.write_enqueue_timeout)
            .field("max_reconnect_attempts", &self.max_reconnect_attempts)
            .field("event_channel_capacity", &self.event_channel_capacity)
            .field("has_host_handler", &self.host_handler.is_some())
            .finish()
    }
}

impl LocalCoreClientConfig {
    /// Creates a default configuration targeting `data_home` in [`TransportMode::Daemon`].
    pub fn new(data_home: impl Into<PathBuf>) -> Self {
        Self {
            data_home: data_home.into(),
            binary_path: None,
            transport: TransportMode::Daemon,
            client_name: "peer-native-desktop".to_owned(),
            client_version: env!("CARGO_PKG_VERSION").to_owned(),
            external_capabilities: Vec::new(),
            expected_version: None,
            allow_version_handoff: true,
            min_memory_writer_floor: MEMORY_WRITER_FLOOR,
            request_timeout: DEFAULT_REQUEST_TIMEOUT,
            health_probe_timeout: DEFAULT_HEALTH_PROBE_TIMEOUT,
            heartbeat_interval: Some(DEFAULT_HEARTBEAT_INTERVAL),
            write_enqueue_timeout: DEFAULT_WRITE_ENQUEUE_TIMEOUT,
            daemon_ready_timeout: DEFAULT_DAEMON_READY_TIMEOUT,
            handoff_timeout: DEFAULT_HANDOFF_TIMEOUT,
            shutdown_timeout: DEFAULT_SHUTDOWN_TIMEOUT,
            max_reconnect_attempts: DEFAULT_MAX_RECONNECT_ATTEMPTS,
            reconnect_base_delay: DEFAULT_RECONNECT_BASE_DELAY,
            event_channel_capacity: DEFAULT_EVENT_CHANNEL_CAPACITY,
            macos_team_ou: DEFAULT_MACOS_TEAM_OU.to_owned(),
            auto_collect_macos_bundle: true,
            explicit_bundle: None,
            host_handler: None,
            extra_env: Vec::new(),
        }
    }

    pub fn with_binary_path(mut self, path: impl Into<PathBuf>) -> Self {
        self.binary_path = Some(path.into());
        self
    }

    pub fn with_transport(mut self, transport: TransportMode) -> Self {
        self.transport = transport;
        self
    }

    pub fn with_client_info(mut self, name: impl Into<String>, version: impl Into<String>) -> Self {
        self.client_name = name.into();
        self.client_version = version.into();
        self
    }

    pub fn with_expected_version(mut self, version: impl Into<String>) -> Self {
        self.expected_version = Some(version.into());
        self
    }

    pub fn with_allow_version_handoff(mut self, allow: bool) -> Self {
        self.allow_version_handoff = allow;
        self
    }

    pub fn with_host_handler(mut self, handler: Arc<dyn ReverseHostHandler>) -> Self {
        self.host_handler = Some(handler);
        self
    }

    /// Sets the `externalCapabilities` list declared during `core.initialize`.
    pub fn with_external_capabilities(
        mut self,
        capabilities: Vec<ExternalCapabilityManifest>,
    ) -> Self {
        self.external_capabilities = capabilities;
        self
    }

    /// Installs a [`DefaultReverseHostHandler`] and automatically aligns
    /// `external_capabilities` with the exact capabilities registered on it.
    pub fn with_reverse_host(mut self, handler: DefaultReverseHostHandler) -> Self {
        self.external_capabilities = handler.external_capabilities();
        self.host_handler = Some(Arc::new(handler));
        self
    }

    pub fn with_request_timeout(mut self, timeout: Duration) -> Self {
        self.request_timeout = timeout;
        self
    }

    /// Configures the background idle `core.ping` heartbeat interval (`None` disables it).
    pub fn with_heartbeat_interval(mut self, interval: Option<Duration>) -> Self {
        self.heartbeat_interval = interval;
        self
    }

    /// Configures the bounded outbound write enqueue timeout before returning
    /// [`LocalCoreError::Backpressure`].
    pub fn with_write_enqueue_timeout(mut self, timeout: Duration) -> Self {
        self.write_enqueue_timeout = timeout;
        self
    }

    pub fn with_max_reconnect_attempts(mut self, attempts: u32) -> Self {
        self.max_reconnect_attempts = attempts;
        self
    }

    pub fn with_event_channel_capacity(mut self, capacity: usize) -> Self {
        self.event_channel_capacity = capacity.max(1);
        self
    }
}

/// Prefix-filtered wrapper around `broadcast::Receiver<LocalCoreEvent>` that translates
/// `RecvError::Lagged(n)` into [`LocalCoreEvent::ResyncRequired`] instead of silently
/// dropping events.
pub struct FilteredEventReceiver {
    rx: broadcast::Receiver<LocalCoreEvent>,
    prefixes: Vec<String>,
    include_state_changes: bool,
}

impl FilteredEventReceiver {
    /// Controls whether [`LocalCoreEvent::StateChanged`] events are yielded alongside
    /// matching notifications (defaults to `true`).
    pub fn with_state_changes(mut self, include: bool) -> Self {
        self.include_state_changes = include;
        self
    }

    fn matches(&self, event: &LocalCoreEvent) -> bool {
        match event {
            LocalCoreEvent::ResyncRequired { .. } => true,
            LocalCoreEvent::StateChanged(_) => self.include_state_changes,
            LocalCoreEvent::Notification { method, .. } => {
                self.prefixes.is_empty()
                    || self
                        .prefixes
                        .iter()
                        .any(|prefix| method.starts_with(prefix.as_str()))
            }
        }
    }

    /// Awaits the next event matching the configured method prefixes.
    /// Converts `broadcast::error::RecvError::Lagged(lagged)` into
    /// `Ok(LocalCoreEvent::ResyncRequired { lagged })`.
    pub async fn recv(&mut self) -> Result<LocalCoreEvent, broadcast::error::RecvError> {
        loop {
            match self.rx.recv().await {
                Ok(event) => {
                    if self.matches(&event) {
                        return Ok(event);
                    }
                }
                Err(broadcast::error::RecvError::Lagged(lagged)) => {
                    return Ok(LocalCoreEvent::ResyncRequired { lagged });
                }
                Err(broadcast::error::RecvError::Closed) => {
                    return Err(broadcast::error::RecvError::Closed);
                }
            }
        }
    }

    /// Non-blocking poll for the next matching event.
    /// Converts `broadcast::error::TryRecvError::Lagged(lagged)` into
    /// `Ok(LocalCoreEvent::ResyncRequired { lagged })`.
    pub fn try_recv(&mut self) -> Result<LocalCoreEvent, broadcast::error::TryRecvError> {
        loop {
            match self.rx.try_recv() {
                Ok(event) => {
                    if self.matches(&event) {
                        return Ok(event);
                    }
                }
                Err(broadcast::error::TryRecvError::Lagged(lagged)) => {
                    return Ok(LocalCoreEvent::ResyncRequired { lagged });
                }
                Err(
                    err @ (broadcast::error::TryRecvError::Empty
                    | broadcast::error::TryRecvError::Closed),
                ) => return Err(err),
            }
        }
    }
}

type PendingMap = HashMap<u64, (bool, oneshot::Sender<Result<Value, LocalCoreError>>)>;
type ReverseCancelMap = HashMap<String, CancellationToken>;

#[derive(Clone)]
struct ActiveConnection {
    generation: u64,
    writer: FrameWriter,
    conn_cancel: CancellationToken,
    pending: Arc<Mutex<PendingMap>>,
    reverse_cancels: Arc<Mutex<ReverseCancelMap>>,
}

struct SessionState {
    state: ConnectionState,
    generation: u64,
    active: Option<ActiveConnection>,
    initialize_result: Option<InitializeResult>,
    daemon_descriptor: Option<DaemonDescriptor>,
    stdio_child: Option<Arc<tokio::sync::Mutex<Option<tokio::process::Child>>>>,
    allow_auto_reconnect: bool,
    verified_bundle: Option<VerifiedBundleRecord>,
}

struct ClientInner {
    instance: u64,
    config: LocalCoreClientConfig,
    host_handler: Arc<dyn ReverseHostHandler>,
    events_tx: broadcast::Sender<LocalCoreEvent>,
    next_req_id: AtomicU64,
    started_at: Instant,
    last_activity_ms: AtomicU64,
    lifecycle_cancel: CancellationToken,
    shutting_down: AtomicBool,
    health_probe_in_flight: AtomicBool,
    session: Mutex<SessionState>,
    reconnect_lock: tokio::sync::Mutex<()>,
}

struct ProbeInFlightGuard<'a>(&'a AtomicBool);

impl Drop for ProbeInFlightGuard<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

fn elapsed_ms_since_start(inner: &ClientInner) -> u64 {
    u64::try_from(inner.started_at.elapsed().as_millis()).unwrap_or(u64::MAX)
}

fn record_activity(inner: &ClientInner) {
    inner
        .last_activity_ms
        .store(elapsed_ms_since_start(inner), Ordering::Relaxed);
}

fn idle_duration(inner: &ClientInner) -> Duration {
    let now_ms = elapsed_ms_since_start(inner);
    let last_ms = inner.last_activity_ms.load(Ordering::Relaxed);
    Duration::from_millis(now_ms.saturating_sub(last_ms))
}

fn map_write_error(method: &str, err: io::Error) -> LocalCoreError {
    if err.kind() == io::ErrorKind::WouldBlock {
        LocalCoreError::Backpressure {
            method: method.to_owned(),
            reason: err.to_string(),
        }
    } else {
        LocalCoreError::Disconnected {
            reason: format!("failed writing RPC '{method}': {err}"),
        }
    }
}

/// Drops only when the final clone of [`LocalCoreClient`] is dropped, cancelling
/// background reader/writer/reconnect tasks without blocking or killing shared daemons.
struct ClientLifetimeGuard {
    cancel: CancellationToken,
}

impl Drop for ClientLifetimeGuard {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

/// Guard that removes a request entry from `pending` if the caller's future is dropped.
struct PendingSlotGuard {
    pending: Arc<Mutex<PendingMap>>,
    id: u64,
    armed: bool,
}

impl PendingSlotGuard {
    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for PendingSlotGuard {
    fn drop(&mut self) {
        if self.armed
            && let Ok(mut map) = self.pending.lock()
        {
            map.remove(&self.id);
        }
    }
}

/// Full-duplex, concurrently multiplexed local client for Peer Core (`peer-native`).
///
/// Cloning `LocalCoreClient` is cheap (`Arc`-backed) and shares one underlying
/// bidirectional connection, event broadcast channel, and lifecycle manager.
#[derive(Clone)]
pub struct LocalCoreClient {
    inner: Arc<ClientInner>,
    _lifetime: Arc<ClientLifetimeGuard>,
}

impl fmt::Debug for LocalCoreClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LocalCoreClient")
            .field("state", &self.state())
            .field("transport", &self.inner.config.transport)
            .finish()
    }
}

#[derive(Copy, Clone)]
enum ShutdownScope {
    Disconnect { if_last: bool },
    IfIdle,
    Daemon,
}

impl LocalCoreClient {
    /// Connects to Peer Core according to `config`:
    /// - In [`TransportMode::Daemon`], discovers `<data_home>/core-daemon.json`,
    ///   performs version/writer-floor validation (with graceful `retire_daemon`
    ///   handoff when allowed), auto-spawns `peer-native core --daemon` when needed,
    ///   and completes `core.initialize` (with automatic macOS P01 bundle binding).
    /// - In [`TransportMode::Stdio`], spawns `peer-native core --stdio` and completes
    ///   `core.initialize`.
    pub async fn connect(config: LocalCoreClientConfig) -> Result<Self, LocalCoreError> {
        start_phase::enter(start_phase::StartPhase::Signature);
        let (bundle, verified_bundle) = resolve_bundle_async(&config).await?;
        #[cfg(feature = "local-acceptance")]
        let established = lifecycle::connect_acceptance(&config, bundle.as_ref()).await?;
        #[cfg(not(feature = "local-acceptance"))]
        let established = match config.transport {
            TransportMode::Daemon => {
                lifecycle::connect_or_spawn_daemon(&config, bundle.as_ref()).await?
            }
            TransportMode::Stdio => {
                lifecycle::spawn_stdio_and_initialize(&config, bundle.as_ref()).await?
            }
        };
        let allow_reconnect = !cfg!(feature = "local-acceptance")
            && config.transport == TransportMode::Daemon && config.max_reconnect_attempts > 0;
        Ok(Self::from_established(
            config,
            established,
            allow_reconnect,
            verified_bundle,
        ))
    }

    /// Connects over an arbitrary bidirectional byte stream (`AsyncRead + AsyncWrite`),
    /// performing `core.initialize` and launching the full-duplex multiplexing loop.
    pub async fn connect_io<R, W>(
        reader: R,
        writer: W,
        config: LocalCoreClientConfig,
    ) -> Result<Self, LocalCoreError>
    where
        R: AsyncRead + Unpin + Send + 'static,
        W: AsyncWrite + Unpin + Send + 'static,
    {
        let writer_handle = FrameWriterHandle::spawn(writer);
        Self::connect_io_with_writer_handle(reader, writer_handle, config).await
    }

    #[cfg(test)]
    pub(crate) async fn connect_io_with_writer_limits<R, W>(
        reader: R,
        writer: W,
        config: LocalCoreClientConfig,
        normal_capacity: usize,
        priority_capacity: usize,
        normal_byte_budget: usize,
        priority_byte_budget: usize,
    ) -> Result<Self, LocalCoreError>
    where
        R: AsyncRead + Unpin + Send + 'static,
        W: AsyncWrite + Unpin + Send + 'static,
    {
        let writer_handle = FrameWriterHandle::spawn_with_limits(
            writer,
            normal_capacity,
            priority_capacity,
            normal_byte_budget,
            priority_byte_budget,
        );
        Self::connect_io_with_writer_handle(reader, writer_handle, config).await
    }

    async fn connect_io_with_writer_handle<R>(
        reader: R,
        writer_handle: FrameWriterHandle,
        config: LocalCoreClientConfig,
    ) -> Result<Self, LocalCoreError>
    where
        R: AsyncRead + Unpin + Send + 'static,
    {
        let bundle = config.explicit_bundle.clone();
        let verified_bundle = bundle.as_ref().and_then(|identity| {
            compute_bundle_fingerprint(identity)
                .ok()
                .map(|fingerprint| VerifiedBundleRecord {
                    identity: identity.clone(),
                    host_cdhash: None,
                    helper_cdhash: None,
                    fingerprint,
                })
        });
        let handshake = lifecycle::handshake_initialize(
            Box::pin(reader),
            writer_handle,
            &config,
            None,
            bundle,
            config.request_timeout,
        )
        .await?;
        let established = lifecycle::EstablishedTransport {
            reader: handshake.reader,
            writer_handle: handshake.writer_handle,
            descriptor: None,
            initialize_result: handshake.initialize_result,
            stdio_child: None,
            buffered_frames: handshake.buffered_frames,
        };
        Ok(Self::from_established(
            config,
            established,
            false,
            verified_bundle,
        ))
    }

    fn from_established(
        config: LocalCoreClientConfig,
        established: lifecycle::EstablishedTransport,
        allow_auto_reconnect: bool,
        verified_bundle: Option<VerifiedBundleRecord>,
    ) -> Self {
        let capacity = config.event_channel_capacity.max(1);
        let (events_tx, _) = broadcast::channel(capacity);
        let host_handler = config
            .host_handler
            .clone()
            .unwrap_or_else(|| Arc::new(DefaultReverseHostHandler::new()));
        let lifecycle_cancel = CancellationToken::new();

        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        let inner = Arc::new(ClientInner {
            instance: NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
            config,
            host_handler,
            events_tx,
            next_req_id: AtomicU64::new(1),
            started_at: Instant::now(),
            last_activity_ms: AtomicU64::new(0),
            lifecycle_cancel: lifecycle_cancel.clone(),
            shutting_down: AtomicBool::new(false),
            health_probe_in_flight: AtomicBool::new(false),
            session: Mutex::new(SessionState {
                state: ConnectionState::Connecting,
                generation: 0,
                active: None,
                initialize_result: None,
                daemon_descriptor: None,
                stdio_child: None,
                allow_auto_reconnect,
                verified_bundle,
            }),
            reconnect_lock: tokio::sync::Mutex::new(()),
        });

        install_established_connection(&inner, established);

        Self {
            inner,
            _lifetime: Arc::new(ClientLifetimeGuard {
                cancel: lifecycle_cancel,
            }),
        }
    }

    /// Sends a JSON-RPC 2.0 request using `config.request_timeout`.
    pub async fn request(&self, method: &str, params: Value) -> Result<Value, LocalCoreError> {
        self.request_with_timeout(method, params, self.inner.config.request_timeout)
            .await
    }

    /// Sends a JSON-RPC 2.0 request with an explicit timeout.
    pub async fn request_with_timeout(
        &self,
        method: &str,
        params: Value,
        timeout: Duration,
    ) -> Result<Value, LocalCoreError> {
        let cancel = CancellationToken::new();
        self.request_cancellable_with_timeout(method, params, timeout, cancel)
            .await
    }

    /// Sends a JSON-RPC 2.0 request that can be cancelled via `cancel`.
    ///
    /// When `cancel` fires, the client immediately removes the pending waiter,
    /// emits `{"jsonrpc":"2.0","method":"$/cancelRequest","params":{"id": req_id}}`,
    /// and returns `Err(LocalCoreError::Cancelled)` without disrupting concurrent requests.
    pub async fn request_cancellable(
        &self,
        method: &str,
        params: Value,
        cancel: CancellationToken,
    ) -> Result<Value, LocalCoreError> {
        self.request_cancellable_with_timeout(
            method,
            params,
            self.inner.config.request_timeout,
            cancel,
        )
        .await
    }

    /// Sends a JSON-RPC 2.0 request with both an explicit timeout and a [`CancellationToken`].
    pub async fn request_cancellable_with_timeout(
        &self,
        method: &str,
        params: Value,
        timeout: Duration,
        cancel: CancellationToken,
    ) -> Result<Value, LocalCoreError> {
        if cancel.is_cancelled() {
            return Err(LocalCoreError::Cancelled);
        }
        let conn = active_connection(&self.inner)?;
        let should_probe_on_timeout = self.inner.config.transport == TransportMode::Daemon
            && !matches!(method, "core.ping" | "core.initialize" | "core.shutdown"
                | peer_contract::registry::READ_DELIVERY_RECEIPT)
            && !peer_protocol::delivery_receipt::followup_method(method);
        send_request_on_connection(
            &self.inner,
            &conn,
            method,
            params,
            timeout,
            cancel,
            should_probe_on_timeout,
        )
        .await
    }

    /// Sends a JSON-RPC 2.0 notification (no response expected).
    pub async fn notify(&self, method: &str, params: Value) -> Result<(), LocalCoreError> {
        let conn = active_connection(&self.inner)?;
        let payload = json!({
            "jsonrpc": "2.0",
            "method": method,
            "params": params,
        });
        if peer_protocol::delivery_receipt::legacy_write(method)
            || peer_protocol::delivery_receipt::desktop_input(method, &payload["params"])
            || peer_protocol::directory::handles(method)
            || peer_protocol::delivery_receipt::followup_method(method)
            || method == peer_contract::registry::READ_DELIVERY_RECEIPT
        {
            return Err(LocalCoreError::Protocol {
                message: "This method requires a negotiated request".into(),
            });
        }
        let priority = write_priority_for_method(method);
        conn.writer
            .send_value_with_priority(
                &payload,
                priority,
                Some(self.inner.config.write_enqueue_timeout),
            )
            .await
            .map_err(|err| map_write_error(method, err))?;
        record_activity(&self.inner);
        Ok(())
    }

    /// Immediately probes connection health via high-priority `core.ping` (for example on OS
    /// sleep/wake notification). If the active connection is dead or unresponsive, cancels it
    /// so background auto-reconnect (when enabled) starts immediately.
    pub async fn probe_now(&self) -> Result<(), LocalCoreError> {
        if self.inner.shutting_down.load(Ordering::SeqCst)
            || self.inner.lifecycle_cancel.is_cancelled()
        {
            return Err(LocalCoreError::Shutdown);
        }
        let conn = match active_connection(&self.inner) {
            Ok(conn) => conn,
            Err(err) => {
                let should_reconnect = self
                    .inner
                    .session
                    .lock()
                    .ok()
                    .is_some_and(|s| s.allow_auto_reconnect && s.active.is_none());
                if should_reconnect {
                    tokio::spawn(run_reconnect_loop(
                        Arc::clone(&self.inner),
                        "wake health probe found disconnected session".to_owned(),
                    ));
                }
                return Err(err);
            }
        };

        let _in_flight = if self
            .inner
            .health_probe_in_flight
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_ok()
        {
            Some(ProbeInFlightGuard(&self.inner.health_probe_in_flight))
        } else {
            None
        };

        let probe_res = send_request_on_connection(
            &self.inner,
            &conn,
            "core.ping",
            json!({ "probeHost": false }),
            self.inner.config.health_probe_timeout,
            conn.conn_cancel.clone(),
            false,
        )
        .await;

        match probe_res {
            Ok(_) => {
                record_activity(&self.inner);
                Ok(())
            }
            Err(err) => {
                if !self.inner.shutting_down.load(Ordering::SeqCst) {
                    let still_current = self
                        .inner
                        .session
                        .lock()
                        .ok()
                        .and_then(|s| s.active.as_ref().map(|a| a.generation == conn.generation))
                        .unwrap_or(false);
                    if still_current {
                        conn.conn_cancel.cancel();
                    }
                }
                Err(err)
            }
        }
    }

    /// Calls `core.rebindBundle` with a verified macOS P01 [`BundleIdentity`]
    /// (for example after `.app` relocation or rename) and verifies the returned `boundCdhash`.
    pub async fn rebind_bundle(&self, bundle: BundleIdentity) -> Result<Value, LocalCoreError> {
        let expected_cdhash = bundle.native_cdhash.clone();
        let params = serde_json::to_value(&bundle).map_err(|err| LocalCoreError::Protocol {
            message: format!("failed to serialize BundleIdentity: {err}"),
        })?;
        let reply = self
            .request("core.rebindBundle", params)
            .await
            .map_err(|err| match err {
                LocalCoreError::Rpc(rpc) => LocalCoreError::BundleBindingInvalid {
                    message: rpc.message,
                },
                other => other,
            })?;
        let bound = reply.get("boundCdhash").and_then(Value::as_str);
        if bound != Some(expected_cdhash.as_str()) {
            return Err(LocalCoreError::BundleBindingInvalid {
                message: format!(
                    "core.rebindBundle returned mismatched boundCdhash (expected '{expected_cdhash}', got {bound:?})"
                ),
            });
        }
        Ok(reply)
    }

    /// Verifies the cached macOS `.app` bundle `(dev, ino, ctime_ns)` fingerprint in O(1) `lstat`.
    /// If runtime relocation or rename is detected, re-verifies bundle signatures & CDHashes
    /// and invokes `core.rebindBundle`, failing closed on any verification or CDHash mismatch.
    pub async fn verify_or_rebind_bundle(&self) -> Result<BundleRebindOutcome, LocalCoreError> {
        let team_ou = self.inner.config.macos_team_ou.clone();
        let expected_version = self.inner.config.expected_version.clone();
        self.verify_or_rebind_bundle_with(move || {
            collect_current_bundle_verified(&team_ou, expected_version.as_deref())
        })
        .await
    }

    /// Runtime bundle relocation check with an injectable verification closure (used by
    /// [`Self::verify_or_rebind_bundle`] and deterministic unit tests).
    pub async fn verify_or_rebind_bundle_with<F>(
        &self,
        resolver: F,
    ) -> Result<BundleRebindOutcome, LocalCoreError>
    where
        F: FnOnce() -> Result<Option<VerifiedBundleRecord>, LocalCoreError> + Send + 'static,
    {
        let cached = self
            .inner
            .session
            .lock()
            .map_err(|_| LocalCoreError::Protocol {
                message: "session state lock poisoned".to_owned(),
            })?
            .verified_bundle
            .clone();

        if let Some(ref record) = cached
            && let Ok(live_fp) = compute_bundle_fingerprint(&record.identity)
            && live_fp == record.fingerprint
        {
            return Ok(BundleRebindOutcome::Unchanged {
                executable: record.identity.executable.clone(),
            });
        }

        if cached.is_none()
            && !self.inner.config.auto_collect_macos_bundle
            && self.inner.config.explicit_bundle.is_none()
        {
            return Ok(BundleRebindOutcome::NotBundled);
        }

        let resolved = tokio::task::spawn_blocking(resolver)
            .await
            .map_err(|err| LocalCoreError::BundleBindingInvalid {
                message: format!("bundle verification worker failed: {err}"),
            })??;

        let Some(next) = resolved else {
            return if cached.is_some() {
                Err(LocalCoreError::BundleBindingInvalid {
                    message: "previously verified macOS bundle is no longer resolvable".to_owned(),
                })
            } else {
                Ok(BundleRebindOutcome::NotBundled)
            };
        };

        if let Some(ref prev) = cached {
            if prev.identity.native_cdhash != next.identity.native_cdhash {
                return Err(LocalCoreError::BundleBindingInvalid {
                    message: "peer-native CDHash changed after bundle relocation".to_owned(),
                });
            }
            if prev.host_cdhash.is_some() && prev.host_cdhash != next.host_cdhash {
                return Err(LocalCoreError::BundleBindingInvalid {
                    message: "host executable CDHash changed after bundle relocation".to_owned(),
                });
            }
            if prev.helper_cdhash.is_some() && prev.helper_cdhash != next.helper_cdhash {
                return Err(LocalCoreError::BundleBindingInvalid {
                    message: "peer-credential-helper CDHash changed after bundle relocation"
                        .to_owned(),
                });
            }
        }

        let previous_executable = cached
            .as_ref()
            .map(|prev| prev.identity.executable.clone())
            .unwrap_or_else(|| next.identity.executable.clone());

        self.rebind_bundle(next.identity.clone()).await?;

        if let Ok(mut session) = self.inner.session.lock() {
            session.verified_bundle = Some(next.clone());
        }

        Ok(BundleRebindOutcome::Rebound {
            previous_executable,
            identity: next.identity,
        })
    }

    #[cfg(test)]
    pub(crate) fn seed_verified_bundle(&self, record: VerifiedBundleRecord) {
        if let Ok(mut session) = self.inner.session.lock() {
            session.verified_bundle = Some(record);
        }
    }

    /// Subscribes to the broadcast channel of real-time notifications and connection state changes.
    pub fn subscribe(&self) -> broadcast::Receiver<LocalCoreEvent> {
        self.inner.events_tx.subscribe()
    }

    /// Subscribes to all notifications, connection state changes, and explicit
    /// [`LocalCoreEvent::ResyncRequired`] signals on broadcast lag.
    pub fn subscribe_events(&self) -> FilteredEventReceiver {
        self.subscribe_prefixes(Vec::new())
    }

    /// Subscribes to notifications whose method starts with any prefix in `prefixes`
    /// (plus state changes and [`LocalCoreEvent::ResyncRequired`] lag signals).
    pub fn subscribe_prefixes(&self, prefixes: Vec<String>) -> FilteredEventReceiver {
        FilteredEventReceiver {
            rx: self.inner.events_tx.subscribe(),
            prefixes,
            include_state_changes: true,
        }
    }

    /// Returns the current [`ConnectionState`].
    pub fn instance(&self) -> u64 {
        self.inner.instance
    }
    pub fn state(&self) -> ConnectionState {
        self.inner
            .session
            .lock()
            .map(|s| s.state.clone())
            .unwrap_or(ConnectionState::Disconnected {
                reason: "session state lock poisoned".to_owned(),
            })
    }

    /// Returns the most recent `core.initialize` result if connected or previously initialized.
    pub fn initialize_result(&self) -> Option<InitializeResult> {
        self.inner
            .session
            .lock()
            .ok()
            .and_then(|s| s.initialize_result.clone())
    }

    /// Returns the active [`DaemonDescriptor`] when connected in [`TransportMode::Daemon`].
    pub fn daemon_descriptor(&self) -> Option<DaemonDescriptor> {
        self.inner
            .session
            .lock()
            .ok()
            .and_then(|s| s.daemon_descriptor.clone())
    }

    /// Gracefully shuts down this client connection.
    ///
    /// - In [`TransportMode::Daemon`], sends `core.shutdown({ "shutdownIfLast": shutdown_if_last })`
    ///   and, if Peer Core reports `daemonShutdown == true`, waits up to `shutdown_timeout`
    ///   for the daemon process to exit cleanly.
    /// - In [`TransportMode::Stdio`], sends `core.shutdown({})`, closes stdin, and reaps
    ///   the child process so no zombie remains.
    pub async fn shutdown(&self, shutdown_if_last: bool) -> Result<(), LocalCoreError> {
        self.shutdown_internal(ShutdownScope::Disconnect {
            if_last: shutdown_if_last,
        })
        .await
    }
    /// Earlier servers ignore this flag and disconnect only.
    pub async fn shutdown_if_idle(&self) -> Result<(), LocalCoreError> {
        self.shutdown_internal(ShutdownScope::IfIdle).await
    }

    /// Gracefully shuts down the entire shared daemon via
    /// `core.shutdown({ "shutdownDaemon": true })` and waits for process exit.
    pub async fn shutdown_daemon(&self) -> Result<(), LocalCoreError> {
        self.shutdown_internal(ShutdownScope::Daemon).await
    }

    async fn shutdown_internal(&self, scope: ShutdownScope) -> Result<(), LocalCoreError> {
        self.inner.shutting_down.store(true, Ordering::SeqCst);

        let (active_conn, descriptor, stdio_child) = match self.inner.session.lock() {
            Ok(session) => (
                session.active.clone(),
                session.daemon_descriptor.clone(),
                session.stdio_child.clone(),
            ),
            Err(_) => (None, None, None),
        };

        let mut daemon_will_stop = matches!(scope, ShutdownScope::Daemon);
        if let Some(conn) = active_conn {
            let params = match self.inner.config.transport {
                TransportMode::Daemon => match scope {
                    ShutdownScope::IfIdle => json!({"shutdownIfIdle":true}),
                    ShutdownScope::Daemon => json!({"shutdownDaemon":true}),
                    ShutdownScope::Disconnect { if_last } => json!({"shutdownIfLast":if_last}),
                },
                TransportMode::Stdio => json!({}),
            };
            let reply = send_request_on_connection(
                &self.inner,
                &conn,
                "core.shutdown",
                params,
                self.inner.config.shutdown_timeout,
                CancellationToken::new(),
                false,
            )
            .await;
            if let Ok(val) = reply
                && val.get("daemonShutdown").and_then(Value::as_bool) == Some(true)
            {
                daemon_will_stop = true;
            }
            conn.conn_cancel.cancel();
        }

        self.inner.lifecycle_cancel.cancel();

        if let Ok(mut session) = self.inner.session.lock() {
            if let Some(conn) = session.active.take() {
                conn.conn_cancel.cancel();
                fail_all_pending(&conn.pending, LocalCoreError::Shutdown);
                cancel_all_reverse(&conn.reverse_cancels);
            }
            session.state = ConnectionState::Shutdown;
        }
        let _ = self
            .inner
            .events_tx
            .send(LocalCoreEvent::StateChanged(ConnectionState::Shutdown));

        if let Some(child_slot) = stdio_child {
            let mut guard = child_slot.lock().await;
            if let Some(mut child) = guard.take() {
                let wait_res =
                    tokio::time::timeout(self.inner.config.shutdown_timeout, child.wait()).await;
                if wait_res.is_err() {
                    let _ = child.start_kill();
                    let _ = tokio::time::timeout(Duration::from_secs(2), child.wait()).await;
                }
            }
        } else if daemon_will_stop && let Some(desc) = descriptor {
            let _ = lifecycle::wait_for_daemon_exit(
                &self.inner.config.data_home,
                &desc,
                self.inner.config.shutdown_timeout,
            )
            .await;
        }

        Ok(())
    }
}

async fn resolve_bundle_async(
    config: &LocalCoreClientConfig,
) -> Result<(Option<BundleIdentity>, Option<VerifiedBundleRecord>), LocalCoreError> {
    let config = config.clone();
    crate::verification::bounded(move || resolve_effective_bundle_record(&config))
        .await
        .map_err(|_| {
            p01_bundle::log_binding_invalid("Bundle verification timed out or failed");
            LocalCoreError::BundleBindingInvalid {
                message: "Bundle verification timed out or failed".into(),
            }
        })?
}
fn resolve_effective_bundle_record(
    config: &LocalCoreClientConfig,
) -> Result<(Option<BundleIdentity>, Option<VerifiedBundleRecord>), LocalCoreError> {
    if let Some(explicit) = &config.explicit_bundle {
        let verified = compute_bundle_fingerprint(explicit)
            .ok()
            .map(|fingerprint| VerifiedBundleRecord {
                identity: explicit.clone(),
                host_cdhash: None,
                helper_cdhash: None,
                fingerprint,
            });
        return Ok((Some(explicit.clone()), verified));
    }
    if config.auto_collect_macos_bundle {
        let verified = collect_current_bundle_verified(
            &config.macos_team_ou,
            config.expected_version.as_deref(),
        )?;
        let identity = verified.as_ref().map(|r| r.identity.clone());
        return Ok((identity, verified));
    }
    Ok((None, None))
}

fn active_connection(inner: &ClientInner) -> Result<ActiveConnection, LocalCoreError> {
    if inner.shutting_down.load(Ordering::SeqCst) || inner.lifecycle_cancel.is_cancelled() {
        return Err(LocalCoreError::Shutdown);
    }
    let guard = inner.session.lock().map_err(|_| LocalCoreError::Protocol {
        message: "session state lock poisoned".to_owned(),
    })?;
    if let Some(conn) = guard.active.clone() {
        return Ok(conn);
    }
    match &guard.state {
        ConnectionState::Shutdown => Err(LocalCoreError::Shutdown),
        ConnectionState::Disconnected { reason } => Err(LocalCoreError::Disconnected {
            reason: reason.clone(),
        }),
        ConnectionState::Reconnecting { attempt } => Err(LocalCoreError::Disconnected {
            reason: format!("reconnecting to Peer Core (attempt {attempt})"),
        }),
        ConnectionState::Connecting => Err(LocalCoreError::Disconnected {
            reason: "connection is initializing".to_owned(),
        }),
        ConnectionState::Connected { .. } => Err(LocalCoreError::Disconnected {
            reason: "active connection unavailable".to_owned(),
        }),
    }
}

fn install_established_connection(
    inner: &Arc<ClientInner>,
    established: lifecycle::EstablishedTransport,
) {
    let lifecycle::EstablishedTransport {
        reader,
        writer_handle,
        descriptor,
        initialize_result,
        stdio_child,
        buffered_frames,
    } = established;

    let writer = writer_handle.writer();
    let conn_cancel = inner.lifecycle_cancel.child_token();
    let pending: Arc<Mutex<PendingMap>> = Arc::new(Mutex::new(HashMap::new()));
    let reverse_cancels: Arc<Mutex<ReverseCancelMap>> = Arc::new(Mutex::new(HashMap::new()));

    let (generation, connected_state) = {
        let Ok(mut session) = inner.session.lock() else {
            return;
        };
        session.generation = session.generation.saturating_add(1);
        let gen_id = session.generation;
        let connected_state = ConnectionState::Connected {
            generation: gen_id,
            pid: initialize_result.pid,
            server_version: initialize_result.server.version.clone(),
            transport: inner.config.transport,
            endpoint: descriptor.as_ref().map(|d| d.endpoint.clone()),
        };
        if let Some(old) = session.active.take() {
            old.conn_cancel.cancel();
            fail_all_pending(
                &old.pending,
                LocalCoreError::Disconnected {
                    reason: "connection replaced".to_owned(),
                },
            );
            cancel_all_reverse(&old.reverse_cancels);
        }
        session.active = Some(ActiveConnection {
            generation: gen_id,
            writer: writer.clone(),
            conn_cancel: conn_cancel.clone(),
            pending: Arc::clone(&pending),
            reverse_cancels: Arc::clone(&reverse_cancels),
        });
        session.initialize_result = Some(initialize_result);
        session.daemon_descriptor = descriptor;
        session.stdio_child =
            stdio_child.map(|child| Arc::new(tokio::sync::Mutex::new(Some(child))));
        session.state = connected_state.clone();
        (gen_id, connected_state)
    };

    record_activity(inner);

    let _ = inner
        .events_tx
        .send(LocalCoreEvent::StateChanged(connected_state));

    let reader_inner = Arc::clone(inner);
    let active_conn = ActiveConnection {
        generation,
        writer,
        conn_cancel,
        pending,
        reverse_cancels,
    };

    if let Some(interval) = inner.config.heartbeat_interval
        && !interval.is_zero()
    {
        tokio::spawn(run_heartbeat_loop(
            Arc::clone(inner),
            active_conn.clone(),
            interval,
        ));
    }

    tokio::spawn(run_reader_loop(
        reader_inner,
        active_conn,
        reader,
        writer_handle,
        buffered_frames,
    ));
}

async fn run_heartbeat_loop(inner: Arc<ClientInner>, conn: ActiveConnection, interval: Duration) {
    loop {
        tokio::select! {
            biased;
            _ = conn.conn_cancel.cancelled() => return,
            _ = inner.lifecycle_cancel.cancelled() => return,
            _ = tokio::time::sleep(interval) => {}
        }
        if inner.shutting_down.load(Ordering::SeqCst)
            || conn.conn_cancel.is_cancelled()
            || inner.lifecycle_cancel.is_cancelled()
        {
            return;
        }
        if idle_duration(&inner) < interval {
            continue;
        }
        trigger_background_health_probe(Arc::clone(&inner), conn.clone());
    }
}

async fn send_request_on_connection(
    inner: &Arc<ClientInner>,
    conn: &ActiveConnection,
    method: &str,
    params: Value,
    timeout: Duration,
    cancel: CancellationToken,
    probe_health_on_timeout: bool,
) -> Result<Value, LocalCoreError> {
    let read_until = matches!(
        method,
        peer_contract::registry::PROJECT_BOT_LIST
            | "project.bot.get"
            | peer_contract::registry::PROJECT_ACCESS_READ
            | peer_contract::registry::READ_DELIVERY_RECEIPT
            | peer_contract::delivery_receipt::MATTER_FOLLOWUP_READ
            | peer_contract::delivery_receipt::STANDALONE_FOLLOWUP_READ
            | peer_contract::delivery_receipt::FOLLOWUP_PLAN
            | peer_contract::delivery_receipt::QUEUE_CHANGE_READ
            | peer_contract::delivery_receipt::READ_MATTER_CONTINUATION
    )
    .then(|| tokio::time::Instant::now().checked_add(timeout))
    .flatten();
    let timed_out = || LocalCoreError::Timeout {
        method: method.to_owned(),
        timeout,
    };
    if read_until.is_some_and(|d| tokio::time::Instant::now() >= d) {
        return Err(timed_out());
    }
    if peer_protocol::delivery_receipt::legacy_write(method) {
        return Err(LocalCoreError::Protocol { message: "UPGRADE_REQUIRED".into() });
    }
    if method == "core.rebindBundle"
        && let Ok(mut s) = inner.session.lock()
        && s.active.as_ref().is_some_and(|active| active.generation == conn.generation)
        && let Some(init) = s.initialize_result.as_mut()
    {
        init.capabilities.domains.retain(|domain| {
            !peer_protocol::delivery_receipt::followup_method(domain)
                && domain != peer_contract::delivery_receipt::SCOPED_INPUT
                && domain != peer_contract::delivery_receipt::ADMISSION_QUERY
        });
    }
    let receipt = method == peer_contract::registry::READ_DELIVERY_RECEIPT;
    let negotiated = |domain: &str| inner.session.lock().ok().is_some_and(|s| {
        s.active.as_ref().is_some_and(|active| active.generation == conn.generation)
            && s.initialize_result.as_ref().is_some_and(|i| i.capabilities.domains.iter()
                .any(|d| d == domain))
    });
    let followup = peer_protocol::delivery_receipt::followup_method(method);
    let read_domain = if followup {
        peer_protocol::delivery_receipt::required_followup_read(method, &params, inner.instance, conn.generation)
    } else { None };
    let selected = || {
        cfg!(any(feature = "local-acceptance", feature = "local-daily"))
            && inner.config.client_name == "peer-desktop"
            && negotiated(peer_contract::delivery_receipt::SCOPED_INPUT)
            && negotiated(peer_contract::delivery_receipt::ADMISSION_QUERY)
            && read_domain.is_some_and(negotiated)
            && negotiated(method)
    };
    if followup && !selected() {
        return Err(LocalCoreError::Protocol { message: "UPGRADE_REQUIRED".into() });
    }
    let input = peer_protocol::delivery_receipt::desktop_input(method, &params);
    if input && (!negotiated(peer_contract::delivery_receipt::SCOPED_INPUT)
        || !negotiated(peer_contract::delivery_receipt::ADMISSION_QUERY)
        || !peer_protocol::delivery_receipt::valid_input(&params))
    {
        return Err(LocalCoreError::Protocol { message: "UPGRADE_REQUIRED".into() });
    }
    if receipt && (!negotiated(peer_contract::delivery_receipt::ADMISSION_QUERY)
        || peer_protocol::delivery_receipt::request(&params).is_none()) {
        return Err(LocalCoreError::Protocol { message: "Receipt lookup unavailable".into() });
    }
    let directory = peer_protocol::directory::handles(method);
    let strict = receipt || directory || followup;
    if directory && !peer_protocol::directory::request(method, &params) {
        return Err(LocalCoreError::Protocol {
            message: "Invalid directory request".into(),
        });
    }
    let req_id = inner.next_req_id.fetch_add(1, Ordering::Relaxed);
    let payload = json!({
        "jsonrpc": "2.0",
        "id": req_id,
        "method": method,
        "params": params,
    });
    if strict
        && !serde_json::to_vec(&payload)
            .is_ok_and(|bytes| {
                if directory {
                    peer_protocol::directory::frame(&bytes, false)
                } else {
                    peer_protocol::delivery_receipt::request_frame(method, &bytes)
                }
            })
    {
        return Err(LocalCoreError::Protocol {
            message: if directory { "Directory request limit" } else { "Receipt request limit" }.into(),
        });
    }
    let (tx, rx) = oneshot::channel();
    {
        let mut guard = conn.pending.lock().map_err(|_| LocalCoreError::Protocol {
            message: "pending request table poisoned".to_owned(),
        })?;
        guard.insert(req_id, (strict || input, tx));
    }

    let mut slot_guard = PendingSlotGuard {
        pending: Arc::clone(&conn.pending),
        id: req_id,
        armed: true,
    };
    let priority = write_priority_for_method(method);
    let send = conn.writer.send_value_with_priority(
        &payload,
        priority,
        Some(inner.config.write_enqueue_timeout),
    );
    if let Some(until) = read_until {
        tokio::select! {
            biased;
            _ = cancel.cancelled()=>return Err(LocalCoreError::Cancelled),
            _ = tokio::time::sleep_until(until)=>return Err(timed_out()),
            result = send=>result.map_err(|e|map_write_error(method,e))?,
        }
    } else {
        send.await.map_err(|e| map_write_error(method, e))?;
    }
    record_activity(inner);
    let sleep = read_until
        .map(tokio::time::sleep_until)
        .unwrap_or_else(|| tokio::time::sleep(timeout));
    tokio::pin!(sleep);

    tokio::select! {
        biased;
        _ = cancel.cancelled() => {
            if let Ok(mut guard) = conn.pending.lock() {
                guard.remove(&req_id);
            }
            slot_guard.disarm();
            let cancel_notice = json!({
                "jsonrpc": "2.0",
                "method": "$/cancelRequest",
                "params": { "id": req_id },
            });
            let _ = tokio::time::timeout(
                CANCEL_NOTIFY_TIMEOUT,
                conn.writer.send_value_with_priority(
                    &cancel_notice,
                    WritePriority::Control,
                    Some(CANCEL_NOTIFY_TIMEOUT),
                ),
            )
            .await;
            Err(LocalCoreError::Cancelled)
        }
        reply = rx => {
            slot_guard.disarm();
            if read_until.is_some_and(|d|tokio::time::Instant::now()>=d){return Err(timed_out());}
            match reply {
                Ok(Ok(value)) if followup && (!selected()
                    || !peer_protocol::delivery_receipt::followup_matches(method, &params, &value)) =>
                    Err(LocalCoreError::Protocol { message: "Unconfirmed follow-up".into() }),
                Ok(Ok(_)) if input && !negotiated(peer_contract::delivery_receipt::SCOPED_INPUT) =>
                    Err(LocalCoreError::Protocol { message: "Input confirmation unavailable".into() }),
                Ok(Ok(value)) if receipt && (!negotiated(peer_contract::delivery_receipt::ADMISSION_QUERY) || !peer_protocol::delivery_receipt::matches_reply(&params,&value)) =>
                    Err(LocalCoreError::Protocol { message: "Unconfirmed delivery receipt".into() }),
                Ok(Ok(value)) if directory && !peer_protocol::directory::matches_reply(method,&params,&value)=>Err(LocalCoreError::Protocol{message:"Unconfirmed directory response".into()}),
                Ok(res) => res,
                Err(_) => Err(LocalCoreError::Disconnected {
                    reason: format!("connection closed while waiting for '{method}'"),
                }),
            }
        }
        _ = &mut sleep => {
            if let Ok(mut guard) = conn.pending.lock() {
                guard.remove(&req_id);
            }
            slot_guard.disarm();
            if probe_health_on_timeout {
                trigger_background_health_probe(Arc::clone(inner), conn.clone());
            }
            Err(LocalCoreError::Timeout {
                method: method.to_owned(),
                timeout,
            })
        }
    }
}

fn trigger_background_health_probe(inner: Arc<ClientInner>, conn: ActiveConnection) {
    if inner
        .health_probe_in_flight
        .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
        .is_err()
    {
        return;
    }
    tokio::spawn(async move {
        let _guard = ProbeInFlightGuard(&inner.health_probe_in_flight);
        let probe_res = send_request_on_connection(
            &inner,
            &conn,
            "core.ping",
            json!({ "probeHost": false }),
            inner.config.health_probe_timeout,
            conn.conn_cancel.clone(),
            false,
        )
        .await;

        if probe_res.is_err() && !inner.shutting_down.load(Ordering::SeqCst) {
            let still_current = inner
                .session
                .lock()
                .ok()
                .and_then(|s| s.active.as_ref().map(|a| a.generation == conn.generation))
                .unwrap_or(false);
            if still_current {
                conn.conn_cancel.cancel();
            }
        }
    });
}

fn canonical_reverse_id(id: &Value) -> String {
    match id {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

fn fail_all_pending(pending: &Arc<Mutex<PendingMap>>, err: LocalCoreError) {
    if let Ok(mut map) = pending.lock() {
        for (_, (_, tx)) in map.drain() {
            let _ = tx.send(Err(err.clone()));
        }
    }
}

fn cancel_all_reverse(reverse_cancels: &Arc<Mutex<ReverseCancelMap>>) {
    if let Ok(mut map) = reverse_cancels.lock() {
        for (_, token) in map.drain() {
            token.cancel();
        }
    }
}

// Keep the raw action list until the required target decoder has checked
// every map entry. Other endpoint payloads keep their existing semantics.
fn unique_action_lists(frame: &[u8]) -> bool {
    use peer_contract::projection::NeedsYouActionProjection;
    #[derive(serde::Deserialize)]
    struct Actions {
        #[serde(default, rename = "actions")]
        _actions: Vec<NeedsYouActionProjection>,
    }
    #[derive(serde::Deserialize)]
    struct Response {
        #[serde(default, rename = "actions")]
        _actions: Vec<NeedsYouActionProjection>,
        #[serde(rename = "projection")]
        _projection: Option<Actions>,
    }
    #[derive(serde::Deserialize)]
    struct Envelope {
        #[serde(rename = "result")]
        _result: Option<Response>,
        #[serde(rename = "params")]
        _params: Option<Actions>,
    }
    serde_json::from_slice::<Envelope>(frame).is_ok()
}

fn carries_projection(value: &Value) -> bool {
    value
        .get("projection")
        .is_some_and(|p| p.get("actions").is_some())
        || (value.get("actions").is_some()
            && (value.get("logicalConversationId").is_some()
                || value.get("projectionSeq").is_some()
                || value["actions"].as_array().is_some_and(|rows| {
                    rows.iter()
                        .any(|row| row.get("subject").is_some() && row.get("actionId").is_some())
                })))
}

fn process_inbound_frame(inner: &Arc<ClientInner>, conn: &ActiveConnection, frame: &[u8]) {
    if frame.len() > MAX_FRAME_BYTES || frame.iter().all(u8::is_ascii_whitespace) {
        return;
    }
    record_activity(inner);
    let Ok(msg) = serde_json::from_slice::<Value>(frame) else {
        return;
    };
    let Some(obj) = msg.as_object() else {
        return;
    };
    if obj.get("jsonrpc").and_then(Value::as_str) != Some("2.0") {
        return;
    }

    // Case 1: JSON-RPC Response (no "method" field).
    if !obj.contains_key("method") {
        let reply = if let Some(err_obj) = obj.get("error") {
            let rpc_err = RpcError {
                code: err_obj
                    .get("code")
                    .and_then(Value::as_i64)
                    .and_then(|c| i32::try_from(c).ok())
                    .unwrap_or(-32603),
                message: err_obj
                    .get("message")
                    .and_then(Value::as_str)
                    .unwrap_or("Peer Core RPC error")
                    .to_owned(),
                data: err_obj.get("data").cloned(),
            };
            match lifecycle::check_rpc_error_for_cutover(&rpc_err) {
                Some(cutover) => Err(cutover),
                None => Err(LocalCoreError::Rpc(rpc_err)),
            }
        } else if obj.get("result").is_some_and(carries_projection) && !unique_action_lists(frame) {
            Err(LocalCoreError::Protocol {
                message: "Invalid projection action material".into(),
            })
        } else {
            Ok(obj.get("result").cloned().unwrap_or(Value::Null))
        };

        if let Some(id) = obj.get("id").and_then(Value::as_u64) {
            if let Ok(mut map) = conn.pending.lock()
                && let Some((strict, tx)) = map.remove(&id)
            {
                if strict && !peer_protocol::directory::frame(frame, true) {
                    let _ = tx.send(Err(LocalCoreError::Protocol {
                        message: "Invalid directory frame".into(),
                    }));
                } else {
                    let _ = tx.send(reply);
                }
            }
        } else if obj.get("error").is_some()
            && let Ok(mut map) = conn.pending.lock()
            && map.len() == 1
        {
            // Match peer-core-client.mjs fallback: fail sole waiter when server
            // returns an unattributed frame error with id: null.
            // A strict operation remains pending for its own ID. Inspect the
            // kind first: removing a strict sender would synthesize disconnect.
            if let Some((&only_id, (false, _))) = map.iter().next()
                && let Some((_, tx)) = map.remove(&only_id)
            {
                let _ = tx.send(reply);
            }
        }
        return;
    }

    let Some(method) = obj.get("method").and_then(Value::as_str) else {
        return;
    };
    let params = obj.get("params").cloned().unwrap_or(Value::Null);

    // Case 2: Server-initiated reverse request (has both "method" and "id").
    if let Some(req_id) = obj.get("id").cloned() {
        let id_key = canonical_reverse_id(&req_id);
        let req_cancel = conn.conn_cancel.child_token();
        if let Ok(mut map) = conn.reverse_cancels.lock() {
            if map.contains_key(&id_key) {
                return;
            }
            map.insert(id_key.clone(), req_cancel.clone());
        }

        let handler = Arc::clone(&inner.host_handler);
        let writer = conn.writer.clone();
        let reverse_cancels = Arc::clone(&conn.reverse_cancels);
        let method_owned = method.to_owned();

        // Dispatch onto an independent Tokio task so reverse calls never block the reader loop.
        tokio::spawn(async move {
            let fut = handler.handle(&method_owned, params);
            let outcome = tokio::select! {
                biased;
                _ = req_cancel.cancelled() => None,
                res = fut => Some(res),
            };
            if let Ok(mut map) = reverse_cancels.lock() {
                map.remove(&id_key);
            }
            if req_cancel.is_cancelled() {
                return;
            }
            if let Some(result) = outcome {
                let response = match result {
                    Ok(val) => json!({
                        "jsonrpc": "2.0",
                        "id": req_id,
                        "result": val,
                    }),
                    Err(err) => err.to_response(req_id),
                };
                let _ = writer.send_value(&response).await;
            }
        });
        return;
    }

    // Case 3: Notification (has "method", no "id").
    if method == "$/cancelRequest"
        && let Some(target_id) = params.get("id")
    {
        let id_key = canonical_reverse_id(target_id);
        if let Ok(map) = conn.reverse_cancels.lock()
            && let Some(token) = map.get(&id_key)
        {
            token.cancel();
        }
    }

    let mut params = params;
    if method == peer_contract::registry::PROJECT_BOT_PROJECTION_DELTA
        && !unique_action_lists(frame)
        && let Some(fields) = params.as_object_mut()
    {
        // Retain the routing identity for invalidation. The mandatory list
        // must be absent so the folded duplicate can never become a command.
        fields.remove("actions");
    }
    let _ = inner.events_tx.send(LocalCoreEvent::Notification {
        method: method.to_owned(),
        params,
    });
}

async fn run_reader_loop(
    inner: Arc<ClientInner>,
    conn: ActiveConnection,
    mut reader: BoundedLineReader<lifecycle::BoxedReadHalf>,
    writer_handle: FrameWriterHandle,
    buffered_frames: Vec<Vec<u8>>,
) {
    for frame in buffered_frames {
        if conn.conn_cancel.is_cancelled() {
            break;
        }
        process_inbound_frame(&inner, &conn, &frame);
    }

    let disconnect_reason = loop {
        let next = tokio::select! {
            biased;
            _ = conn.conn_cancel.cancelled() => break "connection cancelled".to_owned(),
            _ = conn.writer.closed() => break "output writer closed".to_owned(),
            line = reader.next_line(&conn.conn_cancel) => line,
        };
        match next {
            Ok(Some(frame)) => process_inbound_frame(&inner, &conn, &frame),
            Ok(None) => break "Peer Core closed connection (EOF)".to_owned(),
            Err(err) => break format!("transport read error: {err}"),
        }
    };

    conn.conn_cancel.cancel();
    cancel_all_reverse(&conn.reverse_cancels);
    let fail_err = if inner.shutting_down.load(Ordering::SeqCst) {
        LocalCoreError::Shutdown
    } else {
        LocalCoreError::Disconnected {
            reason: disconnect_reason.clone(),
        }
    };
    fail_all_pending(&conn.pending, fail_err);
    drop(reader);
    drop(writer_handle);

    if inner.shutting_down.load(Ordering::SeqCst) || inner.lifecycle_cancel.is_cancelled() {
        return;
    }

    let should_reconnect = {
        let Ok(mut session) = inner.session.lock() else {
            return;
        };
        let is_current = session
            .active
            .as_ref()
            .is_some_and(|a| a.generation == conn.generation);
        if !is_current {
            return;
        }
        session.active = None;
        if session.allow_auto_reconnect {
            true
        } else {
            let disconnected = ConnectionState::Disconnected {
                reason: disconnect_reason.clone(),
            };
            session.state = disconnected.clone();
            let _ = inner
                .events_tx
                .send(LocalCoreEvent::StateChanged(disconnected));
            false
        }
    };

    if should_reconnect {
        tokio::spawn(run_reconnect_loop(inner, disconnect_reason));
    }
}

async fn run_reconnect_loop(inner: Arc<ClientInner>, initial_reason: String) {
    let _guard = inner.reconnect_lock.lock().await;

    if inner.shutting_down.load(Ordering::SeqCst) || inner.lifecycle_cancel.is_cancelled() {
        return;
    }
    if inner
        .session
        .lock()
        .ok()
        .is_some_and(|s| s.active.is_some())
    {
        return;
    }

    let mut last_reason = initial_reason;
    let max_attempts = inner.config.max_reconnect_attempts;

    for attempt in 1..=max_attempts {
        if inner.shutting_down.load(Ordering::SeqCst) || inner.lifecycle_cancel.is_cancelled() {
            return;
        }

        let reconnecting_state = ConnectionState::Reconnecting { attempt };
        if let Ok(mut session) = inner.session.lock() {
            session.state = reconnecting_state.clone();
        }
        let _ = inner
            .events_tx
            .send(LocalCoreEvent::StateChanged(reconnecting_state));

        let shift = attempt.saturating_sub(1).min(6);
        let factor = 1u32.checked_shl(shift).unwrap_or(64);
        let delay = inner
            .config
            .reconnect_base_delay
            .saturating_mul(factor)
            .min(MAX_RECONNECT_BACKOFF);

        tokio::select! {
            biased;
            _ = inner.lifecycle_cancel.cancelled() => return,
            _ = tokio::time::sleep(delay) => {}
        }

        if inner.shutting_down.load(Ordering::SeqCst) || inner.lifecycle_cancel.is_cancelled() {
            return;
        }

        let (bundle, verified_bundle) = match resolve_bundle_async(&inner.config).await {
            Ok(pair) => pair,
            Err(err) => {
                last_reason = err.to_string();
                break;
            }
        };

        match lifecycle::connect_or_spawn_daemon(&inner.config, bundle.as_ref()).await {
            Ok(established) => {
                if inner.shutting_down.load(Ordering::SeqCst)
                    || inner.lifecycle_cancel.is_cancelled()
                {
                    return;
                }
                if let Some(verified) = verified_bundle
                    && let Ok(mut session) = inner.session.lock()
                {
                    session.verified_bundle = Some(verified);
                }
                install_established_connection(&inner, established);
                return;
            }
            Err(err @ LocalCoreError::OfflineCutoverRequired { .. })
            | Err(err @ LocalCoreError::BundleBindingInvalid { .. }) => {
                last_reason = err.to_string();
                break;
            }
            Err(err) => {
                last_reason = err.to_string();
            }
        }
    }

    if inner.shutting_down.load(Ordering::SeqCst) || inner.lifecycle_cancel.is_cancelled() {
        return;
    }

    let disconnected = ConnectionState::Disconnected {
        reason: last_reason,
    };
    if let Ok(mut session) = inner.session.lock() {
        session.state = disconnected.clone();
    }
    let _ = inner
        .events_tx
        .send(LocalCoreEvent::StateChanged(disconnected));
}

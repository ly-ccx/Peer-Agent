//! Daemon discovery, automatic spawning, version/writer-floor validation,
//! authenticated `retire_daemon` handoff, cross-platform transport connection,
//! and `--stdio` child process lifecycle management.

use super::start_phase::{StartPhase, enter};
use super::{
    LocalCoreClientConfig, LocalCoreError,
    p01_bundle::{BundleIdentity, verify_loaded_process_cdhash},
};
use crate::{
    daemon::{DaemonDescriptor, cleanup_stale_descriptor, read_daemon_descriptor},
    protocol::{
        CODE_SHUTTING_DOWN, ClientInfo, InitializeParams, InitializeResult, MAX_FRAME_BYTES,
        PROTOCOL_VERSION, RpcError,
    },
    transport::{BoundedLineReader, FrameWriterHandle},
};
use peer_project_agent::memory::migration::{
    MEMORY_WRITER_FLOOR, MemoryRootStatus, memory_root_status,
};
use peer_runtime::CancellationToken;
use serde_json::{Value, json};
#[cfg(not(feature = "local-acceptance"))]
use std::sync::{Arc, Mutex};
use std::{
    cmp::Ordering,
    fs::{self, File, OpenOptions},
    io::Read,
    path::{Path, PathBuf},
    pin::Pin,
    process::Stdio,
    time::{Duration, Instant},
};
use tokio::io::{AsyncBufReadExt, AsyncRead, BufReader};

const DAEMON_POLL_INTERVAL: Duration = Duration::from_millis(50);
#[cfg(windows)]
const CONNECT_RETRY_INTERVAL: Duration = Duration::from_millis(25);
#[cfg(not(feature = "local-acceptance"))]
const STDIO_STDERR_LINE_LIMIT: usize = 8 * 1024;
#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;
#[cfg(windows)]
const WINDOWS_ERROR_PIPE_BUSY: i32 = 231;

pub(super) type BoxedReadHalf = Pin<Box<dyn AsyncRead + Send + Unpin>>;

pub(super) struct EstablishedTransport {
    pub(super) reader: BoundedLineReader<BoxedReadHalf>,
    pub(super) writer_handle: FrameWriterHandle,
    pub(super) descriptor: Option<DaemonDescriptor>,
    pub(super) initialize_result: InitializeResult,
    pub(super) stdio_child: Option<tokio::process::Child>,
    pub(super) buffered_frames: Vec<Vec<u8>>,
}

pub(super) struct AuthenticatedHandshake {
    pub(super) reader: BoundedLineReader<BoxedReadHalf>,
    pub(super) writer_handle: FrameWriterHandle,
    pub(super) initialize_result: InitializeResult,
    pub(super) buffered_frames: Vec<Vec<u8>>,
}

/// Checks whether two descriptors refer to the same running daemon instance.
pub fn same_daemon(left: Option<&DaemonDescriptor>, right: &DaemonDescriptor) -> bool {
    left.is_some_and(|l| l.pid == right.pid && l.auth_token == right.auth_token)
}

/// Parses a structured `offline_cutover_required` record emitted on CLI stderr
/// (matching `peer-core-daemon-handoff.mjs::offlineCutoverError`) or raw JSON.
pub fn parse_offline_cutover_line(line: &str) -> Option<(String, String)> {
    let trimmed = line.trim();
    let json_slice = trimmed
        .strip_prefix("peer core --daemon: ")
        .or_else(|| trimmed.strip_prefix("peer: "))
        .unwrap_or(trimmed);
    if !json_slice.starts_with('{') {
        return None;
    }
    let parsed: Value = serde_json::from_str(json_slice).ok()?;
    let code = parsed.get("code").and_then(Value::as_str)?;
    let user_version = parsed.get("userVersion").and_then(Value::as_i64)?;
    if code == "offline_cutover_required" && (0..=9).contains(&user_version) {
        Some((
            code.to_owned(),
            format!(
                "Legacy matters.sqlite (userVersion={user_version}) requires offline cutover before starting Peer Core"
            ),
        ))
    } else {
        None
    }
}

/// Maps an [`RpcError`] carrying `offline_cutover_required` into
/// [`LocalCoreError::OfflineCutoverRequired`].
pub fn check_rpc_error_for_cutover(err: &RpcError) -> Option<LocalCoreError> {
    let data_code = err
        .data
        .as_ref()
        .and_then(|d| d.get("code"))
        .and_then(Value::as_str);
    if data_code == Some("offline_cutover_required") || err.message == "offline_cutover_required" {
        let user_version = err
            .data
            .as_ref()
            .and_then(|d| d.get("userVersion"))
            .and_then(Value::as_i64);
        let message = match user_version {
            Some(v) => format!(
                "Legacy matters.sqlite (userVersion={v}) requires offline cutover before continuing"
            ),
            None => err.message.clone(),
        };
        return Some(LocalCoreError::OfflineCutoverRequired {
            code: "offline_cutover_required".to_owned(),
            message,
        });
    }
    None
}

/// Performs a strictly read-only header check on `<data_home>/project-runtime/matters.sqlite`
/// without creating directories, locks, or SQLite sidecars.
pub fn check_offline_cutover_preflight(data_home: &Path) -> Result<(), LocalCoreError> {
    let db_path = data_home.join("project-runtime").join("matters.sqlite");
    let meta = match fs::symlink_metadata(&db_path) {
        Ok(meta) => meta,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(_) => return Ok(()),
    };
    if !meta.is_file() || meta.len() < 64 {
        return Ok(());
    }
    let Ok(mut file) = File::open(&db_path) else {
        return Ok(());
    };
    let mut header = [0u8; 64];
    if file.read_exact(&mut header).is_err() {
        return Ok(());
    }
    if &header[..16] == b"SQLite format 3\0" {
        let version = i32::from_be_bytes([header[60], header[61], header[62], header[63]]);
        if (0..=9).contains(&version) {
            return Err(LocalCoreError::OfflineCutoverRequired {
                code: "offline_cutover_required".to_owned(),
                message: format!(
                    "Legacy matters.sqlite (userVersion={version}) requires offline cutover before starting Peer Core"
                ),
            });
        }
    }
    Ok(())
}

/// Validates the server's `memoryWriterGuard` against `min_writer_floor` (at least 16).
pub fn validate_memory_writer_guard(
    data_home: &Path,
    init: &InitializeResult,
    min_writer_floor: u32,
) -> Result<(), LocalCoreError> {
    let required = min_writer_floor.max(MEMORY_WRITER_FLOOR);
    let root_status = memory_root_status(data_home);
    if root_status != MemoryRootStatus::Legacy {
        let valid = init
            .memory_writer_guard
            .as_ref()
            .is_some_and(|guard| guard.read_only && guard.writer_floor >= required);
        if !valid {
            return Err(LocalCoreError::MemoryWriterFloorUnsupported {
                required,
                actual: init.memory_writer_guard.as_ref().map(|g| g.writer_floor),
            });
        }
    } else if let Some(guard) = init.memory_writer_guard.as_ref()
        && guard.writer_floor < min_writer_floor
    {
        return Err(LocalCoreError::MemoryWriterFloorUnsupported {
            required: min_writer_floor,
            actual: Some(guard.writer_floor),
        });
    }
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ParsedSemver {
    major: u64,
    minor: u64,
    patch: u64,
    prerelease: Vec<String>,
}

fn parse_semver(version: &str) -> Option<ParsedSemver> {
    let trimmed = version.trim();
    let trimmed = trimmed
        .strip_prefix('v')
        .or_else(|| trimmed.strip_prefix('V'))
        .unwrap_or(trimmed);
    if trimmed.is_empty() {
        return None;
    }
    let without_build = trimmed.split('+').next()?;
    let (core, pre) = match without_build.split_once('-') {
        Some((c, p)) => (c, Some(p)),
        None => (without_build, None),
    };
    let mut parts = core.split('.');
    let major = parts.next()?.parse::<u64>().ok()?;
    let minor = parts
        .next()
        .map(|s| s.parse::<u64>().ok())
        .unwrap_or(Some(0))?;
    let patch = parts
        .next()
        .map(|s| s.parse::<u64>().ok())
        .unwrap_or(Some(0))?;
    if parts.next().is_some() {
        return None;
    }
    let mut prerelease = Vec::new();
    if let Some(pre_str) = pre {
        if pre_str.is_empty() {
            return None;
        }
        for seg in pre_str.split('.') {
            if seg.is_empty() || !seg.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') {
                return None;
            }
            if seg.bytes().all(|b| b.is_ascii_digit()) && seg.len() > 1 && seg.starts_with('0') {
                return None;
            }
            prerelease.push(seg.to_owned());
        }
    }
    Some(ParsedSemver {
        major,
        minor,
        patch,
        prerelease,
    })
}

/// Compares two semantic version strings per SemVer 2.0.0 §11.
pub fn compare_semver(left: &str, right: &str) -> Option<Ordering> {
    let a = parse_semver(left)?;
    let b = parse_semver(right)?;
    let core_ord = (a.major, a.minor, a.patch).cmp(&(b.major, b.minor, b.patch));
    if core_ord != Ordering::Equal {
        return Some(core_ord);
    }
    match (a.prerelease.is_empty(), b.prerelease.is_empty()) {
        (true, true) => Some(Ordering::Equal),
        (true, false) => Some(Ordering::Greater),
        (false, true) => Some(Ordering::Less),
        (false, false) => {
            for (x, y) in a.prerelease.iter().zip(b.prerelease.iter()) {
                let x_num = x.parse::<u64>().ok();
                let y_num = y.parse::<u64>().ok();
                let ord = match (x_num, y_num) {
                    (Some(xn), Some(yn)) => xn.cmp(&yn),
                    (Some(_), None) => Ordering::Less,
                    (None, Some(_)) => Ordering::Greater,
                    (None, None) => x.cmp(y),
                };
                if ord != Ordering::Equal {
                    return Some(ord);
                }
            }
            Some(a.prerelease.len().cmp(&b.prerelease.len()))
        }
    }
}

/// Returns `true` when `actual` is strictly older than `expected` under SemVer 2.0.0.
pub fn daemon_version_is_older(actual: &str, expected: &str) -> bool {
    compare_semver(actual, expected) == Some(Ordering::Less)
}

/// Checks whether a `ps -o lstart=` UTC timestamp matches a descriptor's RFC3339 `started_at`
/// within the `[-1s, +30s]` clock-rounding tolerance used by `peer-core-daemon-handoff.mjs`.
pub fn matches_recorded_start(ps_start: &str, recorded_started_at: &str) -> bool {
    let Ok(recorded) = chrono::DateTime::parse_from_rfc3339(recorded_started_at.trim()) else {
        return false;
    };
    let normalized = ps_start.split_whitespace().collect::<Vec<_>>().join(" ");
    let Ok(naive) = chrono::NaiveDateTime::parse_from_str(&normalized, "%a %b %e %H:%M:%S %Y")
    else {
        return false;
    };
    let ps_utc = naive.and_utc();
    let diff_ms = recorded.timestamp_millis() - ps_utc.timestamp_millis();
    (-1_000..30_000).contains(&diff_ms)
}

/// Builds ordered candidate `peer-native` paths relative to a host executable path,
/// covering macOS `.app/Contents/MacOS/`, Windows (`<exe_dir>\resources\bin`,
/// `<exe_dir>\bin`), Linux (`<exe_dir>/resources/bin`, `<exe_dir>/bin`), and
/// Cargo target sibling layouts.
pub fn candidate_binary_paths_for_exe(current_exe: &Path, exe_suffix: &str) -> Vec<PathBuf> {
    let bin_name = format!("peer-native{exe_suffix}");
    let mut candidates = Vec::new();
    let Some(parent) = current_exe.parent() else {
        return candidates;
    };

    if parent.file_name().and_then(|n| n.to_str()) == Some("MacOS")
        && let Some(contents) = parent.parent()
        && contents.file_name().and_then(|n| n.to_str()) == Some("Contents")
    {
        candidates.push(contents.join("Resources").join("bin").join(&bin_name));
    }

    candidates.push(parent.join(&bin_name));
    candidates.push(parent.join("resources").join("bin").join(&bin_name));
    candidates.push(parent.join("bin").join(&bin_name));

    if let Some(grandparent) = parent.parent() {
        candidates.push(grandparent.join(&bin_name));
    }

    candidates
}

/// Resolves the `peer-native` executable path from config, environment, bundle layout,
/// sibling binary directory, or `PATH`.
pub fn resolve_binary_path(config: &LocalCoreClientConfig) -> Result<PathBuf, LocalCoreError> {
    let bin_name = format!("peer-native{}", std::env::consts::EXE_SUFFIX);
    let mut searched = Vec::new();

    if let Some(explicit) = &config.binary_path {
        searched.push(explicit.clone());
        if explicit.is_file() {
            return Ok(explicit.clone());
        }
        return Err(LocalCoreError::BinaryNotFound { searched });
    }

    if let Ok(env_path) = std::env::var("PEER_CORE_BINARY_PATH") {
        let trimmed = env_path.trim();
        if !trimmed.is_empty() {
            let candidate = PathBuf::from(trimmed);
            searched.push(candidate.clone());
            if candidate.is_file() {
                return Ok(candidate);
            }
        }
    }

    if let Ok(current_exe) = std::env::current_exe() {
        for candidate in candidate_binary_paths_for_exe(&current_exe, std::env::consts::EXE_SUFFIX)
        {
            searched.push(candidate.clone());
            if candidate.is_file() {
                return Ok(candidate);
            }
        }
    }

    if let Some(path_var) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path_var) {
            let candidate = dir.join(&bin_name);
            searched.push(candidate.clone());
            if candidate.is_file() {
                return Ok(candidate);
            }
        }
    }

    Err(LocalCoreError::BinaryNotFound { searched })
}

/// Probes whether `.core-daemon.lock` exists and is currently held by a live daemon.
/// Never creates `.core-daemon.lock`.
fn is_daemon_lock_held(data_home: &Path) -> bool {
    let lock_path = data_home.join(".core-daemon.lock");
    let Ok(file) = OpenOptions::new().read(true).write(true).open(&lock_path) else {
        return false;
    };
    match fs2::FileExt::try_lock_exclusive(&file) {
        Ok(()) => {
            let _ = fs2::FileExt::unlock(&file);
            false
        }
        Err(err) => err.raw_os_error() == fs2::lock_contended_error().raw_os_error(),
    }
}

pub(super) async fn connect_raw_transport(
    endpoint: &str,
    transport: &str,
    #[cfg(target_os = "macos")] expected_pid: Option<u32>,
    timeout: Duration,
) -> Result<(BoxedReadHalf, FrameWriterHandle), LocalCoreError> {
    let deadline = Instant::now() + timeout;

    #[cfg(unix)]
    {
        if transport != "unix" {
            return Err(LocalCoreError::Protocol {
                message: format!("unsupported unix daemon transport: {transport}"),
            });
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        let stream = tokio::time::timeout(remaining, tokio::net::UnixStream::connect(endpoint))
            .await
            .map_err(|_| LocalCoreError::Timeout {
                method: "transport.connect".to_owned(),
                timeout,
            })?
            .map_err(|err| LocalCoreError::Io {
                message: format!("failed to connect to daemon socket {endpoint}: {err}"),
            })?;
        #[cfg(target_os = "macos")]
        if let Some(pid) = expected_pid {
            use std::os::unix::fs::{FileTypeExt, MetadataExt};
            let valid = stream.peer_cred().ok().is_some_and(|cred| {
                cred.pid().and_then(|p| u32::try_from(p).ok()) == Some(pid)
                    && fs::symlink_metadata(endpoint).is_ok_and(|m| {
                        m.file_type().is_socket() && m.uid() == cred.uid() && m.mode() & 0o077 == 0
                    })
            });
            if !valid {
                return Err(LocalCoreError::BundleBindingInvalid {
                    message: "BundleIdentityMismatch: peer socket".into(),
                });
            }
        }
        let (r, w) = tokio::io::split(stream);
        Ok((Box::pin(r), FrameWriterHandle::spawn(w)))
    }

    #[cfg(windows)]
    {
        if transport != "named_pipe" {
            return Err(LocalCoreError::Protocol {
                message: format!("unsupported windows daemon transport: {transport}"),
            });
        }
        loop {
            match tokio::net::windows::named_pipe::ClientOptions::new().open(endpoint) {
                Ok(client) => {
                    let (r, w) = tokio::io::split(client);
                    return Ok((Box::pin(r), FrameWriterHandle::spawn(w)));
                }
                Err(err) if err.raw_os_error() == Some(WINDOWS_ERROR_PIPE_BUSY) => {
                    if Instant::now() >= deadline {
                        return Err(LocalCoreError::Timeout {
                            method: "transport.connect".to_owned(),
                            timeout,
                        });
                    }
                    tokio::time::sleep(CONNECT_RETRY_INTERVAL).await;
                }
                Err(err) => {
                    return Err(LocalCoreError::Io {
                        message: format!("failed to connect to daemon pipe {endpoint}: {err}"),
                    });
                }
            }
        }
    }
}

pub(super) async fn handshake_initialize(
    read_half: BoxedReadHalf,
    writer_handle: FrameWriterHandle,
    config: &LocalCoreClientConfig,
    auth_token: Option<String>,
    bundle: Option<BundleIdentity>,
    timeout: Duration,
) -> Result<AuthenticatedHandshake, LocalCoreError> {
    let mut reader = BoundedLineReader::new(read_half);
    let writer = writer_handle.writer();
    let cancel = CancellationToken::new();

    let init_params = InitializeParams {
        bundle,
        protocol_version: PROTOCOL_VERSION,
        client: ClientInfo {
            name: config.client_name.clone(),
            version: config.client_version.clone(),
        },
        external_capabilities: config.external_capabilities.clone(),
        auth_token,
    };
    let mut params_val = serde_json::to_value(init_params).map_err(|err| LocalCoreError::Protocol {
        message: format!("failed to serialize core.initialize params: {err}"),
    })?;
    if config.client_name == "peer-desktop" {
        params_val["deliveryReceipt"] = json!(peer_contract::delivery_receipt::ADMISSION_QUERY);
        params_val["desktopInput"] = json!(peer_contract::delivery_receipt::SCOPED_INPUT);
        #[cfg(all(
            feature = "local-daily",
            target_os = "macos",
            not(feature = "local-acceptance")
        ))]
        {
            params_val["matterContinuationRead"] =
                json!(peer_contract::delivery_receipt::READ_MATTER_CONTINUATION);
            params_val["continueMatterWorker"] =
                json!(peer_contract::delivery_receipt::CONTINUE_MATTER_WORKER);
        }
        #[cfg(feature = "local-acceptance")]
        {
            params_val["matterFollowupRead"] = json!(peer_contract::delivery_receipt::MATTER_FOLLOWUP_READ);
            params_val["queueMatterFollowup"] = json!(peer_contract::delivery_receipt::MATTER_FOLLOWUP);
            params_val["followupPlan"] = json!(peer_contract::delivery_receipt::FOLLOWUP_PLAN);
            params_val["standaloneFollowupRead"] = json!(peer_contract::delivery_receipt::STANDALONE_FOLLOWUP_READ);
            params_val["queueStandaloneFollowup"] = json!(peer_contract::delivery_receipt::STANDALONE_FOLLOWUP);
        }
        #[cfg(any(feature = "local-acceptance", feature = "local-daily"))]
        {
            params_val["queueChangeRead"] = json!(peer_contract::delivery_receipt::QUEUE_CHANGE_READ);
            params_val["queueChanges"] = json!(peer_contract::delivery_receipt::QUEUE_CHANGES);
        }
    }
    let req_id: u64 = 0;
    let payload = json!({
        "jsonrpc": "2.0",
        "id": req_id,
        "method": "core.initialize",
        "params": params_val,
    });
    writer
        .send_value(&payload)
        .await
        .map_err(|err| LocalCoreError::Io {
            message: format!("failed to write core.initialize: {err}"),
        })?;

    let deadline = tokio::time::Instant::now() + timeout;
    let mut buffered_frames: Vec<Vec<u8>> = Vec::new();
    let mut buffered_bytes: usize = 0;

    loop {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        if remaining.is_zero() {
            return Err(LocalCoreError::Timeout {
                method: "core.initialize".to_owned(),
                timeout,
            });
        }
        let next = tokio::time::timeout(remaining, reader.next_line(&cancel))
            .await
            .map_err(|_| LocalCoreError::Timeout {
                method: "core.initialize".to_owned(),
                timeout,
            })?
            .map_err(|err| LocalCoreError::Io {
                message: format!("I/O error during core.initialize: {err}"),
            })?;
        let Some(frame) = next else {
            return Err(LocalCoreError::Disconnected {
                reason: "Peer Core closed connection before completing core.initialize".to_owned(),
            });
        };
        if frame.iter().all(u8::is_ascii_whitespace) {
            continue;
        }
        let msg: Value =
            serde_json::from_slice(&frame).map_err(|err| LocalCoreError::Protocol {
                message: format!("invalid JSON during core.initialize: {err}"),
            })?;
        if msg.get("method").is_some() {
            buffered_bytes = buffered_bytes.saturating_add(frame.len());
            if buffered_bytes > MAX_FRAME_BYTES {
                return Err(LocalCoreError::Protocol {
                    message: "Peer Core sent too much buffered data before core.initialize reply"
                        .to_owned(),
                });
            }
            buffered_frames.push(frame);
            continue;
        }
        if msg.get("id").and_then(Value::as_u64) == Some(req_id) {
            if let Some(err_obj) = msg.get("error") {
                let rpc_err = RpcError {
                    code: err_obj
                        .get("code")
                        .and_then(Value::as_i64)
                        .and_then(|c| i32::try_from(c).ok())
                        .unwrap_or(-32603),
                    message: err_obj
                        .get("message")
                        .and_then(Value::as_str)
                        .unwrap_or("core.initialize failed")
                        .to_owned(),
                    data: err_obj.get("data").cloned(),
                };
                if let Some(cutover) = check_rpc_error_for_cutover(&rpc_err) {
                    return Err(cutover);
                }
                if rpc_err.message.contains("BINDING_INVALID") {
                    return Err(LocalCoreError::BundleBindingInvalid {
                        message: rpc_err.message,
                    });
                }
                return Err(LocalCoreError::Rpc(rpc_err));
            }
            if msg["result"]["capabilities"]["domains"].as_array().is_some_and(|list|
                list.iter().any(|d| d == peer_contract::delivery_receipt::ADMISSION_QUERY))
                && !peer_protocol::directory::frame(&frame, true)
            {
                return Err(LocalCoreError::Protocol { message: "Ambiguous receipt negotiation".into() });
            }
            let result_val = msg.get("result").cloned().unwrap_or(Value::Null);
            let initialize_result: InitializeResult =
                serde_json::from_value(result_val).map_err(|err| LocalCoreError::Protocol {
                    message: format!("invalid core.initialize result payload: {err}"),
                })?;
            return Ok(AuthenticatedHandshake {
                reader,
                writer_handle,
                initialize_result,
                buffered_frames,
            });
        }
    }
}

async fn send_authenticated_shutdown(
    handshake: AuthenticatedHandshake,
    idle_only: bool,
    timeout: Duration,
) -> Result<bool, LocalCoreError> {
    let AuthenticatedHandshake {
        mut reader,
        writer_handle,
        ..
    } = handshake;
    let writer = writer_handle.writer();
    let cancel = CancellationToken::new();
    let req_id: u64 = 1;
    let payload = json!({
        "jsonrpc": "2.0",
        "id": req_id,
        "method": "core.shutdown",
        "params": if idle_only{json!({"shutdownIfIdle":true})}else{json!({"shutdownDaemon":true})},
    });
    writer
        .send_value(&payload)
        .await
        .map_err(|err| LocalCoreError::Io {
            message: format!("failed to send core.shutdown during daemon handoff: {err}"),
        })?;

    let deadline = tokio::time::Instant::now() + timeout;
    let result = loop {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        if remaining.is_zero() {
            break Err(LocalCoreError::Timeout {
                method: "core.shutdown".to_owned(),
                timeout,
            });
        }
        let next = match tokio::time::timeout(remaining, reader.next_line(&cancel)).await {
            Ok(Ok(frame)) => frame,
            Ok(Err(_)) => break Ok(true),
            Err(_) => {
                break Err(LocalCoreError::Timeout {
                    method: "core.shutdown".to_owned(),
                    timeout,
                });
            }
        };
        let Some(frame) = next else {
            // Peer closed stream right after accepting shutdown.
            break Ok(true);
        };
        if frame.iter().all(u8::is_ascii_whitespace) {
            continue;
        }
        let Ok(msg) = serde_json::from_slice::<Value>(&frame) else {
            continue;
        };
        if msg.get("method").is_some() {
            continue;
        }
        if msg.get("id").and_then(Value::as_u64) == Some(req_id) {
            if let Some(err_obj) = msg.get("error") {
                let code = err_obj
                    .get("code")
                    .and_then(Value::as_i64)
                    .and_then(|c| i32::try_from(c).ok())
                    .unwrap_or(-32603);
                let message = err_obj
                    .get("message")
                    .and_then(Value::as_str)
                    .unwrap_or("core.shutdown rejected")
                    .to_owned();
                break Err(LocalCoreError::Rpc(RpcError {
                    code,
                    message,
                    data: err_obj.get("data").cloned(),
                }));
            }
            let daemon_shutdown = msg
                .get("result")
                .and_then(|r| r.get("daemonShutdown"))
                .and_then(Value::as_bool)
                .unwrap_or(false);
            break Ok(daemon_shutdown);
        }
    };
    drop(reader);
    let _ = writer_handle.finish().await;
    result
}

/// Checks whether a daemon identified by `descriptor` has fully exited and released
/// its descriptor/endpoint within `timeout`.
pub(super) async fn wait_for_daemon_exit(
    data_home: &Path,
    descriptor: &DaemonDescriptor,
    timeout: Duration,
) -> bool {
    let deadline = Instant::now() + timeout;
    let same_process = descriptor.pid == std::process::id();

    loop {
        let current = read_daemon_descriptor(data_home).ok().flatten();
        let descriptor_gone = !same_daemon(current.as_ref(), descriptor);

        if same_process {
            if descriptor_gone && !is_daemon_lock_held(data_home) {
                return true;
            }
        } else if is_process_gone(descriptor, data_home).await && descriptor_gone {
            return true;
        }

        if Instant::now() >= deadline {
            return false;
        }
        tokio::time::sleep(DAEMON_POLL_INTERVAL).await;
    }
}

async fn is_process_gone(descriptor: &DaemonDescriptor, data_home: &Path) -> bool {
    #[cfg(unix)]
    {
        let _ = data_home;
        let pid = descriptor.pid;
        unix_handoff::is_unix_process_gone(pid).await
    }

    #[cfg(windows)]
    {
        let current = read_daemon_descriptor(data_home).ok().flatten();
        if same_daemon(current.as_ref(), descriptor) {
            return false;
        }
        match OpenOptions::new()
            .read(true)
            .write(true)
            .open(&descriptor.endpoint)
        {
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                !is_daemon_lock_held(data_home)
            }
            _ => false,
        }
    }
}

/// Gracefully retires a running daemon (`retire_daemon`):
/// 1. Sends authenticated `core.shutdown({ "shutdownDaemon": true })` when a
///    handshake connection is available and waits up to `handoff_timeout` for exit.
/// 2. On Unix only (never Windows, never self PID), if step 1 timed out or was
///    unavailable, strictly verifies target PID ownership (`ps` + `lsof`/`/proc`)
///    against `descriptor` before sending `/bin/kill -TERM <pid>` via parameter array.
async fn retire_daemon(
    descriptor: &DaemonDescriptor,
    data_home: &Path,
    authenticated: Option<AuthenticatedHandshake>,
    handoff_timeout: Duration,
) -> Result<(), LocalCoreError> {
    enter(StartPhase::Handoff);
    if descriptor.pid != std::process::id() && is_process_gone(descriptor, data_home).await {
        return Ok(());
    }

    let had_auth = authenticated.is_some();
    let mut last_cause: Option<String> = None;

    if let Some(handshake) = authenticated {
        let current = read_daemon_descriptor(data_home).ok().flatten();
        if same_daemon(current.as_ref(), descriptor)
            && current.as_ref().is_some_and(|c| {
                c.server_version == descriptor.server_version && c.endpoint == descriptor.endpoint
            })
        {
            match send_authenticated_shutdown(handshake, false, handoff_timeout).await {
                Ok(true) => {
                    if wait_for_daemon_exit(data_home, descriptor, handoff_timeout).await {
                        return Ok(());
                    }
                    last_cause = Some("daemon did not exit after core.shutdown".to_owned());
                }
                Ok(false) => {
                    return Err(LocalCoreError::DaemonHandoffFailed {
                        message: "Peer Core daemon declined shutdownDaemon request".to_owned(),
                    });
                }
                Err(err) => {
                    last_cause = Some(err.to_string());
                }
            }
        }
    }

    #[cfg(unix)]
    if descriptor.pid != std::process::id() {
        let signalled = unix_handoff::signal_verified_unix_daemon(
            descriptor,
            data_home,
            had_auth,
            handoff_timeout,
        )
        .await?;
        if signalled || wait_for_daemon_exit(data_home, descriptor, handoff_timeout).await {
            return Ok(());
        }
    }

    #[cfg(not(unix))]
    {
        let _ = had_auth;
        if wait_for_daemon_exit(data_home, descriptor, handoff_timeout).await {
            return Ok(());
        }
    }

    let detail =
        last_cause.unwrap_or_else(|| "daemon remained active past handoff deadline".to_owned());
    Err(LocalCoreError::DaemonHandoffFailed {
        message: format!(
            "Peer Core daemon {} (PID {}) did not exit during handoff: {detail}",
            descriptor.server_version, descriptor.pid
        ),
    })
}

fn spawn_daemon_process(
    binary: &Path,
    config: &LocalCoreClientConfig,
) -> Result<tokio::process::Child, LocalCoreError> {
    let mut cmd = tokio::process::Command::new(binary);
    cmd.args(["core", "--daemon"])
        .env("PEER_AGENT_HOME", &config.data_home)
        .stdin(Stdio::null())
        // Anonymous pipe for zero-polling daemon ready notification: `peer core --daemon`
        // flushes one JSON readiness line immediately after publishing core-daemon.json.
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(cfg!(feature = "local-acceptance"));
    #[cfg(feature = "local-acceptance")]
    cmd.arg("--local-acceptance").env("PEER_DATA_HOME", &config.data_home);
    for (k, v) in &config.extra_env {
        cmd.env(k, v);
    }
    #[cfg(windows)]
    {
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd.spawn().map_err(|err| LocalCoreError::SpawnFailed {
        message: format!("failed to spawn {} core --daemon: {err}", binary.display()),
    })
}

async fn reap_spawned_daemon(
    mut child: tokio::process::Child,
    data_home: &Path,
    descriptor: Option<&DaemonDescriptor>,
) {
    let child_pid = child.id();
    let _ = child.start_kill();
    match tokio::time::timeout(Duration::from_secs(2), child.wait()).await {
        Ok(_) => {}
        Err(_) => {
            // Reap asynchronously so a slow-to-exit killed process never leaks a zombie.
            tokio::spawn(async move {
                let _ = child.wait().await;
            });
        }
    }
    if let Some(desc) = descriptor
        && child_pid.is_some_and(|pid| pid == desc.pid)
    {
        cleanup_stale_descriptor(data_home, desc);
    }
}

fn detach_spawned_daemon(mut child: tokio::process::Child) {
    // Reap the spawned child asynchronously once it eventually exits
    // so detached daemons never leave Unix zombie entries behind.
    tokio::spawn(async move {
        let _ = child.wait().await;
    });
}

// No discovery, handoff, retries, stdio or explicit bundle in the dedicated
// build. The daemon must own its descriptor and pass the normal P01 handshake.
#[cfg(feature = "local-acceptance")]
pub(super) async fn connect_acceptance(
    config: &LocalCoreClientConfig,
    bundle: Option<&BundleIdentity>,
) -> Result<EstablishedTransport, LocalCoreError> {
    use peer_contract::delivery_receipt::{ADMISSION_QUERY, SCOPED_INPUT};
    let invalid = || LocalCoreError::BundleBindingInvalid {
        message: "isolated desktop and fresh Core required".into(),
    };
    let bundle = bundle.ok_or_else(invalid)?;
    if config.transport != super::TransportMode::Daemon
        || config.client_name != "peer-desktop"
        || config.explicit_bundle.is_some()
        || config.binary_path.is_some()
        || !config.extra_env.is_empty()
        || config.expected_version.as_ref() != Some(&config.client_version)
        || crate::daemon::acceptance::destination(&config.data_home).is_err()
    {
        return Err(invalid());
    }
    let binary = bundle.resources.join("bin/peer-native");
    let (descriptor, child) = spawn_daemon_and_wait(&binary, config, None).await?;
    let child = child.ok_or_else(invalid)?;
    let home = config.data_home.clone();
    let discovered = tokio::task::spawn_blocking(move || crate::daemon::discover_signed(&home))
        .await;
    if !matches!(discovered, Ok(Ok(Some(ref d))) if *d == descriptor) {
        reap_spawned_daemon(child, &config.data_home, None).await;
        return Err(invalid());
    }
    let result = connect_and_validate_descriptor(&descriptor, config, Some(bundle), false).await;
    match result {
        Ok(Some(transport)) if [ADMISSION_QUERY, SCOPED_INPUT].iter().all(|domain|
            transport.initialize_result.capabilities.domains.iter().any(|s|s == *domain)) => {
            detach_spawned_daemon(child);
            Ok(transport)
        }
        failure => {
            reap_spawned_daemon(child, &config.data_home, None).await;
            Err(failure.err().unwrap_or_else(invalid))
        }
    }
}

async fn spawn_daemon_and_wait(
    binary: &Path,
    config: &LocalCoreClientConfig,
    previous_descriptor: Option<&DaemonDescriptor>,
) -> Result<(DaemonDescriptor, Option<tokio::process::Child>), LocalCoreError> {
    #[cfg(not(feature = "local-acceptance"))]
    fs::create_dir_all(&config.data_home).map_err(|err| LocalCoreError::Io {
        message: format!(
            "failed to create data_home {}: {err}",
            config.data_home.display()
        ),
    })?;

    enter(StartPhase::Launch);
    if is_daemon_lock_held(&config.data_home) {
        let wait = config.daemon_ready_timeout.min(Duration::from_secs(2));
        let until = Instant::now() + wait;
        loop {
            if let Some(candidate) = read_daemon_descriptor(&config.data_home).ok().flatten()
                && (previous_descriptor.is_none_or(|prev| !same_daemon(Some(&candidate), prev))
                    || Instant::now() >= until)
            {
                return Ok((candidate, None));
            }
            if !is_daemon_lock_held(&config.data_home) {
                break;
            }
            if Instant::now() >= until {
                return Err(LocalCoreError::Timeout {
                    method: "daemon.ready".into(),
                    timeout: wait,
                });
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }
    let mut child = spawn_daemon_process(binary, config)?;
    let child_pid = child.id();
    let mut ready_pipe = child.stdout.take().map(|stdout| {
        let reader = BufReader::new(stdout);
        (reader, Vec::<u8>::with_capacity(256))
    });
    let deadline = Instant::now() + config.daemon_ready_timeout;
    let mut child_exited_at: Option<Instant> = None;

    loop {
        if let Ok(Some(candidate)) = read_daemon_descriptor(&config.data_home) {
            let is_new = match previous_descriptor {
                Some(prev) => !same_daemon(Some(&candidate), prev),
                None => true,
            };
            if is_new {
                drop(ready_pipe);
                if child_pid.is_some_and(|pid| pid == candidate.pid) {
                    // Transfer ownership of the spawned child so the caller kills and
                    // reaps it if post-spawn verification or handshake fails.
                    return Ok((candidate, Some(child)));
                }
                if cfg!(feature = "local-acceptance") {
                    reap_spawned_daemon(child, &config.data_home, None).await;
                    return Err(LocalCoreError::BundleBindingInvalid {
                        message: "unexpected daemon owner".into(),
                    });
                }
                detach_spawned_daemon(child);
                return Ok((candidate, None));
            }
        }

        if child_exited_at.is_none() {
            match child.try_wait() {
                Ok(Some(_status)) => {
                    drop(ready_pipe);
                    ready_pipe = None;
                    check_offline_cutover_preflight(&config.data_home)?;
                    // Re-check descriptor immediately in case another concurrent
                    // client won the lifetime lock and just published readiness.
                    if let Ok(Some(candidate)) = read_daemon_descriptor(&config.data_home) {
                        let is_new = match previous_descriptor {
                            Some(prev) => !same_daemon(Some(&candidate), prev),
                            None => true,
                        };
                        if is_new {
                            return Ok((candidate, None));
                        }
                    }
                    if !is_daemon_lock_held(&config.data_home) {
                        // Brief grace window for concurrent starter handoff before reporting failure.
                        child_exited_at = Some(Instant::now());
                    }
                }
                Ok(None) => {}
                Err(err) => {
                    reap_spawned_daemon(child, &config.data_home, None).await;
                    return Err(LocalCoreError::SpawnFailed {
                        message: format!("failed checking spawned daemon status: {err}"),
                    });
                }
            }
        } else if let Some(exited_at) = child_exited_at
            && exited_at.elapsed() >= Duration::from_millis(250)
            && !is_daemon_lock_held(&config.data_home)
        {
            check_offline_cutover_preflight(&config.data_home)?;
            return Err(LocalCoreError::SpawnFailed {
                message: format!(
                    "spawned Peer Core daemon ({}) exited before publishing core-daemon.json",
                    binary.display()
                ),
            });
        }

        let now = Instant::now();
        if now >= deadline {
            drop(ready_pipe);
            let current_desc = read_daemon_descriptor(&config.data_home).ok().flatten();
            let same_as_child = current_desc
                .as_ref()
                .filter(|d| child_pid.is_some_and(|pid| pid == d.pid));
            reap_spawned_daemon(child, &config.data_home, same_as_child).await;
            check_offline_cutover_preflight(&config.data_home)?;
            return Err(LocalCoreError::Timeout {
                method: "daemon.ready".to_owned(),
                timeout: config.daemon_ready_timeout,
            });
        }

        let remaining = deadline.saturating_duration_since(now);
        let fallback_wait = remaining.min(DAEMON_POLL_INTERVAL);
        if let Some((reader, line_buf)) = ready_pipe.as_mut() {
            let woke = tokio::select! {
                res = reader.read_until(b'\n', line_buf) => Some(res),
                _ = tokio::time::sleep(fallback_wait) => None,
            };
            if let Some(res) = woke {
                // Whether we received the readiness line or EOF, close the pipe
                // immediately so the detached daemon can never block on stdout.
                let _ = res;
                drop(ready_pipe);
                ready_pipe = None;
            }
        } else {
            tokio::time::sleep(fallback_wait).await;
        }
    }
}

async fn verify_loaded(pid: u32, hash: &str) -> Result<(), LocalCoreError> {
    let expected = hash.to_owned();
    crate::verification::bounded(move || verify_loaded_process_cdhash(pid, &expected))
        .await
        .map_err(|_| {
            super::p01_bundle::log_binding_invalid("Process verification did not complete");
            LocalCoreError::BundleBindingInvalid {
                message: "Process verification did not complete".into(),
            }
        })?
}
async fn verify_bundle_handshake(
    bundle: &BundleIdentity,
    descriptor: &DaemonDescriptor,
    init: &InitializeResult,
) -> Result<(), LocalCoreError> {
    if init.pid != descriptor.pid {
        let message = format!(
            "daemon handshake PID {} does not match descriptor PID {}",
            init.pid, descriptor.pid
        );
        super::p01_bundle::log_binding_invalid(&message);
        return Err(LocalCoreError::BundleBindingInvalid { message });
    }
    if init.bound_cdhash.as_deref() != Some(bundle.native_cdhash.as_str()) {
        let message = "daemon did not echo verified boundCdhash matching P01 bundle".to_owned();
        super::p01_bundle::log_binding_invalid(&message);
        return Err(LocalCoreError::BundleBindingInvalid { message });
    }
    verify_loaded(descriptor.pid, &bundle.native_cdhash).await?;
    Ok(())
}

#[cfg(target_os = "macos")]
async fn retire_signed_daemon(
    copy: bool,
    d: &DaemonDescriptor,
    config: &LocalCoreClientConfig,
    bundle: &BundleIdentity,
) -> Result<(), LocalCoreError> {
    let mismatch = || LocalCoreError::BundleBindingInvalid {
        message: "BundleIdentityMismatch: signed handoff".into(),
    };
    let verify = || async {
        let (pid, team, hash) = (
            d.pid,
            config.macos_team_ou.clone(),
            bundle.native_cdhash.clone(),
        );
        let current = bundle.clone();
        let version = d.server_version.clone();
        crate::verification::bounded(move || {
            if copy {
                if super::p01_bundle::other_copy(pid, &current, &team, &version)? {
                    Ok(())
                } else {
                    Err(LocalCoreError::BundleBindingInvalid {
                        message: "Copy changed".into(),
                    })
                }
            } else {
                super::p01_bundle::verify_retiring_image(pid, &team, &hash)
            }
        })
        .await
        .map_err(|_| mismatch())?
    };
    if !is_daemon_lock_held(&config.data_home) || !unix_handoff::owns_unix_endpoint(d).await {
        return Err(mismatch());
    }
    verify().await?;
    // A signed retiring image can own the socket but be unresponsive.
    // Preserve that failure's phase without treating a failed authentication
    // or an unverifiable image as a retryable timeout.
    let transport_error = |err| match err {
        LocalCoreError::Timeout { .. } => err,
        _ => mismatch(),
    };
    let timeout = config.daemon_ready_timeout.min(config.request_timeout);
    let (read, writer) = connect_raw_transport(&d.endpoint, &d.transport, Some(d.pid), timeout)
        .await
        .map_err(transport_error)?;
    // No rebind or host capabilities on this channel. Never return it to the caller.
    let mut shutdown_config = LocalCoreClientConfig::new(&config.data_home);
    shutdown_config.client_name.clone_from(&config.client_name);
    let handshake = handshake_initialize(
        read,
        writer,
        &shutdown_config,
        Some(d.auth_token.clone()),
        None,
        timeout,
    )
    .await
    .map_err(transport_error)?;
    let current = read_daemon_descriptor(&config.data_home).ok().flatten();
    if handshake.initialize_result.pid != d.pid
        || handshake.initialize_result.server.version != d.server_version
        || !same_daemon(current.as_ref(), d)
        || !current
            .is_some_and(|c| c.endpoint == d.endpoint && c.server_version == d.server_version)
        || !is_daemon_lock_held(&config.data_home)
        || !unix_handoff::owns_unix_endpoint(d).await
    {
        return Err(mismatch());
    }
    verify().await?;
    if !send_authenticated_shutdown(handshake, copy, config.handoff_timeout)
        .await
        .map_err(transport_error)?
        || !wait_for_daemon_exit(&config.data_home, d, config.handoff_timeout).await
    {
        return Err(LocalCoreError::DaemonHandoffFailed {
            message: "Signed daemon did not retire".into(),
        });
    }
    Ok(())
}

#[cfg(all(test, target_os = "macos"))]
#[tokio::test]
#[ignore = "requires an isolated, signed peer-native fixture"]
async fn signed_same_version_handoff() {
    let home = tempfile::tempdir().unwrap();
    let binary = PathBuf::from(std::env::var_os("PEER_TEST_SIGNED_CORE").unwrap());
    let mut config = LocalCoreClientConfig::new(home.path());
    config.expected_version = Some(env!("CARGO_PKG_VERSION").into());
    let (d, spawned) = spawn_daemon_and_wait(&binary, &config, None).await.unwrap();
    if let Some(child) = spawned {
        detach_spawned_daemon(child);
    }
    let bundle = BundleIdentity {
        native_cdhash: "a".repeat(40),
        resources: home.path().into(),
        executable: binary,
    };
    config.macos_team_ou = "WRONGTEAM9".into();
    assert!(matches!(
        connect_and_validate_descriptor(&d, &config, Some(&bundle), true).await,
        Err(LocalCoreError::BundleBindingInvalid { .. })
    ));
    config.macos_team_ou = super::p01_bundle::DEFAULT_MACOS_TEAM_OU.into();
    let original_timeout = config.request_timeout;
    config.request_timeout = Duration::ZERO;
    assert!(matches!(
        connect_and_validate_descriptor(&d, &config, Some(&bundle), true).await,
        Err(LocalCoreError::Timeout { .. })
    ));
    assert!(same_daemon(
        read_daemon_descriptor(home.path()).unwrap().as_ref(),
        &d
    ));
    config.request_timeout = original_timeout;
    assert!(
        connect_and_validate_descriptor(&d, &config, Some(&bundle), true)
            .await
            .unwrap()
            .is_none()
    );
    assert!(read_daemon_descriptor(home.path()).unwrap().is_none());
}

async fn connect_and_validate_descriptor(
    descriptor: &DaemonDescriptor,
    config: &LocalCoreClientConfig,
    bundle: Option<&BundleIdentity>,
    allow_retire: bool,
) -> Result<Option<EstablishedTransport>, LocalCoreError> {
    let timing = std::env::var_os("PEER_NSH_START_TIMINGS").is_some();
    if let Some(bundle_id) = bundle {
        #[cfg(unix)]
        {
            let t = Instant::now();
            let owned = unix_handoff::owns_unix_endpoint(descriptor).await;
            if timing {
                eprintln!(
                    "START_TIMING owns_unix_endpoint_ms={:.2} ok={owned}",
                    t.elapsed().as_secs_f64() * 1000.0
                );
            }
            if !owned {
                let message = format!(
                    "daemon PID {} does not own endpoint {}",
                    descriptor.pid, descriptor.endpoint
                );
                super::p01_bundle::log_binding_invalid(&message);
                return Err(LocalCoreError::BundleBindingInvalid { message });
            }
        }
        let t_pre = Instant::now();
        let pre_res = verify_loaded(descriptor.pid, &bundle_id.native_cdhash).await;
        if timing {
            eprintln!(
                "START_TIMING verify_loaded_pre_ms={:.2} ok={}",
                t_pre.elapsed().as_secs_f64() * 1000.0,
                pre_res.is_ok()
            );
        }
        if let Err(mismatch) = pre_res {
            #[cfg(target_os = "macos")]
            if allow_retire
                && config.allow_version_handoff
                && !descriptor.auth_token.is_empty()
                && config.expected_version.as_deref().is_some_and(|expected| {
                    expected == descriptor.server_version
                        || daemon_version_is_older(&descriptor.server_version, expected)
                })
            {
                enter(StartPhase::Handoff);
                retire_signed_daemon(false, descriptor, config, bundle_id).await?;
                return Ok(None);
            }
            return Err(mismatch);
        }
        #[cfg(target_os = "macos")]
        if config.expected_version.as_deref() == Some(descriptor.server_version.as_str()) {
            let t_oc = Instant::now();
            let (pid, b, team, version) = (
                descriptor.pid,
                bundle_id.clone(),
                config.macos_team_ou.clone(),
                descriptor.server_version.clone(),
            );
            let copy = crate::verification::bounded(move || {
                super::p01_bundle::other_copy(pid, &b, &team, &version)
            })
            .await
            .map_err(|_| LocalCoreError::Timeout {
                method: "bundle".into(),
                timeout: Duration::from_secs(6),
            })??;
            if timing {
                eprintln!(
                    "START_TIMING other_copy_ms={:.2} copy={copy}",
                    t_oc.elapsed().as_secs_f64() * 1000.0
                );
            }
            if copy {
                if !allow_retire
                    || !config.allow_version_handoff
                    || descriptor.auth_token.is_empty()
                {
                    return Err(LocalCoreError::DaemonHandoffFailed {
                        message: "other_copy".into(),
                    });
                }
                enter(StartPhase::Handoff);
                retire_signed_daemon(true, descriptor, config, bundle_id)
                    .await
                    .map_err(|err| match err {
                        LocalCoreError::DaemonHandoffFailed { .. } => {
                            LocalCoreError::DaemonHandoffFailed {
                                message: "other_copy".into(),
                            }
                        }
                        other => other,
                    })?;
                return Ok(None);
            }
        }
    }

    enter(StartPhase::Handshake);
    let connect_timeout = config.daemon_ready_timeout.min(Duration::from_secs(3));
    let (read_half, writer_handle) = connect_raw_transport(
        &descriptor.endpoint,
        &descriptor.transport,
        #[cfg(target_os = "macos")]
        bundle.map(|_| descriptor.pid),
        connect_timeout,
    )
    .await?;

    let t_hs = Instant::now();
    let handshake = handshake_initialize(
        read_half,
        writer_handle,
        config,
        Some(descriptor.auth_token.clone()),
        bundle.cloned(),
        config.daemon_ready_timeout.min(config.request_timeout),
    )
    .await?;
    if timing {
        eprintln!(
            "START_TIMING handshake_ms={:.2}",
            t_hs.elapsed().as_secs_f64() * 1000.0
        );
    }

    if let Some(bundle_id) = bundle {
        let t_post = Instant::now();
        verify_bundle_handshake(bundle_id, descriptor, &handshake.initialize_result).await?;
        if timing {
            eprintln!(
                "START_TIMING verify_loaded_post_ms={:.2}",
                t_post.elapsed().as_secs_f64() * 1000.0
            );
        }
    }

    let actual_version = handshake.initialize_result.server.version.clone();
    let writer_guard_res = validate_memory_writer_guard(
        &config.data_home,
        &handshake.initialize_result,
        config.min_memory_writer_floor,
    );

    let version_mismatch = config
        .expected_version
        .as_deref()
        .is_some_and(|expected| expected != actual_version.as_str());

    if version_mismatch || writer_guard_res.is_err() {
        let should_retire = allow_retire
            && config.allow_version_handoff
            && (writer_guard_res.is_err()
                || config
                    .expected_version
                    .as_deref()
                    .is_some_and(|expected| daemon_version_is_older(&actual_version, expected)));

        if should_retire {
            retire_daemon(
                descriptor,
                &config.data_home,
                Some(handshake),
                config.handoff_timeout,
            )
            .await?;
            return Ok(None);
        }

        writer_guard_res?;
        if let Some(expected) = &config.expected_version {
            return Err(LocalCoreError::VersionMismatch {
                expected: expected.clone(),
                actual: actual_version,
            });
        }
    }

    Ok(Some(EstablishedTransport {
        reader: handshake.reader,
        writer_handle: handshake.writer_handle,
        descriptor: Some(descriptor.clone()),
        initialize_result: handshake.initialize_result,
        stdio_child: None,
        buffered_frames: handshake.buffered_frames,
    }))
}

pub(super) async fn connect_or_spawn_daemon(
    config: &LocalCoreClientConfig,
    bundle: Option<&BundleIdentity>,
) -> Result<EstablishedTransport, LocalCoreError> {
    check_offline_cutover_preflight(&config.data_home)?;

    let timing = std::env::var_os("PEER_NSH_START_TIMINGS").is_some();
    enter(StartPhase::Discovery);
    #[cfg(target_os = "macos")]
    let existing_descriptor = if bundle.is_some() {
        let t_disc = Instant::now();
        let home = config.data_home.clone();
        let res = tokio::task::spawn_blocking(move || crate::daemon::discover_signed(&home))
            .await
            .map_err(|err| {
                let message = format!("Daemon identity task failed: {err}");
                super::p01_bundle::log_binding_invalid(&message);
                LocalCoreError::BundleBindingInvalid { message }
            })?
            .map_err(|err| {
                let message = format!("Daemon identity unavailable: {err}");
                super::p01_bundle::log_binding_invalid(&message);
                LocalCoreError::BundleBindingInvalid { message }
            })?;
        if timing {
            eprintln!(
                "START_TIMING discover_signed_ms={:.2} found={}",
                t_disc.elapsed().as_secs_f64() * 1000.0,
                res.is_some()
            );
        }
        res
    } else {
        read_daemon_descriptor(&config.data_home).ok().flatten()
    };
    #[cfg(not(target_os = "macos"))]
    let existing_descriptor = read_daemon_descriptor(&config.data_home).ok().flatten();

    if let Some(existing) = existing_descriptor.as_ref() {
        match connect_and_validate_descriptor(existing, config, bundle, true).await {
            Ok(Some(established)) => return Ok(established),
            Ok(None) => {
                // Older daemon was gracefully retired; fall through to spawn successor.
            }
            Err(err @ LocalCoreError::OfflineCutoverRequired { .. })
            | Err(err @ LocalCoreError::BundleBindingInvalid { .. })
            | Err(err @ LocalCoreError::VersionMismatch { .. })
            | Err(err @ LocalCoreError::MemoryWriterFloorUnsupported { .. })
            | Err(err @ LocalCoreError::DaemonHandoffFailed { .. }) => {
                return Err(err);
            }
            Err(err) => {
                let is_shutting_down = matches!(
                    &err,
                    LocalCoreError::Rpc(rpc) if rpc.code == CODE_SHUTTING_DOWN
                );
                let is_timeout = matches!(&err, LocalCoreError::Timeout { .. });
                let is_older = config.expected_version.as_deref().is_some_and(|expected| {
                    daemon_version_is_older(&existing.server_version, expected)
                });

                if is_shutting_down {
                    let _ =
                        wait_for_daemon_exit(&config.data_home, existing, config.handoff_timeout)
                            .await;
                } else if is_timeout && is_older && config.allow_version_handoff {
                    retire_daemon(existing, &config.data_home, None, config.handoff_timeout)
                        .await?;
                } else {
                    // The writer still owns this generation. Never re-issue a full
                    // handshake to the very descriptor that just timed out.
                    if is_daemon_lock_held(&config.data_home) {
                        enter(StartPhase::Handoff);
                        let limit =
                            Instant::now() + config.handoff_timeout.min(Duration::from_secs(2));
                        while is_daemon_lock_held(&config.data_home) {
                            if let Ok(Some(next)) = read_daemon_descriptor(&config.data_home)
                                && !same_daemon(Some(&next), existing)
                            {
                                break;
                            }
                            if Instant::now() >= limit {
                                return Err(err);
                            }
                            tokio::time::sleep(Duration::from_millis(10)).await;
                        }
                    }
                    #[cfg(target_os = "macos")]
                    if bundle.is_some() {
                        return Err(err);
                    }
                    cleanup_stale_descriptor(&config.data_home, existing);
                }
            }
        }
    }

    // Re-check whether a concurrent client already started a successor daemon.
    if let Ok(Some(successor)) = read_daemon_descriptor(&config.data_home)
        && existing_descriptor
            .as_ref()
            .is_none_or(|prev| !same_daemon(Some(&successor), prev))
        && let Ok(Some(established)) =
            connect_and_validate_descriptor(&successor, config, bundle, false).await
    {
        return Ok(established);
    }

    let binary = resolve_binary_path(config)?;
    let mut last_err: Option<LocalCoreError> = None;

    // Bounded retry loop handles brief multi-client startup races cleanly.
    for attempt in 0..3u32 {
        if attempt > 0 {
            let backoff = Duration::from_millis(50u64.saturating_mul(u64::from(attempt)));
            tokio::time::sleep(backoff).await;
            if let Ok(Some(candidate)) = read_daemon_descriptor(&config.data_home)
                && let Ok(Some(established)) =
                    connect_and_validate_descriptor(&candidate, config, bundle, false).await
            {
                return Ok(established);
            }
        }

        if attempt > 0 && is_daemon_lock_held(&config.data_home) {
            break;
        }
        let t_spawn = Instant::now();
        let (descriptor, spawned_child) =
            match spawn_daemon_and_wait(&binary, config, existing_descriptor.as_ref()).await {
                Ok(pair) => pair,
                Err(err @ LocalCoreError::Timeout { .. })
                    if is_daemon_lock_held(&config.data_home) =>
                {
                    return Err(err);
                }
                Err(err @ LocalCoreError::OfflineCutoverRequired { .. }) => return Err(err),
                Err(err) => {
                    last_err = Some(err);
                    continue;
                }
            };
        if timing {
            eprintln!(
                "START_TIMING spawn_daemon_ms={:.2} pid={} owned_child={}",
                t_spawn.elapsed().as_secs_f64() * 1000.0,
                descriptor.pid,
                spawned_child.is_some()
            );
        }

        match connect_and_validate_descriptor(&descriptor, config, bundle, false).await {
            Ok(Some(established)) => {
                if let Some(child) = spawned_child {
                    detach_spawned_daemon(child);
                }
                return Ok(established);
            }
            Ok(None) => {
                if let Some(child) = spawned_child {
                    reap_spawned_daemon(child, &config.data_home, Some(&descriptor)).await;
                }
                last_err = Some(LocalCoreError::DaemonHandoffFailed {
                    message: "newly spawned daemon did not satisfy initialization checks"
                        .to_owned(),
                });
            }
            Err(err @ LocalCoreError::OfflineCutoverRequired { .. })
            | Err(err @ LocalCoreError::BundleBindingInvalid { .. })
            | Err(err @ LocalCoreError::VersionMismatch { .. })
            | Err(err @ LocalCoreError::MemoryWriterFloorUnsupported { .. }) => {
                if let Some(child) = spawned_child {
                    reap_spawned_daemon(child, &config.data_home, Some(&descriptor)).await;
                }
                return Err(err);
            }
            Err(err) => {
                if let Some(child) = spawned_child {
                    reap_spawned_daemon(child, &config.data_home, Some(&descriptor)).await;
                }
                last_err = Some(err);
            }
        }
    }

    Err(last_err.unwrap_or_else(|| LocalCoreError::SpawnFailed {
        message: "unable to start and connect to Peer Core daemon".to_owned(),
    }))
}

#[cfg(not(feature = "local-acceptance"))]
pub(super) async fn spawn_stdio_and_initialize(
    config: &LocalCoreClientConfig,
    bundle: Option<&BundleIdentity>,
) -> Result<EstablishedTransport, LocalCoreError> {
    check_offline_cutover_preflight(&config.data_home)?;
    let binary = resolve_binary_path(config)?;
    fs::create_dir_all(&config.data_home).map_err(|err| LocalCoreError::Io {
        message: format!(
            "failed to create data_home {}: {err}",
            config.data_home.display()
        ),
    })?;

    let mut cmd = tokio::process::Command::new(&binary);
    cmd.args(["core", "--stdio"])
        .env("PEER_AGENT_HOME", &config.data_home)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    for (k, v) in &config.extra_env {
        cmd.env(k, v);
    }
    #[cfg(windows)]
    {
        cmd.creation_flags(CREATE_NO_WINDOW);
    }

    let mut child = cmd.spawn().map_err(|err| LocalCoreError::SpawnFailed {
        message: format!("failed to spawn {} core --stdio: {err}", binary.display()),
    })?;

    let Some(stdin) = child.stdin.take() else {
        let _ = child.start_kill();
        let _ = child.wait().await;
        return Err(LocalCoreError::SpawnFailed {
            message: "spawned peer-native --stdio missing stdin pipe".to_owned(),
        });
    };
    let Some(stdout) = child.stdout.take() else {
        let _ = child.start_kill();
        let _ = child.wait().await;
        return Err(LocalCoreError::SpawnFailed {
            message: "spawned peer-native --stdio missing stdout pipe".to_owned(),
        });
    };
    let captured_cutover: Arc<Mutex<Option<(String, String)>>> = Arc::new(Mutex::new(None));
    if let Some(stderr) = child.stderr.take() {
        let cutover_slot = Arc::clone(&captured_cutover);
        tokio::spawn(async move {
            let mut reader = BufReader::new(stderr);
            let mut buf = Vec::new();
            loop {
                buf.clear();
                match reader.read_until(b'\n', &mut buf).await {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {
                        let limited = if buf.len() > STDIO_STDERR_LINE_LIMIT {
                            &buf[..STDIO_STDERR_LINE_LIMIT]
                        } else {
                            &buf
                        };
                        let line = String::from_utf8_lossy(limited);
                        if let Some(found) = parse_offline_cutover_line(&line)
                            && let Ok(mut guard) = cutover_slot.lock()
                            && guard.is_none()
                        {
                            *guard = Some(found);
                        }
                    }
                }
            }
        });
    }

    let writer_handle = FrameWriterHandle::spawn(stdin);
    let handshake_res = handshake_initialize(
        Box::pin(stdout),
        writer_handle,
        config,
        None,
        bundle.cloned(),
        config.request_timeout,
    )
    .await;

    let handshake = match handshake_res {
        Ok(hs) => hs,
        Err(err) => {
            // Give stderr drain a tiny moment to observe a cutover record if the process exited.
            tokio::time::sleep(Duration::from_millis(25)).await;
            let _ = child.start_kill();
            let _ = child.wait().await;
            if let Ok(guard) = captured_cutover.lock()
                && let Some((code, message)) = guard.clone()
            {
                return Err(LocalCoreError::OfflineCutoverRequired { code, message });
            }
            check_offline_cutover_preflight(&config.data_home)?;
            return Err(err);
        }
    };

    if let Err(err) = validate_memory_writer_guard(
        &config.data_home,
        &handshake.initialize_result,
        config.min_memory_writer_floor,
    ) {
        let _ = child.start_kill();
        let _ = child.wait().await;
        return Err(err);
    }

    if let Some(expected) = &config.expected_version
        && handshake.initialize_result.server.version != *expected
    {
        let actual = handshake.initialize_result.server.version.clone();
        let _ = child.start_kill();
        let _ = child.wait().await;
        return Err(LocalCoreError::VersionMismatch {
            expected: expected.clone(),
            actual,
        });
    }

    Ok(EstablishedTransport {
        reader: handshake.reader,
        writer_handle: handshake.writer_handle,
        descriptor: None,
        initialize_result: handshake.initialize_result,
        stdio_child: Some(child),
        buffered_frames: handshake.buffered_frames,
    })
}

#[cfg(unix)]
pub(crate) mod unix_handoff {
    use super::*;
    use sha2::{Digest, Sha256};
    use std::{os::unix::fs::OpenOptionsExt, process::Command};

    pub(crate) async fn is_unix_process_gone(pid: u32) -> bool {
        if pid == 0 {
            return true;
        }
        #[cfg(target_os = "linux")]
        {
            !Path::new("/proc").join(pid.to_string()).exists()
        }
        #[cfg(not(target_os = "linux"))]
        {
            tokio::task::spawn_blocking(move || {
                let pid_str = pid.to_string();
                match Command::new("/bin/kill")
                    .args(["-0", &pid_str])
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .status()
                {
                    Ok(status) => !status.success(),
                    Err(_) => false,
                }
            })
            .await
            .unwrap_or(false)
        }
    }

    /// Strictly verifies that `descriptor.pid` is a `peer-native core --daemon` process
    /// whose start timestamp matches `descriptor.started_at`.
    pub(crate) fn verify_unix_daemon_identity_sync(
        descriptor: &DaemonDescriptor,
    ) -> Option<String> {
        if descriptor.pid == 0 || descriptor.pid == std::process::id() {
            return None;
        }
        let pid_str = descriptor.pid.to_string();

        #[cfg(target_os = "linux")]
        {
            let proc_dir = PathBuf::from(format!("/proc/{}", descriptor.pid));
            let exe = fs::read_link(proc_dir.join("exe")).ok()?;
            let exe_name = exe.file_name()?.to_str()?;
            let exe_clean = exe_name.strip_suffix(" (deleted)").unwrap_or(exe_name);
            if exe_clean != "peer-native" {
                return None;
            }
            let cmdline = fs::read_to_string(proc_dir.join("cmdline")).ok()?;
            let mut parts = cmdline.split('\0');
            let argv0 = parts.next()?;
            let cmd = parts.next()?;
            let mode = parts.next()?;
            let trailing = parts.next()?;
            if Path::new(argv0).file_name().and_then(|n| n.to_str()) != Some("peer-native")
                || cmd != "core"
                || mode != "--daemon"
                || !trailing.is_empty()
                || parts.next().is_some()
            {
                return None;
            }
            let ps_out = Command::new("/bin/ps")
                .args(["-p", &pid_str, "-o", "lstart="])
                .env("LC_ALL", "C")
                .env("TZ", "UTC")
                .output()
                .ok()?;
            if !ps_out.status.success() {
                return None;
            }
            let started = String::from_utf8_lossy(&ps_out.stdout);
            if !matches_recorded_start(started.trim(), &descriptor.started_at) {
                return None;
            }
            let stat = fs::read_to_string(proc_dir.join("stat")).ok()?;
            let after_comm = stat.rsplit_once(") ")?.1;
            let start_ticks = after_comm.split_whitespace().nth(19)?;
            if !start_ticks.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            Some(start_ticks.to_owned())
        }

        #[cfg(not(target_os = "linux"))]
        {
            let output = Command::new("/bin/ps")
                .args([
                    "-ww", "-p", &pid_str, "-o", "lstart=", "-o", "ucomm=", "-o", "args=",
                ])
                .env("LC_ALL", "C")
                .env("TZ", "UTC")
                .output()
                .ok()?;
            if !output.status.success() {
                return None;
            }
            let identity = String::from_utf8_lossy(&output.stdout).trim().to_owned();
            if identity.len() < 25 {
                return None;
            }
            let (Some(lstart), Some(rest)) = (identity.get(..24), identity.get(24..)) else {
                return None;
            };
            if !matches_recorded_start(lstart, &descriptor.started_at) {
                return None;
            }
            let rest = rest.trim_start();
            let (ucomm, args) = rest.split_once(char::is_whitespace)?;
            if ucomm != "peer-native" {
                return None;
            }
            let argv0 = args.trim().strip_suffix(" core --daemon")?;
            if argv0 != "peer-native" && !argv0.ends_with("/peer-native") {
                return None;
            }
            Some(identity)
        }
    }

    /// Verifies that `descriptor.pid` owns the Unix domain socket `descriptor.endpoint`.
    pub(crate) async fn owns_unix_endpoint(descriptor: &DaemonDescriptor) -> bool {
        let pid = descriptor.pid;
        let endpoint = descriptor.endpoint.clone();
        tokio::task::spawn_blocking(move || owns_unix_endpoint_sync(pid, &endpoint))
            .await
            .unwrap_or(false)
    }

    pub(crate) fn owns_unix_endpoint_sync(pid: u32, endpoint: &str) -> bool {
        if pid == 0 || endpoint.trim().is_empty() {
            return false;
        }
        #[cfg(target_os = "linux")]
        {
            let Ok(table) = fs::read_to_string("/proc/net/unix") else {
                return false;
            };
            let mut inodes = std::collections::HashSet::new();
            for line in table.lines().skip(1) {
                let cols: Vec<&str> = line.split_whitespace().collect();
                if cols.len() >= 8
                    && cols[3] == "00010000"
                    && cols[4] == "0001"
                    && cols[5] == "01"
                    && cols[7] == endpoint
                {
                    inodes.insert(format!("socket:[{}]", cols[6]));
                }
            }
            if inodes.is_empty() {
                return false;
            }
            let fd_dir = PathBuf::from(format!("/proc/{pid}/fd"));
            let Ok(entries) = fs::read_dir(fd_dir) else {
                return false;
            };
            for entry in entries.flatten() {
                if let Ok(target) = fs::read_link(entry.path())
                    && let Some(target_str) = target.to_str()
                    && inodes.contains(target_str)
                {
                    return true;
                }
            }
            false
        }

        #[cfg(not(target_os = "linux"))]
        {
            let pid_str = pid.to_string();
            // The endpoint is a path, not display text. Without a locale
            // lsof emits hex escapes for non-ASCII names. Do not unescape
            // untrusted output or change the desktop process's locale.
            let mut child = match Command::new("/usr/sbin/lsof")
                .env("LC_ALL", "en_US.UTF-8")
                .args(["-nP", "-a", "-p", &pid_str, "-U", "-Fn"])
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .spawn()
            {
                Ok(child) => child,
                Err(_) => return false,
            };
            let start = Instant::now();
            let status = loop {
                match child.try_wait() {
                    Ok(Some(status)) => break status,
                    Ok(None) if start.elapsed() < Duration::from_secs(3) => {
                        std::thread::sleep(Duration::from_millis(5));
                    }
                    _ => {
                        let _ = child.kill();
                        let _ = child.wait();
                        return false;
                    }
                }
            };
            if !status.success() {
                return false;
            }
            let mut buf = Vec::new();
            if let Some(stdout) = child.stdout.take()
                && stdout.take(1_048_576).read_to_end(&mut buf).is_err()
            {
                return false;
            }
            let target = format!("n{endpoint}");
            let target_typed = format!("{target} type=");
            buf.split(|b| *b == b'\n')
                .any(|line| line == target.as_bytes() || line.starts_with(target_typed.as_bytes()))
        }
    }

    #[cfg(all(test, target_os = "macos"))]
    #[test]
    fn matches_only_owned_unicode_socket() {
        use std::os::unix::net::UnixListener;
        let dir = tempfile::tempdir().unwrap();
        let endpoint = dir.path().canonicalize().unwrap().join("本地 服务.sock");
        let pid = std::process::id();
        let listener = UnixListener::bind(&endpoint).unwrap();
        let path = endpoint.to_str().unwrap();
        assert!(owns_unix_endpoint_sync(pid, path));
        assert!(!owns_unix_endpoint_sync(pid, &format!("{path}.other")));
        assert!(!owns_unix_endpoint_sync(0, path));
        drop(listener);
        assert!(!owns_unix_endpoint_sync(pid, path));
    }

    struct ClaimFileGuard(PathBuf);

    impl Drop for ClaimFileGuard {
        fn drop(&mut self) {
            let _ = fs::remove_file(&self.0);
        }
    }

    pub(super) async fn signal_verified_unix_daemon(
        descriptor: &DaemonDescriptor,
        data_home: &Path,
        authenticated: bool,
        handoff_timeout: Duration,
    ) -> Result<bool, LocalCoreError> {
        let current = read_daemon_descriptor(data_home).ok().flatten();
        if !same_daemon(current.as_ref(), descriptor) {
            return Ok(false);
        }

        let desc_clone = descriptor.clone();
        let first_id =
            tokio::task::spawn_blocking(move || verify_unix_daemon_identity_sync(&desc_clone))
                .await
                .ok()
                .flatten();
        let Some(first_id) = first_id else {
            return Ok(false);
        };
        if !authenticated && !owns_unix_endpoint(descriptor).await {
            return Ok(false);
        }

        let desc_clone = descriptor.clone();
        let second_id =
            tokio::task::spawn_blocking(move || verify_unix_daemon_identity_sync(&desc_clone))
                .await
                .ok()
                .flatten();
        let current = read_daemon_descriptor(data_home).ok().flatten();
        if second_id.as_deref() != Some(first_id.as_str())
            || !same_daemon(current.as_ref(), descriptor)
            || current.as_ref().is_none_or(|c| {
                c.server_version != descriptor.server_version || c.endpoint != descriptor.endpoint
            })
        {
            return Ok(false);
        }

        let mut hasher = Sha256::new();
        hasher.update(descriptor.auth_token.as_bytes());
        let digest = format!("{:x}", hasher.finalize());
        let short_digest = digest.get(..24).unwrap_or(digest.as_str());
        let claim_path = data_home.join(format!(
            ".core-daemon-sigterm-{}-{short_digest}",
            descriptor.pid
        ));
        match OpenOptions::new()
            .create_new(true)
            .write(true)
            .mode(0o600)
            .open(&claim_path)
        {
            Ok(_) => {}
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => return Ok(false),
            Err(err) => {
                return Err(LocalCoreError::DaemonHandoffFailed {
                    message: format!("failed to create daemon handoff claim file: {err}"),
                });
            }
        }
        let _claim_guard = ClaimFileGuard(claim_path);

        if !same_daemon(
            read_daemon_descriptor(data_home).ok().flatten().as_ref(),
            descriptor,
        ) || is_unix_process_gone(descriptor.pid).await
        {
            return Ok(true);
        }

        let pid = descriptor.pid;
        let kill_ok = tokio::task::spawn_blocking(move || {
            let pid_str = pid.to_string();
            Command::new("/bin/kill")
                .args(["-TERM", &pid_str])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .is_ok_and(|s| s.success())
        })
        .await
        .unwrap_or(false);

        if !kill_ok && !is_unix_process_gone(descriptor.pid).await {
            return Ok(false);
        }

        Ok(wait_for_daemon_exit(data_home, descriptor, handoff_timeout).await)
    }
}

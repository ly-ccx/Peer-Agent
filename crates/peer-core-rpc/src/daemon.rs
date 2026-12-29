//! Cross-platform local shared Peer Core daemon (`peer core --daemon`).
//!
//! Binds an owner-only local IPC endpoint (`0600` Unix Domain Socket on macOS/Linux;
//! owner-restricted Named Pipe on Windows) and writes `<data_home>/core-daemon.json`
//! (`0600` on Unix) containing a per-instance random `authToken` so Desktop and CLI
//! share one live `CoreEngine` and `ProjectHostRuntime` without lease contention.

#[cfg(unix)]
mod settings_recovery;
#[cfg(all(test, target_os = "macos", any(feature = "local-acceptance", feature = "local-daily")))]
pub(crate) mod test_host;
#[cfg(feature = "local-acceptance")]
pub(crate) mod acceptance;
#[cfg(feature = "local-acceptance")]
pub use acceptance::destination as check_acceptance_destination;

use crate::{
    client::DaemonClient,
    server::{CoreEngine, CoreServerConfig, DaemonRuntimeMeta},
};
use peer_project_agent::{now_iso, sha256_json};
use peer_runtime::CancellationToken;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::{
    fs::{self, File, OpenOptions},
    io::{self, Write},
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};
use tokio::task::JoinSet;

const DESCRIPTOR_VERSION: u32 = 1;
const DESCRIPTOR_FILENAME: &str = "core-daemon.json";
#[cfg(unix)]
const MAX_UNIX_SOCKET_BYTES: usize = 96;
const SHUTDOWN_DRAIN_TIMEOUT: Duration = Duration::from_secs(2);

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct DaemonDescriptor {
    pub version: u32,
    pub pid: u32,
    pub server_version: String,
    pub transport: String,
    pub endpoint: String,
    pub auth_token: String,
    pub started_at: String,
}

#[derive(Debug, Clone, Default)]
pub struct DaemonOptions {
    pub socket_override: Option<PathBuf>,
    // Observe only the engine actually built by serve_daemon. No client slot,
    // initialization result or lifetime extension is supplied by the observer.
    #[cfg(all(test, any(feature = "local-acceptance", feature = "local-daily")))]
    handler_ready: Option<tokio::sync::mpsc::UnboundedSender<std::sync::Weak<CoreEngine>>>,
}

pub type DaemonReadyCallback = Box<dyn FnOnce(&DaemonDescriptor) + Send>;

pub fn daemon_descriptor_path(data_home: &Path) -> PathBuf {
    data_home.join(DESCRIPTOR_FILENAME)
}

pub fn read_daemon_descriptor(data_home: &Path) -> io::Result<Option<DaemonDescriptor>> {
    let path = daemon_descriptor_path(data_home);
    match fs::read_to_string(&path) {
        Ok(raw) => {
            let parsed: DaemonDescriptor = serde_json::from_str(&raw).map_err(|err| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("invalid daemon descriptor {}: {err}", path.display()),
                )
            })?;
            if parsed.version != DESCRIPTOR_VERSION
                || parsed.endpoint.trim().is_empty()
                || parsed.auth_token.trim().is_empty()
            {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("incomplete daemon descriptor {}", path.display()),
                ));
            }
            Ok(Some(parsed))
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(err),
    }
}

pub fn resolve_daemon_endpoint(
    data_home: &Path,
    socket_override: Option<&Path>,
) -> io::Result<(String, String)> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;

        let path = if let Some(override_path) = socket_override {
            if let Some(parent) = override_path.parent()
                && !parent.as_os_str().is_empty()
            {
                fs::create_dir_all(parent)?;
            }
            override_path.to_path_buf()
        } else {
            let run_dir = data_home.join("run");
            let candidate = run_dir.join("core.sock");
            let bytes = candidate.as_os_str().as_encoded_bytes();
            if bytes.len() <= MAX_UNIX_SOCKET_BYTES {
                fs::create_dir_all(&run_dir)?;
                fs::set_permissions(&run_dir, fs::Permissions::from_mode(0o700))?;
                candidate
            } else {
                let canonical =
                    fs::canonicalize(data_home).unwrap_or_else(|_| data_home.to_path_buf());
                let digest = sha256_json(&json!(canonical.to_string_lossy().as_ref()));
                PathBuf::from(format!("/tmp/peer-core-{}.sock", &digest[..16]))
            }
        };
        Ok(("unix".to_owned(), path.to_string_lossy().into_owned()))
    }

    #[cfg(windows)]
    {
        let pipe_name = if let Some(override_path) = socket_override {
            override_path.to_string_lossy().into_owned()
        } else {
            let canonical = fs::canonicalize(data_home).unwrap_or_else(|_| data_home.to_path_buf());
            let digest = sha256_json(&json!(canonical.to_string_lossy().as_ref()));
            format!(r"\\.\pipe\peer-core-{}", &digest[..16])
        };
        Ok(("named_pipe".to_owned(), pipe_name))
    }
}

fn write_daemon_descriptor_atomic(
    data_home: &Path,
    descriptor: &DaemonDescriptor,
) -> io::Result<PathBuf> {
    fs::create_dir_all(data_home)?;
    let target = daemon_descriptor_path(data_home);
    let tmp = data_home.join(format!(
        "core-daemon.{}.{}.tmp",
        std::process::id(),
        uuid::Uuid::new_v4().simple()
    ));
    let payload = serde_json::to_vec_pretty(descriptor)
        .map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err))?;

    #[cfg(unix)]
    let mut file = {
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        let f = OpenOptions::new()
            .create_new(true)
            .write(true)
            .mode(0o600)
            .open(&tmp)?;
        let _ = fs::set_permissions(&tmp, fs::Permissions::from_mode(0o600));
        f
    };

    #[cfg(not(unix))]
    let mut file = OpenOptions::new().create_new(true).write(true).open(&tmp)?;

    let write_res = (|| -> io::Result<()> {
        file.write_all(&payload)?;
        file.write_all(b"\n")?;
        file.sync_all()?;
        Ok(())
    })();
    drop(file);
    if let Err(err) = write_res {
        let _ = fs::remove_file(&tmp);
        return Err(err);
    }
    if let Err(err) = fs::rename(&tmp, &target) {
        let _ = fs::remove_file(&tmp);
        return Err(err);
    }
    Ok(target)
}

#[cfg(target_os = "macos")]
pub(crate) fn discover_signed(home: &Path) -> io::Result<Option<DaemonDescriptor>> {
    use std::os::unix::fs::{FileTypeExt, MetadataExt};
    let bad = || io::Error::new(io::ErrorKind::PermissionDenied, "unsafe daemon artifacts");
    let root = fs::metadata(home)?;
    let safe = |path: &Path, socket: bool, mask: u32| -> io::Result<Option<fs::Metadata>> {
        match fs::symlink_metadata(path) {
            Ok(m)
                if m.uid() == root.uid()
                    && m.mode() & mask == 0
                    && m.nlink() == 1
                    && (if socket {
                        m.file_type().is_socket()
                    } else {
                        m.is_file()
                    }) =>
            {
                Ok(Some(m))
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            _ => Err(bad()),
        }
    };
    let file = daemon_descriptor_path(home);
    let Some(original) = safe(&file, false, 0o077)? else {
        return Ok(None);
    };
    let Some(d) = read_daemon_descriptor(home)? else {
        return Ok(None);
    };
    let lock = home.join(".core-daemon.lock");
    safe(&lock, false, 0o022)?;
    let expected = home.join("run/core.sock");
    let expected = if expected.as_os_str().as_encoded_bytes().len() <= MAX_UNIX_SOCKET_BYTES {
        match fs::symlink_metadata(home.join("run")) {
            Ok(m) if m.is_dir() && m.uid() == root.uid() && m.mode() & 0o022 == 0 => (),
            Err(e) if e.kind() == io::ErrorKind::NotFound => (),
            _ => return Err(bad()),
        }
        expected
    } else {
        let digest = sha256_json(&json!(home.canonicalize()?.to_string_lossy().as_ref()));
        PathBuf::from(format!("/tmp/peer-core-{}.sock", &digest[..16]))
    };
    if d.transport != "unix"
        || d.endpoint != expected.to_string_lossy()
        || d.pid == 0
        || d.pid > i32::MAX as u32
    {
        return Err(bad());
    }
    // The live-lock path must not authorize a descriptor copied from a
    // different data home. Validate its endpoint before any handshake.
    safe(&expected, true, 0o077)?;
    let held = match lock_daemon_lifetime(home) {
        Ok(file) => file,
        Err(e) if e.kind() == io::ErrorKind::AddrInUse => return Ok(Some(d)),
        Err(e) => return Err(e),
    };
    let same = || -> io::Result<bool> {
        Ok(safe(&lock, false, 0o022)?.is_some_and(|m| {
            held.metadata()
                .is_ok_and(|h| h.ino() == m.ino() && h.dev() == m.dev())
        }) && safe(&file, false, 0o077)?
            .is_some_and(|m| m.dev() == original.dev() && m.ino() == original.ino())
            && read_daemon_descriptor(home)?.as_ref() == Some(&d))
    };
    if !same()? {
        return Err(bad());
    }
    if let Some(socket) = safe(&expected, true, 0o077)? {
        let probe = socket2::Socket::new(socket2::Domain::UNIX, socket2::Type::STREAM, None)?;
        probe.set_nonblocking(true)?;
        match probe.connect(&socket2::SockAddr::unix(&expected)?) {
            Ok(()) => return Ok(Some(d)),
            Err(e) if e.kind() == io::ErrorKind::ConnectionRefused => (),
            Err(e) => return Err(e),
        }
        if !same()?
            || !safe(&expected, true, 0o077)?
                .is_some_and(|m| m.ino() == socket.ino() && m.dev() == socket.dev())
        {
            return Err(bad());
        }
    }
    if !peer_store::pid_is_dead(d.pid as i32) || !same()? {
        return Err(bad());
    }
    remove_inactive_socket(&expected)?;
    if !same()? {
        return Err(bad());
    }
    fs::remove_file(file)?;
    Ok(None)
}

// Watch the original vnode, not the application directory. Moving an
// intact bundle keeps its link count and never initiates retirement.
#[cfg(target_os = "macos")]
fn watch_loaded_image(engine: &Arc<CoreEngine>) {
    use kqueue::{EventFilter, FilterFlag, Watcher};
    use std::os::unix::fs::MetadataExt;
    let Some(path) = std::env::current_exe()
        .ok()
        .filter(|p| p.ends_with("Contents/Resources/bin/peer-native"))
    else {
        return;
    };
    let Ok(original) = File::open(&path) else {
        return;
    };
    let Ok(mut watcher) = Watcher::new() else {
        return;
    };
    if watcher
        .add_filename(
            &path,
            EventFilter::EVFILT_VNODE,
            FilterFlag::NOTE_DELETE
                | FilterFlag::NOTE_REVOKE
                | FilterFlag::NOTE_WRITE
                | FilterFlag::NOTE_LINK
                | FilterFlag::NOTE_RENAME,
        )
        .is_err()
        || watcher.watch().is_err()
    {
        return;
    }
    let Ok(queue) = tokio::io::unix::AsyncFd::with_interest(watcher, tokio::io::Interest::READABLE)
    else {
        return;
    };
    let Ok(start) = original.metadata() else {
        return;
    };
    let core = engine.clone();
    tokio::spawn(async move {
        loop {
            let mut guard = tokio::select! {
                _=core.shutdown.cancelled()=>return,
                result=queue.readable()=>match result{Ok(g)=>g,Err(_)=>return}
            };
            while queue.get_ref().poll(None).is_some() {}
            guard.clear_ready();
            if original.metadata().is_ok_and(|m| {
                m.nlink() == 0
                    || m.len() != start.len()
                    || m.modified().ok() != start.modified().ok()
            }) || fs::metadata(&path)
                .is_ok_and(|m| m.ino() != start.ino() || m.dev() != start.dev())
            {
                if core.retire_if_idle(0).await {
                    core.shutdown.cancel()
                }
                return;
            }
        }
    });
}

pub fn cleanup_stale_descriptor(data_home: &Path, existing: &DaemonDescriptor) {
    if let Ok(_lock) = lock_daemon_lifetime(data_home) {
        let _ = remove_stale_artifacts(data_home, existing);
    }
}

pub(crate) use peer_store::matter::v10::cutover::lock_daemon_lifetime;

pub(crate) fn matter_service_guard(home: &Path) -> io::Result<File> {
    use peer_store::matter::v10::{Error, MatterKernelV10};
    MatterKernelV10::service_guard(home).map_err(|error| match error {
        Error::Version(version @ 0..=9) => io::Error::new(
            io::ErrorKind::Unsupported,
            serde_json::json!({"code":"offline_cutover_required","userVersion":version})
                .to_string(),
        ),
        Error::Io(e) => e,
        _ => io::Error::new(io::ErrorKind::InvalidData, "matter_database_unavailable"),
    })
}

fn matches_descriptor(data_home: &Path, expected: &DaemonDescriptor) -> bool {
    read_daemon_descriptor(data_home)
        .ok()
        .flatten()
        .is_some_and(|cur| &cur == expected)
}

#[cfg(unix)]
fn remove_inactive_socket(path: &Path) -> io::Result<()> {
    use std::os::unix::fs::FileTypeExt;

    let meta = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(err) => return Err(err),
    };
    if !meta.file_type().is_socket() {
        return Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "daemon endpoint is not a socket",
        ));
    }
    let probe = socket2::Socket::new(socket2::Domain::UNIX, socket2::Type::STREAM, None)?;
    probe.set_nonblocking(true)?;
    match probe.connect(&socket2::SockAddr::unix(path)?) {
        Ok(_) => Err(io::Error::new(
            io::ErrorKind::AddrInUse,
            "peer core daemon is already running",
        )),
        Err(err) if err.kind() == io::ErrorKind::ConnectionRefused => fs::remove_file(path),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(err),
    }
}

fn remove_stale_artifacts(data_home: &Path, existing: &DaemonDescriptor) -> io::Result<()> {
    if !matches_descriptor(data_home, existing) {
        return Ok(());
    }
    #[cfg(unix)]
    if existing.transport == "unix" {
        remove_inactive_socket(Path::new(&existing.endpoint))?;
    }
    #[cfg(windows)]
    if existing.transport == "named_pipe" {
        match OpenOptions::new()
            .read(true)
            .write(true)
            .open(&existing.endpoint)
        {
            Err(err) if err.kind() == io::ErrorKind::NotFound => {}
            _ => {
                return Err(io::Error::new(
                    io::ErrorKind::AddrInUse,
                    "peer core daemon is already running",
                ));
            }
        }
    }
    if matches_descriptor(data_home, existing) {
        fs::remove_file(daemon_descriptor_path(data_home))?;
    }
    Ok(())
}

struct DaemonArtifactsGuard {
    data_home: PathBuf,
    descriptor: DaemonDescriptor,
}

impl Drop for DaemonArtifactsGuard {
    fn drop(&mut self) {
        if !matches_descriptor(&self.data_home, &self.descriptor) {
            return;
        }
        let _ = fs::remove_file(daemon_descriptor_path(&self.data_home));
        #[cfg(unix)]
        let _ = fs::remove_file(&self.descriptor.endpoint);
    }
}

pub(crate) fn retire_legacy_evidence(home: &Path) {
    if let Err(error) = peer_store::retire_legacy_evidence(home) {
        eprintln!("peer core evidence retirement deferred ({})", error.code());
    }
}

pub async fn serve_daemon(
    config: CoreServerConfig,
    options: DaemonOptions,
    shutdown: CancellationToken,
    on_ready: Option<DaemonReadyCallback>,
) -> io::Result<()> {
    #[cfg(feature = "local-acceptance")]
    acceptance::provision(&config.data_home, &options)?;
    #[cfg(not(feature = "local-acceptance"))]
    fs::create_dir_all(&config.data_home)?;
    // Hold the same cross-process lock while binding, publishing and draining.
    // Never unlink the lock file: waiters must lock the same file identity.
    #[cfg(unix)]
    let lifetime = settings_recovery::Lifetime::acquire(&config.data_home)?;
    #[cfg(not(unix))]
    let _lifetime_lock = lock_daemon_lifetime(&config.data_home)?;
    let _version_guard = matter_service_guard(&config.data_home)?;

    if let Ok(Some(existing)) = read_daemon_descriptor(&config.data_home) {
        if DaemonClient::probe_descriptor(&existing).await {
            return Err(io::Error::new(
                io::ErrorKind::AddrInUse,
                format!(
                    "peer core daemon is already running (pid {}, endpoint {})",
                    existing.pid, existing.endpoint
                ),
            ));
        }
        remove_stale_artifacts(&config.data_home, &existing)?;
    } else if fs::metadata(daemon_descriptor_path(&config.data_home)).is_ok() {
        let _ = fs::remove_file(daemon_descriptor_path(&config.data_home));
    }

    #[cfg(unix)]
    lifetime.recover_settings();
    retire_legacy_evidence(&config.data_home);

    let (transport, endpoint) =
        resolve_daemon_endpoint(&config.data_home, options.socket_override.as_deref())?;
    let auth_token = format!(
        "{}{}",
        uuid::Uuid::new_v4().simple(),
        uuid::Uuid::new_v4().simple()
    );

    #[cfg(unix)]
    let listener = {
        use std::os::unix::fs::PermissionsExt;
        let sock_path = Path::new(&endpoint);
        remove_inactive_socket(sock_path)?;
        let listener = tokio::net::UnixListener::bind(sock_path)?;
        fs::set_permissions(sock_path, fs::Permissions::from_mode(0o600))?;
        listener
    };

    #[cfg(windows)]
    let mut next_server = {
        use tokio::net::windows::named_pipe::ServerOptions;
        ServerOptions::new()
            .first_pipe_instance(true)
            .reject_remote_clients(true)
            .create(&endpoint)?
    };

    let descriptor = DaemonDescriptor {
        version: DESCRIPTOR_VERSION,
        pid: std::process::id(),
        server_version: config.version.clone(),
        transport: transport.clone(),
        endpoint: endpoint.clone(),
        auth_token: auth_token.clone(),
        started_at: now_iso(),
    };
    write_daemon_descriptor_atomic(&config.data_home, &descriptor)?;

    let _artifacts_guard = DaemonArtifactsGuard {
        data_home: config.data_home.clone(),
        descriptor: descriptor.clone(),
    };

    let engine = CoreEngine::new(
        config,
        shutdown.clone(),
        Some(DaemonRuntimeMeta {
            transport,
            endpoint: endpoint.clone(),
            auth_token,
        }),
    )?;

    #[cfg(target_os = "macos")]
    watch_loaded_image(&engine);
    let _remote_lifetime = shutdown.clone().drop_guard();
    if let Some(callback) = on_ready {
        callback(&descriptor);
    }

    #[cfg(all(test, any(feature = "local-acceptance", feature = "local-daily")))]
    if let Some(ready) = options.handler_ready {
        let _ = ready.send(Arc::downgrade(&engine));
    }
    let mut connections = JoinSet::new();

    #[cfg(unix)]
    let accept_result: io::Result<()> = loop {
        while connections.try_join_next().is_some() {}
        tokio::select! {
            biased;
            _ = shutdown.cancelled() => break Ok(()),
            accepted = listener.accept() => match accepted {
                Ok((stream, _)) => {
                    #[cfg(target_os="macos")]
                    let pid=stream.peer_cred().ok().and_then(|cred|cred.pid()).and_then(|pid|u32::try_from(pid).ok());
                    #[cfg(not(target_os="macos"))]
                    let pid=None;
                    let (read_half, write_half) = tokio::io::split(stream);
                    let eng = Arc::clone(&engine);
                    connections.spawn(async move {
                        let _ = crate::server::serve_peer(eng, read_half, write_half,pid).await;
                    });
                }
                Err(err) => break Err(err),
            }
        }
    };

    #[cfg(windows)]
    let accept_result: io::Result<()> = loop {
        while connections.try_join_next().is_some() {}
        tokio::select! {
            biased;
            _ = shutdown.cancelled() => break Ok(()),
            connected = next_server.connect() => match connected {
                Ok(()) => {
                    let connected_pipe = next_server;
                    match tokio::net::windows::named_pipe::ServerOptions::new()
                        .first_pipe_instance(false)
                        .reject_remote_clients(true)
                        .create(&endpoint)
                    {
                        Ok(new_instance) => next_server = new_instance,
                        Err(err) => break Err(err),
                    }
                    let (read_half, write_half) = tokio::io::split(connected_pipe);
                    let eng = Arc::clone(&engine);
                    connections.spawn(async move {
                        let _ = crate::server::serve_connection(eng, read_half, write_half).await;
                    });
                }
                Err(err) => break Err(err),
            }
        }
    };

    shutdown.cancel();
    engine.shutdown_and_drain().await;
    if tokio::time::timeout(SHUTDOWN_DRAIN_TIMEOUT, async {
        while connections.join_next().await.is_some() {}
    })
    .await
    .is_err()
    {
        connections.abort_all();
        while connections.join_next().await.is_some() {}
    }

    accept_result
}

#[cfg(all(test, target_os = "macos"))]
mod signed_discovery_tests {
    use super::*;
    use std::os::unix::fs::{PermissionsExt, symlink};
    #[test]
    fn r40_stale_discovery_retains_lock_and_refuses_unrelated_listeners() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let (transport, endpoint) = resolve_daemon_endpoint(root, None).unwrap();
        let mut d = DaemonDescriptor {
            version: DESCRIPTOR_VERSION,
            pid: 2147483646,
            server_version: "0.2.0-rc.1".into(),
            transport,
            endpoint,
            auth_token: "synthetic".into(),
            started_at: now_iso(),
        };
        write_daemon_descriptor_atomic(root, &d).unwrap();
        let lock = lock_daemon_lifetime(root).unwrap();
        assert_eq!(discover_signed(root).unwrap(), Some(d.clone()));
        let mut foreign = d.clone();
        foreign.endpoint = root.join("unrelated.sock").to_string_lossy().into_owned();
        write_daemon_descriptor_atomic(root, &foreign).unwrap();
        assert!(discover_signed(root).is_err());
        write_daemon_descriptor_atomic(root, &d).unwrap();
        drop(lock);
        let sock = std::os::unix::net::UnixListener::bind(&d.endpoint).unwrap();
        fs::set_permissions(&d.endpoint, fs::Permissions::from_mode(0o600)).unwrap();
        assert_eq!(discover_signed(root).unwrap(), Some(d.clone()));
        drop(sock);
        assert_eq!(discover_signed(root).unwrap(), None);
        assert!(root.join(".core-daemon.lock").is_file());
        assert!(!Path::new(&d.endpoint).exists());
        write_daemon_descriptor_atomic(root, &d).unwrap();
        symlink(root.join("unrelated"), &d.endpoint).unwrap();
        assert!(discover_signed(root).is_err());
        assert!(fs::symlink_metadata(&d.endpoint).unwrap().is_symlink());
        d.endpoint = root.join("unexpected").to_str().unwrap().into();
        write_daemon_descriptor_atomic(root, &d).unwrap();
        assert!(discover_signed(root).is_err());
        assert_eq!(read_daemon_descriptor(root).unwrap(), Some(d));
    }
}

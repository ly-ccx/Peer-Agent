//! Crash-recoverable mkdir handshake for stores with recoverable commit points.
use super::*;
use std::sync::OnceLock;

fn process_start(pid: i32) -> Option<String> {
    #[cfg(target_os = "linux")]
    {
        let stat = fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
        let ticks = stat
            .rsplit_once(')')?
            .1
            .split_whitespace()
            .nth(19)?
            .parse::<u64>()
            .ok()?;
        let boot = fs::read_to_string("/proc/sys/kernel/random/boot_id").ok()?;
        Some(format!("{}:{ticks}", boot.trim()))
    }
    #[cfg(target_os = "macos")]
    {
        let output = std::process::Command::new("/bin/ps")
            .env("LC_ALL", "C")
            .env("TZ", "UTC0")
            .args(["-p", &pid.to_string(), "-o", "lstart="])
            .output()
            .ok()?;
        let stamp = std::str::from_utf8(&output.stdout).ok()?.trim();
        (output.status.success() && !stamp.is_empty()).then(|| stamp.to_owned())
    }
    #[cfg(windows)]
    {
        use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System};
        let pid = Pid::from_u32(pid as u32);
        let mut sys = System::new();
        sys.refresh_processes_specifics(
            ProcessesToUpdate::Some(&[pid]),
            true,
            ProcessRefreshKind::nothing(),
        );
        let start = sys.process(pid)?.start_time();
        (start > 0).then(|| start.to_string())
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
    {
        let _ = pid;
        None
    }
}

fn owner() -> Result<Owner, StoreError> {
    static START: OnceLock<Option<String>> = OnceLock::new();
    let mut owner = Owner::local()?;
    owner.version = 2;
    owner.process_start = START.get_or_init(|| process_start(owner.pid)).clone();
    Ok(owner)
}

fn dead(peer: &Owner, local: &Owner) -> bool {
    if peer.version != 2 || peer.host != local.host {
        return false;
    }
    if pid_is_dead(peer.pid) {
        return true;
    }
    // A displayed start date has no stable kernel identity. On macOS use
    // positive evidence of process exit and preserve a potentially reused PID.
    #[cfg(any(target_os = "linux", windows))]
    if let Some(recorded) = &peer.process_start {
        #[cfg(target_os = "linux")]
        let recognized = recorded.split_once(':').is_some_and(|(boot, ticks)| {
            Uuid::parse_str(boot).is_ok() && ticks.parse::<u64>().is_ok()
        });
        #[cfg(windows)]
        let recognized = recorded.parse::<u64>().is_ok_and(|start| start > 0);
        if recognized {
            let observed = if peer.pid == local.pid {
                local.process_start.clone()
            } else {
                process_start(peer.pid)
            };
            return observed.is_some_and(|current| &current != recorded);
        }
    }
    false
}

fn sibling(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(suffix);
    PathBuf::from(name)
}

/// Until the no-replace rename succeeds, an incomplete owner is private.
struct Staged {
    path: tempfile::TempDir,
    id: DirectoryIdentity,
}

impl Staged {
    fn new(path: &Path, owner: &Owner) -> Result<Self, StoreError> {
        let mut builder = tempfile::Builder::new();
        builder.prefix(".peer-lock-stage-");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            builder.permissions(fs::Permissions::from_mode(0o700));
        }
        let path = builder
            .tempdir_in(path.parent().ok_or(StoreError::ReadFailed)?)
            .map_err(|_| StoreError::ReadFailed)?;
        let id = directory_identity(path.path()).map_err(|_| StoreError::ReadFailed)?;
        let bytes = serde_json::to_vec(owner).map_err(|_| StoreError::ReadFailed)?;
        if bytes.len() > OWNER_LIMIT {
            return Err(StoreError::ReadFailed);
        }
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options
            .open(path.path().join(OWNER_FILE))
            .map_err(|_| StoreError::ReadFailed)?;
        file.write_all(&bytes)
            .and_then(|()| file.sync_all())
            .and_then(|()| platform::sync_dir(path.path()))
            .map_err(|_| StoreError::ReadFailed)?;
        Ok(Self { path, id })
    }

    fn publish(&self, destination: &Path) -> Result<bool, StoreError> {
        match platform::move_lock_noreplace(self.path.path(), destination) {
            Ok(()) => Ok(true),
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::AlreadyExists | io::ErrorKind::DirectoryNotEmpty
                ) || windows_lock_conflict(&e) =>
            {
                Ok(false)
            }
            Err(_) => Err(StoreError::ReadFailed),
        }
    }
}

// Retire the entire published directory before unlinking owner.json. A crash
// during cleanup must never leave an empty directory at a shared lock name.
pub(super) fn retire(path: &Path, id: &DirectoryIdentity, nonce: &str) -> Result<(), StoreError> {
    let detached = sibling(path, &format!(".retired.{}", Uuid::new_v4()));
    if move_to_quarantine(
        path,
        &detached,
        id,
        Some(nonce),
        platform::move_lock_noreplace,
    )? {
        Ok(())
    } else {
        Err(StoreError::LockOwnershipChanged)
    }
}

fn reclaim(path: &Path, local: &Owner) -> Result<bool, StoreError> {
    let Some(observed) = Owner::read(path) else {
        return Ok(false);
    };
    if !dead(&observed, local) {
        return Ok(false);
    }
    // A kernel guard serializes takeover of an abandoned reclaimer. It is
    // held only during recovery; normal and legacy writers still rendezvous
    // on the original lock path. The OS releases it on process exit.
    let guard_path = path.with_file_name(".peer-lock-recovery");
    match create_private_directory(&guard_path) {
        Ok(()) => (),
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => (),
        Err(_) => return Err(StoreError::ReadFailed),
    }
    let guard = match platform::DirectoryGuard::lock_nonblocking(&guard_path) {
        Err(StoreError::LockBusy) => return Ok(false),
        result => result?,
    };
    guard.check_path(&guard_path)?;
    let Ok(id) = directory_identity(path) else {
        return Ok(false);
    };
    if !lock_matches(path, &id, Some(&observed.nonce)) {
        return Ok(false);
    }
    let election = sibling(path, &format!(".reclaim.{}", observed.nonce));
    if let Ok(previous) = directory_identity(&election) {
        let Some(reclaimer) = Owner::read(&election) else {
            return Ok(false);
        };
        if !dead(&reclaimer, local) {
            return Ok(false);
        }
        retire(&election, &previous, &reclaimer.nonce)?;
    }
    let staged = Staged::new(&election, local)?;
    if !staged.publish(&election)? {
        return Ok(false);
    }
    let moved = election.join("lock");
    let won = move_to_quarantine(
        path,
        &moved,
        &id,
        Some(&observed.nonce),
        platform::move_lock_noreplace,
    )?;
    #[cfg(windows)]
    drop(id);
    retire(&election, &staged.id, &local.nonce)?;
    Ok(won)
}

impl DirectoryLock {
    pub(crate) fn acquire_v2(
        file: &Path,
        timeout: Duration,
        cancelled: Option<&AtomicBool>,
    ) -> Result<Self, StoreError> {
        let start = Instant::now();
        let path = lock_path(file);
        let local = owner()?;
        let staged = Staged::new(&path, &local)?;
        loop {
            if cancelled.is_some_and(|c| c.load(Ordering::Acquire)) {
                return Err(StoreError::Cancelled);
            }
            if staged.publish(&path)? {
                let held = Self {
                    path,
                    owned: true,
                    identity: LockIdentity::Recoverable {
                        directory: staged.id,
                        nonce: local.nonce,
                        atomic_release: true,
                    },
                };
                held.check_owned()?;
                if cancelled.is_some_and(|c| c.load(Ordering::Acquire)) {
                    return Err(StoreError::Cancelled);
                }
                return Ok(held);
            }
            if reclaim(&path, &local)? {
                continue;
            }
            let remaining = timeout.saturating_sub(start.elapsed());
            if remaining.is_zero() {
                return Err(StoreError::LockBusy);
            }
            thread::sleep(remaining.min(LOCK_RETRY_DELAY));
        }
    }
}

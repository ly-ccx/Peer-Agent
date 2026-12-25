mod settings;
mod v2;
use crate::{StoreError, files, platform};
use serde::{Deserialize, Serialize};
pub use settings::settings_snapshot;
use std::{
    fs::{self, File, OpenOptions},
    io::{self, Write},
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
    thread,
    time::{Duration, Instant, SystemTime},
};
use uuid::Uuid;

const OWNER_FILE: &str = "owner.json";
const OWNER_LIMIT: usize = 1024;
const MAX_SAFE_INTEGER: u64 = (1 << 53) - 1;
const WINDOWS_LOCK_RETRIES: usize = 20;
const WINDOWS_MKDIR_RETRIES: usize = 20;
const LOCK_RETRY_DELAY: Duration = Duration::from_millis(5);

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Owner {
    version: u8,
    pid: i32,
    host: String,
    created_at_ms: u64,
    nonce: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    process_start: Option<String>,
}

impl Owner {
    fn local() -> Result<Self, StoreError> {
        let elapsed = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .map_err(|_| StoreError::ReadFailed)?;
        let owner = Self {
            version: 1,
            pid: i32::try_from(std::process::id()).map_err(|_| StoreError::ReadFailed)?,
            host: local_hostname().ok_or(StoreError::ReadFailed)?,
            created_at_ms: u64::try_from(elapsed.as_millis())
                .map_err(|_| StoreError::ReadFailed)?,
            nonce: Uuid::new_v4().to_string(),
            process_start: None,
        };
        if owner.valid() {
            Ok(owner)
        } else {
            Err(StoreError::ReadFailed)
        }
    }

    fn valid(&self) -> bool {
        (self.version == 1 && self.process_start.is_none() || self.version == 2)
            && self.pid > 0
            && !self.host.is_empty()
            && self.host.len() <= 255
            && !self.host.bytes().any(|byte| byte <= b' ' || byte == 0x7f)
            && (1..=MAX_SAFE_INTEGER).contains(&self.created_at_ms)
            && Uuid::parse_str(&self.nonce).is_ok_and(|nonce| {
                nonce.get_version() == Some(uuid::Version::Random)
                    && nonce.get_variant() == uuid::Variant::RFC4122
                    && nonce.to_string() == self.nonce
            })
    }

    fn read(path: &Path) -> Option<Self> {
        let bytes = files::read(&path.join(OWNER_FILE), OWNER_LIMIT).ok()??;
        let owner: Self = serde_json::from_slice(&bytes).ok()?;
        owner.valid().then_some(owner)
    }
}

#[cfg(unix)]
fn local_hostname() -> Option<String> {
    rustix::system::uname()
        .nodename()
        .to_str()
        .ok()
        .map(str::to_owned)
}

#[cfg(windows)]
fn local_hostname() -> Option<String> {
    sysinfo::System::host_name()
}

/// A non-positive or inaccessible PID is never proof of death. Signal
/// zero tests existence and delivers no signal to the process.
#[cfg(unix)]
pub fn pid_is_dead(pid: i32) -> bool {
    if pid <= 0 {
        return false;
    }
    use rustix::{
        io::Errno,
        process::{Pid, test_kill_process},
    };
    Pid::from_raw(pid).is_some_and(|pid| test_kill_process(pid) == Err(Errno::SRCH))
}

#[cfg(windows)]
fn pid_is_dead(pid: i32) -> bool {
    use winsafe::{
        HPROCESS,
        co::{ERROR, PROCESS, WAIT},
    };
    // A signal from the process handle, or the same absent-PID error as
    // libuv, proves death. Access denied and other OS failures stay busy.
    match HPROCESS::OpenProcess(PROCESS::SYNCHRONIZE, false, pid as u32) {
        Ok(process) => matches!(process.WaitForSingleObject(Some(0)), Ok(WAIT::OBJECT_0)),
        Err(error) => error == ERROR::INVALID_PARAMETER,
    }
}

#[cfg(unix)]
type DirectoryIdentity = (u64, u64);
#[cfg(windows)]
type DirectoryIdentity = same_file::Handle;

fn directory_identity(path: &Path) -> io::Result<DirectoryIdentity> {
    #[cfg(unix)]
    {
        platform::directory_path_identity(path)
    }
    #[cfg(windows)]
    {
        platform::open_directory_identity(path)
    }
}

fn lock_path(file: &Path) -> PathBuf {
    let mut name = file.as_os_str().to_owned();
    name.push(".lock");
    PathBuf::from(name)
}

fn path_has_identity(path: &Path, id: &DirectoryIdentity) -> bool {
    directory_identity(path).is_ok_and(|current| &current == id)
}

fn has_lock_body(lock: &Path, nonce: Option<&str>) -> io::Result<bool> {
    let mut entries = fs::read_dir(lock)?;
    let first = entries.next().transpose()?;
    match nonce {
        None => Ok(first.is_none()),
        Some(nonce) => {
            let only_owner = first.is_some_and(|entry| entry.file_name() == OWNER_FILE)
                && entries.next().is_none();
            // An NTFS directory enumeration can block a concurrent rename.
            drop(entries);
            Ok(only_owner && Owner::read(lock).is_some_and(|owner| owner.nonce == nonce))
        }
    }
}

fn lock_matches(lock: &Path, id: &DirectoryIdentity, nonce: Option<&str>) -> bool {
    path_has_identity(lock, id)
        && has_lock_body(lock, nonce).unwrap_or(false)
        && path_has_identity(lock, id)
}

pub(crate) fn windows_lock_conflict(error: &io::Error) -> bool {
    // ERROR_ACCESS_DENIED, ERROR_SHARING_VIOLATION, ERROR_LOCK_VIOLATION,
    // ERROR_DELETE_PENDING.
    cfg!(windows) && matches!(error.raw_os_error(), Some(5 | 32 | 33 | 303))
}

fn remove_lock_directory(path: &Path, id: &DirectoryIdentity) -> Result<(), StoreError> {
    let mut attempt = 0;
    loop {
        if !path_has_identity(path, id) {
            return Err(StoreError::LockOwnershipChanged);
        }
        match fs::remove_dir(path) {
            Ok(()) => return Ok(()),
            Err(error)
                if cfg!(windows)
                    && attempt < WINDOWS_LOCK_RETRIES
                    && (error.kind() == io::ErrorKind::DirectoryNotEmpty
                        || windows_lock_conflict(&error)) =>
            {
                // Windows can keep a previously unlinked owner file directory
                // entry until a concurrent probe closes its handle. Retry only
                // rmdir, which still refuses any unknown contents.
                attempt += 1;
                thread::sleep(LOCK_RETRY_DELAY);
            }
            Err(_) => return Err(StoreError::LockOwnershipChanged),
        }
    }
}

fn remove_owned_lock(
    lock: &Path,
    id: &DirectoryIdentity,
    nonce: Option<&str>,
) -> Result<(), StoreError> {
    let mut attempt = 0;
    loop {
        // A replacement or unknown body must survive both the first removal
        // attempt and any retry after a concurrent owner reader closes.
        if !lock_matches(lock, id, nonce) {
            return Err(StoreError::LockOwnershipChanged);
        }
        if nonce.is_none() {
            break;
        }
        match fs::remove_file(lock.join(OWNER_FILE)) {
            Ok(()) => break,
            Err(error) if windows_lock_conflict(&error) && attempt < WINDOWS_LOCK_RETRIES => {
                attempt += 1;
                thread::sleep(LOCK_RETRY_DELAY);
            }
            Err(_) => return Err(StoreError::LockOwnershipChanged),
        }
    }
    remove_lock_directory(lock, id)
}

fn finish_quarantine(
    moved: &Path,
    id: &DirectoryIdentity,
    nonce: Option<&str>,
) -> Result<bool, StoreError> {
    // rename cannot compare the source identity atomically. Preserve the
    // entire quarantine if a replacement was moved; path checks fence its holder.
    remove_owned_lock(moved, id, nonce).map(|()| true)
}

fn quarantine_lock(
    lock: &Path,
    id: DirectoryIdentity,
    nonce: Option<&str>,
) -> Result<bool, StoreError> {
    if !lock_matches(lock, &id, nonce) {
        return Ok(false);
    }
    let mut reservation = lock.as_os_str().to_owned();
    let suffix = nonce.map_or_else(|| Uuid::new_v4().to_string(), str::to_owned);
    reservation.push(format!(".reclaim.{suffix}"));
    let reservation = PathBuf::from(reservation);

    // Node and Rust elect a single reclaimer with mkdir before any move.
    // An existing quarantine belongs to another attempt or has unknown contents.
    let mut attempt = 0;
    loop {
        match create_private_directory(&reservation) {
            Ok(()) => break,
            Err(error)
                if error.kind() == io::ErrorKind::AlreadyExists
                    || !lock_matches(lock, &id, nonce) =>
            {
                return Ok(false);
            }
            Err(error) if windows_lock_conflict(&error) && attempt < WINDOWS_MKDIR_RETRIES => {
                attempt += 1;
                thread::sleep(LOCK_RETRY_DELAY);
                if !lock_matches(lock, &id, nonce) {
                    return Ok(false);
                }
            }
            Err(_) => return Err(StoreError::ReadFailed),
        }
    }
    let reservation_id = directory_identity(&reservation).map_err(|_| StoreError::ReadFailed)?;
    let moved = reservation.join("lock");
    let result = move_to_quarantine(lock, &moved, &id, nonce, platform::move_lock_noreplace);
    // On Windows our identity handle can keep the retired child name pending.
    #[cfg(windows)]
    drop(id);
    // rmdir preserves a quarantine that contains a displaced or unknown body.
    let cleanup = remove_lock_directory(&reservation, &reservation_id);
    result.and_then(|won| cleanup.map(|()| won))
}

fn move_to_quarantine(
    lock: &Path,
    moved: &Path,
    id: &DirectoryIdentity,
    nonce: Option<&str>,
    mut move_once: impl FnMut(&Path, &Path) -> io::Result<()>,
) -> Result<bool, StoreError> {
    let mut attempt = 0;
    loop {
        if !lock_matches(lock, id, nonce) {
            return Ok(false);
        }
        match move_once(lock, moved) {
            Ok(()) => return finish_quarantine(moved, id, nonce),
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::NotFound
                        | io::ErrorKind::AlreadyExists
                        | io::ErrorKind::DirectoryNotEmpty
                ) || !lock_matches(lock, id, nonce) =>
            {
                return Ok(false);
            }
            Err(error) if windows_lock_conflict(&error) && attempt < WINDOWS_LOCK_RETRIES => {
                attempt += 1;
                thread::sleep(LOCK_RETRY_DELAY);
            }
            Err(_) => return Err(StoreError::ReadFailed),
        }
    }
}

fn create_private_directory(path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        fs::DirBuilder::new().mode(0o700).create(path)
    }
    #[cfg(windows)]
    {
        fs::create_dir(path)
    }
}

fn remove_incomplete_owner(path: &Path, opened: File) {
    let held = same_file::Handle::from_file(opened);
    let named = platform::open_readonly_nofollow(path).and_then(same_file::Handle::from_file);
    if matches!((held, named), (Ok(held), Ok(named)) if held == named) {
        let _ = fs::remove_file(path);
    }
}

fn initialize_owner(lock: &Path, id: &DirectoryIdentity, bytes: &[u8]) -> Result<(), StoreError> {
    let path = lock.join(OWNER_FILE);
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = match options.open(&path) {
        Ok(file) => file,
        Err(_) => {
            if path_has_identity(lock, id) {
                let _ = fs::remove_dir(lock);
            }
            return Err(StoreError::ReadFailed);
        }
    };
    if file.write_all(bytes).is_err() {
        if path_has_identity(lock, id) {
            remove_incomplete_owner(&path, file);
            let _ = fs::remove_dir(lock);
        }
        return Err(StoreError::ReadFailed);
    }
    Ok(())
}

#[cfg(unix)]
type BareIdentity = files::FileIdentity;
#[cfg(windows)]
type BareIdentity = DirectoryIdentity;

enum LockIdentity {
    Bare(BareIdentity),
    Recoverable {
        directory: DirectoryIdentity,
        nonce: String,
        atomic_release: bool,
    },
}

/// Shared mkdir lock. Bare locks are crash fences for multi-file transactions.
/// Single-file model configuration opts in to the owner recovery protocol.
pub struct DirectoryLock {
    path: PathBuf,
    identity: LockIdentity,
    owned: bool,
}

impl DirectoryLock {
    pub fn check_owned(&self) -> Result<(), StoreError> {
        if !self.owned {
            return Err(StoreError::LockOwnershipChanged);
        }
        let matches = match &self.identity {
            LockIdentity::Bare(id) => {
                #[cfg(unix)]
                {
                    files::identity(&self.path)?.as_ref() == Some(id)
                }
                #[cfg(windows)]
                {
                    path_has_identity(&self.path, id)
                }
            }
            LockIdentity::Recoverable {
                directory, nonce, ..
            } => {
                path_has_identity(&self.path, directory)
                    && Owner::read(&self.path).is_some_and(|owner| owner.nonce == *nonce)
                    && path_has_identity(&self.path, directory)
            }
        };
        if matches {
            Ok(())
        } else {
            Err(StoreError::LockOwnershipChanged)
        }
    }

    /// Atomically replace the file guarded by this lock, rechecking ownership
    /// before each publication attempt, including Windows sharing retries.
    pub fn replace_file(&self, file: &Path, contents: &[u8]) -> Result<(), StoreError> {
        if lock_path(file) != self.path {
            return Err(StoreError::InvalidInput);
        }
        crate::durable_jsonl::replace_checked(file, contents, None, || self.check_owned())
    }

    pub fn acquire(
        file: &Path,
        timeout: Duration,
        cancelled: Option<&AtomicBool>,
    ) -> Result<Self, StoreError> {
        Self::acquire_inner(file, timeout, cancelled, None)
    }

    /// Recover a lock only when its local owner is proven dead. Callers must
    /// check ownership before each atomic publication and recover partial writes.
    pub fn acquire_recoverable(
        file: &Path,
        timeout: Duration,
        cancelled: Option<&AtomicBool>,
    ) -> Result<Self, StoreError> {
        let owner = Owner::local()?;
        let bytes = serde_json::to_vec(&owner).map_err(|_| StoreError::ReadFailed)?;
        Self::acquire_inner(file, timeout, cancelled, Some((owner, bytes)))
    }

    fn acquire_inner(
        file: &Path,
        timeout: Duration,
        cancelled: Option<&AtomicBool>,
        recoverable: Option<(Owner, Vec<u8>)>,
    ) -> Result<Self, StoreError> {
        let path = lock_path(file);
        let began = Instant::now();
        let mut first_contention = true;
        let mut mkdir_retries = 0;
        loop {
            if cancelled.is_some_and(|flag| flag.load(Ordering::Acquire)) {
                return Err(StoreError::Cancelled);
            }
            let created = if recoverable.is_some() {
                create_private_directory(&path)
            } else {
                fs::create_dir(&path)
            };
            match created {
                Ok(()) => {
                    let identity = if let Some((owner, bytes)) = recoverable {
                        let directory = directory_identity(&path)
                            .map_err(|_| StoreError::LockOwnershipChanged)?;
                        initialize_owner(&path, &directory, &bytes)?;
                        LockIdentity::Recoverable {
                            directory,
                            nonce: owner.nonce,
                            atomic_release: false,
                        }
                    } else {
                        #[cfg(unix)]
                        let id = files::identity(&path)?.ok_or(StoreError::LockOwnershipChanged)?;
                        #[cfg(windows)]
                        let id = directory_identity(&path)
                            .map_err(|_| StoreError::LockOwnershipChanged)?;
                        LockIdentity::Bare(id)
                    };
                    let lock = Self {
                        path,
                        identity,
                        owned: true,
                    };
                    if matches!(lock.identity, LockIdentity::Recoverable { .. }) {
                        lock.check_owned()?;
                    }
                    if cancelled.is_some_and(|flag| flag.load(Ordering::Acquire)) {
                        drop(lock);
                        return Err(StoreError::Cancelled);
                    }
                    return Ok(lock);
                }
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                    // The cancellable native model runtime polls with zero-wait
                    // attempts. Permit one recovery probe without waiting for a holder.
                    let may_probe =
                        began.elapsed() < timeout || (timeout.is_zero() && first_contention);
                    first_contention = false;
                    if may_probe
                        && let Some((owner, _)) = &recoverable
                        && let Ok(id) = directory_identity(&path)
                        && let Some(observed) = Owner::read(&path)
                        && observed.version == 1
                        && observed.host == owner.host
                        && observed.pid != owner.pid
                        && pid_is_dead(observed.pid)
                        && quarantine_lock(&path, id, Some(&observed.nonce))?
                    {
                        continue;
                    }
                    if began.elapsed() >= timeout {
                        return Err(StoreError::LockBusy);
                    }
                    thread::sleep(LOCK_RETRY_DELAY.min(timeout.saturating_sub(began.elapsed())));
                }
                Err(error)
                    if windows_lock_conflict(&error)
                        && mkdir_retries < WINDOWS_MKDIR_RETRIES
                        && (recoverable.is_some() || began.elapsed() < timeout) =>
                {
                    // The previous holder's Windows identity handle can keep
                    // a retired lock name delete-pending briefly. Bound retries
                    // since a real permission failure can report the same error.
                    mkdir_retries += 1;
                    thread::sleep(LOCK_RETRY_DELAY);
                }
                Err(_) => return Err(StoreError::ReadFailed),
            }
        }
    }

    /// Offline maintenance. The caller must have stopped every writer for
    /// this file, including legacy binaries. Age cannot prove a bare lock is idle.
    pub fn reclaim_empty_legacy(file: &Path) -> Result<bool, StoreError> {
        let path = lock_path(file);
        match directory_identity(&path) {
            Ok(id) => quarantine_lock(&path, id, None),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
            Err(_) => Err(StoreError::ReadFailed),
        }
    }

    fn unlock(&mut self) -> Result<(), StoreError> {
        let checked = self.check_owned();
        self.owned = false;
        checked?;
        match &self.identity {
            LockIdentity::Recoverable {
                directory,
                nonce,
                atomic_release,
            } => {
                if *atomic_release {
                    return v2::retire(&self.path, directory, nonce);
                }
                remove_owned_lock(&self.path, directory, Some(nonce))
            }
            #[cfg(windows)]
            LockIdentity::Bare(id) => remove_lock_directory(&self.path, id),
            #[cfg(not(windows))]
            LockIdentity::Bare(_) => {
                fs::remove_dir(&self.path).map_err(|_| StoreError::LockOwnershipChanged)
            }
        }
    }

    /// Permanently reserve a retired writer pathname. The unknown marker
    /// prevents older recovery implementations from reclaiming the directory.
    pub(crate) fn seal(mut self, marker: &str) -> Result<(), StoreError> {
        self.check_owned()?;
        let file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(self.path.join(marker))
            .map_err(|_| StoreError::ReadFailed)?;
        self.owned = false;
        file.sync_all().map_err(|_| StoreError::ReadFailed)?;
        crate::durable_jsonl::sync_dir(&self.path)?;
        crate::durable_jsonl::sync_dir(self.path.parent().ok_or(StoreError::InvalidInput)?)
    }

    pub fn release(mut self) -> Result<(), StoreError> {
        self.unlock()
    }
}

impl Drop for DirectoryLock {
    fn drop(&mut self) {
        if self.owned {
            let _ = self.unlock();
        }
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod property_ownership;

#[cfg(all(test, windows))]
#[test]
fn atomic_settings_replace_retries_a_reader_without_delete_sharing() {
    use std::os::windows::fs::OpenOptionsExt;
    let directory = tempfile::tempdir().unwrap();
    let target = directory.path().join("settings.json");
    fs::write(&target, b"old").unwrap();
    let lock = DirectoryLock::acquire(&target, Duration::from_millis(750), None).unwrap();
    // Keep a reader open without FILE_SHARE_DELETE while the replacement
    // starts. A plain tempfile persist fails under this sharing mode.
    let reader = fs::OpenOptions::new()
        .read(true)
        .share_mode(0x1 | 0x2)
        .open(&target)
        .unwrap();
    let first_attempt = tempfile::NamedTempFile::new_in(directory.path()).unwrap();
    let sharing_error = first_attempt.persist(&target).unwrap_err();
    assert!(windows_lock_conflict(&sharing_error.error));
    drop(sharing_error);
    let (started, wait) = std::sync::mpsc::channel();
    std::thread::scope(|scope| {
        scope.spawn(move || {
            wait.recv().unwrap();
            std::thread::sleep(Duration::from_millis(25));
            drop(reader);
        });
        started.send(()).unwrap();
        lock.replace_file(&target, b"new").unwrap();
    });
    assert_eq!(fs::read(&target).unwrap(), b"new");
}

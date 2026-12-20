//! Platform-specific filesystem primitives with zero `unsafe` code.
//! Unix keeps strict FD-relative / `O_NOFOLLOW` / `flock` / `renameat_with`
//! semantics; Windows uses `FILE_FLAG_OPEN_REPARSE_POINT` and `fs2` locks.
use crate::StoreError;
#[cfg(windows)]
use std::fs::{self, OpenOptions};
use std::{
    fs::{File, Metadata},
    io,
    path::Path,
};

#[cfg(windows)]
pub(crate) const DIR_LOCK_NAME: &str = ".peer-dir.lock";

#[cfg(windows)]
pub(crate) const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
#[cfg(windows)]
const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
#[cfg(windows)]
pub(crate) const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0000_0400;

#[cfg(windows)]
pub fn windows_system_directory() -> Option<std::path::PathBuf> {
    let directory = std::path::PathBuf::from(winsafe::GetSystemDirectory().ok()?);
    directory.is_absolute().then_some(directory)
}

#[cfg(windows)]
pub fn windows_process_creation_filetime(pid: u32) -> Option<u64> {
    use winsafe::{HPROCESS, co};
    let process = HPROCESS::OpenProcess(co::PROCESS::QUERY_LIMITED_INFORMATION, false, pid).ok()?;
    let (created, _, _, _) = process.GetProcessTimes().ok()?;
    Some(created.into())
}

#[cfg(windows)]
pub enum WindowsProcessStart {
    Present(u64),
    Absent,
    Unavailable,
}

/// Observe liveness and creation time on one process object, even during PID reuse.
#[cfg(windows)]
pub fn windows_live_process_start(pid: u32) -> WindowsProcessStart {
    use WindowsProcessStart::{Absent, Present, Unavailable};
    use winsafe::{HPROCESS, co};

    // OpenProcess reports INVALID_PARAMETER for PID 0 even on a healthy system.
    if pid == 0 || pid > i32::MAX as u32 {
        return Unavailable;
    }
    let process = match HPROCESS::OpenProcess(
        co::PROCESS::QUERY_LIMITED_INFORMATION | co::PROCESS::SYNCHRONIZE,
        false,
        pid,
    ) {
        Ok(process) => process,
        Err(co::ERROR::INVALID_PARAMETER) => return Absent,
        Err(_) => return Unavailable,
    };
    // Win32 STILL_ACTIVE is also a valid exit code. A zero-time wait on the
    // same handle disambiguates it and catches an exit during the time query.
    const STILL_ACTIVE: u32 = 259;
    match process.GetExitCodeProcess() {
        Ok(STILL_ACTIVE) => {}
        Ok(_) => return Absent,
        Err(_) => return Unavailable,
    }
    let Ok((created, _, _, _)) = process.GetProcessTimes() else {
        return Unavailable;
    };
    match process.WaitForSingleObject(Some(0)) {
        Ok(co::WAIT::TIMEOUT) => Present(created.into()),
        Ok(co::WAIT::OBJECT_0) => Absent,
        _ => Unavailable,
    }
}

pub(crate) fn sync_dir(path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        File::open(path)?.sync_all()
    }
    #[cfg(not(unix))]
    {
        let _ = path;
        Ok(())
    }
}

/// Inspect an optional SQLite sidecar (`-wal`, `-shm`, `-journal`) without
/// following symlinks. On Windows NTFS, concurrent SQLite WAL teardown can
/// leave a sidecar briefly `STATUS_DELETE_PENDING` (`ERROR_ACCESS_DENIED` = 5,
/// `ERROR_SHARING_VIOLATION` = 32, `ERROR_DELETE_PENDING` = 303); retry a
/// bounded number of times and still fail closed if the error persists.
pub(crate) fn probe_sqlite_sidecar(path: &Path) -> io::Result<Option<Metadata>> {
    probe_sqlite_sidecar_with(
        || std::fs::symlink_metadata(path),
        is_transient_sidecar_metadata_error,
        12,
        std::time::Duration::from_millis(10),
    )
}

fn is_transient_sidecar_metadata_error(error: &io::Error) -> bool {
    #[cfg(windows)]
    {
        matches!(error.raw_os_error(), Some(5 | 32 | 303))
    }
    #[cfg(not(windows))]
    {
        let _ = error;
        false
    }
}

fn probe_sqlite_sidecar_with<F, P>(
    mut stat: F,
    is_transient: P,
    max_retries: usize,
    backoff: std::time::Duration,
) -> io::Result<Option<Metadata>>
where
    F: FnMut() -> io::Result<Metadata>,
    P: Fn(&io::Error) -> bool,
{
    let mut attempt = 0;
    loop {
        match stat() {
            Ok(meta) => return Ok(Some(meta)),
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) if attempt < max_retries && is_transient(&error) => {
                attempt += 1;
                std::thread::sleep(backoff);
            }
            Err(error) => return Err(error),
        }
    }
}

pub(crate) fn metadata_dev_ino(meta: &Metadata) -> (u64, u64) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        (meta.dev(), meta.ino())
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        // JS safe-integer mask (2^53 - 1). In 100ns NTFS ticks this covers
        // ~28.5 years without wrapping and stays invariant across writes and renames.
        const MAX_SAFE_INT: u64 = 9_007_199_254_740_991;
        let dev = if meta.is_dir() { 2 } else { 1 };
        let ino = meta.creation_time() & MAX_SAFE_INT;
        (dev, ino)
    }
}

/// Observe the filesystem identity of a file or directory without following
/// a final symlink or reparse point. Use this for local path comparisons.
#[cfg(unix)]
pub fn path_dev_ino(path: &Path) -> io::Result<(u64, u64)> {
    let meta = std::fs::symlink_metadata(path)?;
    if !meta.is_file() && !meta.is_dir() {
        return Err(io::Error::other("not a regular file or directory"));
    }
    Ok(metadata_dev_ino(&meta))
}

#[cfg(windows)]
pub fn path_dev_ino(path: &Path) -> io::Result<(u64, u64)> {
    use winsafe::{HFILE, co};
    let name = path.to_str().ok_or_else(|| {
        io::Error::new(io::ErrorKind::InvalidInput, "invalid Unicode in file path")
    })?;
    let (file, _) = HFILE::CreateFile(
        name,
        co::GENERIC::default(),
        Some(co::FILE_SHARE::READ | co::FILE_SHARE::WRITE | co::FILE_SHARE::DELETE),
        None,
        co::DISPOSITION::OPEN_EXISTING,
        co::FILE_ATTRIBUTE::NORMAL,
        Some(co::FILE_FLAG::BACKUP_SEMANTICS | co::FILE_FLAG::OPEN_REPARSE_POINT),
        None,
        None,
    )
    .map_err(|error| io::Error::from_raw_os_error(error.raw() as i32))?;
    let info = file
        .GetFileInformationByHandle()
        .map_err(|error| io::Error::from_raw_os_error(error.raw() as i32))?;
    if info.dwFileAttributes.has(co::FILE_ATTRIBUTE::REPARSE_POINT) {
        return Err(io::Error::other("reparse point"));
    }
    Ok((u64::from(info.dwVolumeSerialNumber), info.nFileIndex()))
}

#[cfg(windows)]
pub(crate) fn physical_file_key(path: &Path) -> Result<(u64, u64), StoreError> {
    path_dev_ino(path).map_err(|error| {
        if error.kind() == io::ErrorKind::InvalidInput {
            StoreError::InvalidInput
        } else {
            StoreError::ReadFailed
        }
    })
}

pub(crate) fn metadata_times_ns(meta: &Metadata) -> (i128, i128) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let modified = i128::from(meta.mtime()) * 1_000_000_000 + i128::from(meta.mtime_nsec());
        let changed = i128::from(meta.ctime()) * 1_000_000_000 + i128::from(meta.ctime_nsec());
        (modified, changed)
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const WINDOWS_TO_UNIX_EPOCH_100NS: i128 = 116_444_736_000_000_000;
        let modified = (i128::from(meta.last_write_time()) - WINDOWS_TO_UNIX_EPOCH_100NS) * 100;
        let changed = (i128::from(meta.creation_time()) - WINDOWS_TO_UNIX_EPOCH_100NS) * 100;
        (modified, changed)
    }
}

pub(crate) fn metadata_nlink_is_one(meta: &Metadata) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        meta.nlink() == 1
    }
    #[cfg(not(unix))]
    {
        meta.is_file()
    }
}

#[cfg(windows)]
pub(crate) fn is_reparse_point(meta: &Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0
}

#[cfg(windows)]
pub(crate) fn open_directory_identity(path: &Path) -> io::Result<same_file::Handle> {
    use std::os::windows::fs::OpenOptionsExt;
    // Hold the actual NTFS file identity with the handle open. Creation time
    // can be reused when another directory replaces this path immediately.
    // OpenOptions shares delete access by default, allowing the directory
    // itself to be renamed while this identity is held.
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)?;
    let meta = file.metadata()?;
    if !meta.is_dir() || is_reparse_point(&meta) {
        return Err(io::Error::other("not a directory"));
    }
    same_file::Handle::from_file(file)
}

pub(crate) fn open_readonly_nofollow(path: &Path) -> io::Result<File> {
    #[cfg(unix)]
    {
        let fd = rustix::fs::open(
            path,
            rustix::fs::OFlags::RDONLY
                | rustix::fs::OFlags::NOFOLLOW
                | rustix::fs::OFlags::NONBLOCK
                | rustix::fs::OFlags::CLOEXEC,
            rustix::fs::Mode::empty(),
        )?;
        Ok(File::from(fd))
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        let pre = fs::symlink_metadata(path)?;
        if pre.file_type().is_symlink() || is_reparse_point(&pre) || !pre.is_file() {
            return Err(io::Error::other("not a regular file"));
        }
        let file = OpenOptions::new()
            .read(true)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .open(path)?;
        let opened = file.metadata()?;
        if is_reparse_point(&opened) || !opened.is_file() {
            return Err(io::Error::other("symlink or non-regular file"));
        }
        Ok(file)
    }
}

/// Atomically create a private file if absent.
/// Returns `Ok(true)` if newly created, `Ok(false)` if it already existed.
pub(crate) fn create_new_private_file(path: &Path) -> io::Result<bool> {
    #[cfg(unix)]
    {
        match rustix::fs::open(
            path,
            rustix::fs::OFlags::CREATE
                | rustix::fs::OFlags::EXCL
                | rustix::fs::OFlags::RDWR
                | rustix::fs::OFlags::NOFOLLOW
                | rustix::fs::OFlags::CLOEXEC,
            rustix::fs::Mode::RUSR | rustix::fs::Mode::WUSR,
        ) {
            Ok(fd) => {
                drop(fd);
                Ok(true)
            }
            Err(rustix::io::Errno::EXIST) => Ok(false),
            Err(error) => Err(error.into()),
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        match OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .open(path)
        {
            Ok(file) => {
                drop(file);
                Ok(true)
            }
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => Ok(false),
            Err(error) => Err(error),
        }
    }
}

pub(crate) fn directory_path_identity(path: &Path) -> io::Result<(u64, u64)> {
    #[cfg(unix)]
    {
        use rustix::fs::{Mode, OFlags};
        let fd = rustix::fs::open(
            path,
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        )?;
        let file = File::from(fd);
        let meta = file.metadata()?;
        Ok(metadata_dev_ino(&meta))
    }
    #[cfg(windows)]
    {
        let meta = fs::symlink_metadata(path)?;
        if !meta.is_dir() || meta.file_type().is_symlink() || is_reparse_point(&meta) {
            return Err(io::Error::other("not a directory"));
        }
        Ok(metadata_dev_ino(&meta))
    }
}

pub(crate) fn rename_noreplace(from: &Path, to: &Path) -> Result<(), StoreError> {
    #[cfg(unix)]
    {
        use rustix::fs::{CWD, RenameFlags, renameat_with};
        renameat_with(CWD, from, CWD, to, RenameFlags::NOREPLACE).map_err(|e| {
            if e == rustix::io::Errno::EXIST {
                StoreError::LockBusy
            } else {
                StoreError::ReadFailed
            }
        })
    }
    #[cfg(windows)]
    {
        match fs::symlink_metadata(to) {
            Ok(_) => return Err(StoreError::LockBusy),
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(_) => return Err(StoreError::ReadFailed),
        }
        fs::rename(from, to).map_err(|e| {
            if e.kind() == io::ErrorKind::AlreadyExists {
                StoreError::LockBusy
            } else {
                StoreError::ReadFailed
            }
        })
    }
}

#[cfg(unix)]
pub(crate) fn move_lock_noreplace(from: &Path, to: &Path) -> io::Result<()> {
    use rustix::fs::{CWD, RenameFlags, renameat_with};
    renameat_with(CWD, from, CWD, to, RenameFlags::NOREPLACE).map_err(io::Error::from)
}

#[cfg(windows)]
pub(crate) fn move_lock_noreplace(from: &Path, to: &Path) -> io::Result<()> {
    use winsafe::{MoveFileEx, co::MOVEFILE};

    let (Some(from), Some(to)) = (from.to_str(), to.to_str()) else {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid Unicode in model lock path",
        ));
    };
    MoveFileEx(from, Some(to), MOVEFILE::default())
        .map_err(|error| io::Error::from_raw_os_error(error.raw() as i32))
}

/// Exclusive non-blocking directory lock.
/// On Unix, holds an `O_DIRECTORY | O_CLOEXEC` FD with `flock`.
/// On Windows, holds an `fs2` exclusive lock on `<dir>/.peer-dir.lock` and
/// records the directory's `(dev, ino)` identity for subsequent verification.
pub(crate) struct DirectoryGuard {
    #[cfg(unix)]
    file: File,
    #[cfg(windows)]
    _lock: File,
    #[cfg(windows)]
    dir_identity: (u64, u64),
}

// A concurrent fork can retain the same open file description until exec,
// even with CLOEXEC. Release the advisory lock at the end of its owner's
// critical section instead of waiting for the last inherited fd to close.
#[cfg(unix)]
impl Drop for DirectoryGuard {
    fn drop(&mut self) {
        let _ = rustix::fs::flock(&self.file, rustix::fs::FlockOperation::Unlock);
    }
}

#[cfg(unix)]
#[test]
fn inherited_descriptor_does_not_extend_directory_lock_ownership() {
    let root = tempfile::tempdir().unwrap();
    for shared in [true, false] {
        let owner = DirectoryGuard::lock_nonblocking_mode(root.path(), shared).unwrap();
        let inherited = owner.file.try_clone().unwrap();
        assert!(matches!(
            DirectoryGuard::lock_nonblocking(root.path()),
            Err(StoreError::LockBusy)
        ));
        drop(owner);
        let next = DirectoryGuard::lock_nonblocking(root.path()).unwrap();
        drop(inherited);
        assert!(matches!(
            DirectoryGuard::lock_nonblocking(root.path()),
            Err(StoreError::LockBusy)
        ));
        drop(next);
    }
}

impl DirectoryGuard {
    pub(crate) fn lock_nonblocking(path: &Path) -> Result<Self, StoreError> {
        Self::lock_nonblocking_mode(path, false)
    }

    pub(crate) fn lock_shared_nonblocking(path: &Path) -> Result<Self, StoreError> {
        Self::lock_nonblocking_mode(path, true)
    }

    fn lock_nonblocking_mode(path: &Path, shared: bool) -> Result<Self, StoreError> {
        #[cfg(unix)]
        {
            use rustix::fs::{FlockOperation, Mode, OFlags};
            let file = rustix::fs::open(
                path,
                OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                Mode::empty(),
            )
            .map(File::from)
            .map_err(|_| StoreError::ReadFailed)?;
            let operation = if shared {
                FlockOperation::NonBlockingLockShared
            } else {
                FlockOperation::NonBlockingLockExclusive
            };
            rustix::fs::flock(&file, operation).map_err(|e| {
                if matches!(e, rustix::io::Errno::AGAIN | rustix::io::Errno::INTR) {
                    StoreError::LockBusy
                } else {
                    StoreError::ReadFailed
                }
            })?;
            Ok(Self { file })
        }
        #[cfg(windows)]
        {
            use fs2::FileExt;
            use std::os::windows::fs::OpenOptionsExt;
            let dir_identity = directory_path_identity(path).map_err(|_| StoreError::ReadFailed)?;
            let lock_path = path.join(DIR_LOCK_NAME);
            let lock = OpenOptions::new()
                .read(true)
                .write(true)
                .create(true)
                .truncate(false)
                .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
                .open(&lock_path)
                .map_err(|_| StoreError::ReadFailed)?;
            let meta = lock.metadata().map_err(|_| StoreError::ReadFailed)?;
            if is_reparse_point(&meta) || !meta.is_file() {
                return Err(StoreError::ReadFailed);
            }
            let acquired = if shared {
                FileExt::try_lock_shared(&lock)
            } else {
                FileExt::try_lock_exclusive(&lock)
            };
            acquired.map_err(|e| {
                if e.kind() == io::ErrorKind::WouldBlock || e.raw_os_error() == Some(33)
                /* ERROR_LOCK_VIOLATION */
                {
                    StoreError::LockBusy
                } else {
                    StoreError::ReadFailed
                }
            })?;
            Ok(Self {
                _lock: lock,
                dir_identity,
            })
        }
    }

    pub(crate) fn identity(&self) -> io::Result<(u64, u64)> {
        #[cfg(unix)]
        {
            let meta = self.file.metadata()?;
            Ok(metadata_dev_ino(&meta))
        }
        #[cfg(windows)]
        {
            Ok(self.dir_identity)
        }
    }

    pub(crate) fn check_path(&self, path: &Path) -> Result<(), StoreError> {
        let held = self.identity().map_err(|_| StoreError::ReadFailed)?;
        let current =
            directory_path_identity(path).map_err(|_| StoreError::LockOwnershipChanged)?;
        if held != current {
            return Err(StoreError::LockOwnershipChanged);
        }
        Ok(())
    }
}

pub(crate) mod memory;
pub(crate) use memory::{MemoryDirectory, MemoryFile, MemoryFileKey};

#[cfg(test)]
mod sidecar_probe_tests {
    use super::*;

    #[test]
    fn retries_transient_delete_pending_and_fails_closed_when_persistent() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("matters.sqlite-wal");
        std::fs::write(&file, b"wal").unwrap();
        let zero = std::time::Duration::ZERO;

        let mut calls = 0;
        let gone = probe_sqlite_sidecar_with(
            || {
                calls += 1;
                if calls < 3 {
                    Err(io::Error::new(
                        io::ErrorKind::PermissionDenied,
                        "delete pending",
                    ))
                } else {
                    Err(io::Error::new(io::ErrorKind::NotFound, "removed"))
                }
            },
            |err| err.kind() == io::ErrorKind::PermissionDenied,
            4,
            zero,
        )
        .unwrap();
        assert!(gone.is_none());
        assert_eq!(calls, 3);

        let mut calls = 0;
        let present = probe_sqlite_sidecar_with(
            || {
                calls += 1;
                if calls == 1 {
                    Err(io::Error::new(
                        io::ErrorKind::PermissionDenied,
                        "delete pending",
                    ))
                } else {
                    std::fs::symlink_metadata(&file)
                }
            },
            |err| err.kind() == io::ErrorKind::PermissionDenied,
            4,
            zero,
        )
        .unwrap()
        .expect("recreated sidecar metadata");
        assert!(present.file_type().is_file());
        assert_eq!(calls, 2);

        let mut calls = 0;
        let denied = probe_sqlite_sidecar_with(
            || {
                calls += 1;
                Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "permanent acl",
                ))
            },
            |err| err.kind() == io::ErrorKind::PermissionDenied,
            3,
            zero,
        )
        .unwrap_err();
        assert_eq!(denied.kind(), io::ErrorKind::PermissionDenied);
        assert_eq!(calls, 4);

        let mut calls = 0;
        let non_transient = probe_sqlite_sidecar_with(
            || {
                calls += 1;
                Err(io::Error::other("hard io failure"))
            },
            |err| err.kind() == io::ErrorKind::PermissionDenied,
            3,
            zero,
        )
        .unwrap_err();
        assert_eq!(non_transient.kind(), io::ErrorKind::Other);
        assert_eq!(calls, 1);

        #[cfg(unix)]
        {
            let link = dir.path().join("matters.sqlite-shm");
            std::os::unix::fs::symlink(&file, &link).unwrap();
            let meta = probe_sqlite_sidecar(&link)
                .unwrap()
                .expect("symlink metadata");
            assert!(meta.file_type().is_symlink());
            assert!(!meta.file_type().is_file());
        }
    }
}

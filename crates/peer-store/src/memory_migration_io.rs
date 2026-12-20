//! Filesystem primitives shared by the offline memory migration and its writer gate.
use crate::{StoreError, platform};
use std::{fs::File, io, path::Path};

pub struct MemoryMigrationLock(platform::DirectoryGuard);

impl MemoryMigrationLock {
    pub fn acquire(directory: &Path) -> Result<Self, StoreError> {
        platform::DirectoryGuard::lock_nonblocking(directory).map(Self)
    }

    pub fn acquire_shared(directory: &Path) -> Result<Self, StoreError> {
        platform::DirectoryGuard::lock_shared_nonblocking(directory).map(Self)
    }

    pub fn check(&self, directory: &Path) -> Result<(), StoreError> {
        self.0.check_path(directory)
    }
}

pub fn open_memory_source(path: &Path) -> io::Result<File> {
    let file = platform::open_readonly_nofollow(path)?;
    let metadata = file.metadata()?;
    if !metadata.is_file() || !platform::metadata_nlink_is_one(&metadata) {
        return Err(io::Error::other(
            "memory source is not a private regular file",
        ));
    }
    Ok(file)
}

/// Apply the final archive attribute after publication. tempfile persistence
/// clears temporary-file attributes on Windows, including READONLY.
pub fn protect_memory_file(path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let file = open_memory_source(path)?;
        file.set_permissions(std::fs::Permissions::from_mode(0o400))?;
        file.sync_all()
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        let observed = open_memory_source(path)?;
        if observed.metadata()?.permissions().readonly() {
            return Ok(());
        }
        let identity = same_file::Handle::from_file(observed)?;
        let file = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .custom_flags(platform::FILE_FLAG_OPEN_REPARSE_POINT)
            .open(path)?;
        let metadata = file.metadata()?;
        if platform::is_reparse_point(&metadata)
            || same_file::Handle::from_file(file.try_clone()?)? != identity
        {
            return Err(io::Error::other("memory file identity changed"));
        }
        let mut permissions = metadata.permissions();
        permissions.set_readonly(true);
        file.set_permissions(permissions)?;
        file.sync_all()
    }
}

/// Publish a synced, same-directory replacement for a protected migration archive.
/// The caller owns the migration lock and revalidates the expected bytes before each attempt.
pub fn publish_memory_archive(
    path: &Path,
    mut draft: tempfile::NamedTempFile,
    mut validate: impl FnMut() -> io::Result<()>,
) -> io::Result<()> {
    draft.as_file().sync_all()?;
    let mut retries = 0;
    loop {
        validate()?;
        #[cfg(windows)]
        let protection = writable_archive(path)?;
        match draft.persist(path) {
            Ok(file) => {
                drop(file);
                protect_memory_file(path)?;
                return Ok(());
            }
            Err(error) => {
                #[cfg(windows)]
                if let Some((identity, permissions)) = protection {
                    if archive_identity(path)? != identity {
                        return Err(io::Error::other("memory archive replaced during retry"));
                    }
                    std::fs::set_permissions(path, permissions)?;
                }
                if retries == 20 || !crate::lock::windows_lock_conflict(&error.error) {
                    return Err(error.error);
                }
                draft = error.file;
                retries += 1;
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
        }
    }
}

#[cfg(windows)]
fn archive_identity(path: &Path) -> io::Result<(u64, u64)> {
    platform::physical_file_key(path)
        .map_err(|error| io::Error::other(format!("read archive identity: {error}")))
}

#[cfg(windows)]
fn writable_archive(path: &Path) -> io::Result<Option<((u64, u64), std::fs::Permissions)>> {
    let metadata = std::fs::symlink_metadata(path)?;
    if !metadata.is_file() || platform::is_reparse_point(&metadata) {
        return Err(io::Error::other("memory archive is not a regular file"));
    }
    let original = metadata.permissions();
    if !original.readonly() {
        return Ok(None);
    }
    let identity = archive_identity(path)?;
    let mut writable = original.clone();
    writable.set_readonly(false);
    // SetFileAttributes closes its metadata handle before MoveFileEx attempts
    // the replacement. File::set_permissions retains a destination handle.
    std::fs::set_permissions(path, writable)?;
    Ok(Some((identity, original)))
}

pub fn sync_memory_directory(path: &Path) -> io::Result<()> {
    platform::sync_dir(path)
}

/// Detach a legacy name into a private pending path without replacing anything.
pub fn detach_memory_source(path: &Path, pending: &Path) -> Result<(), StoreError> {
    platform::rename_noreplace(path, pending)
}

/// Compare opened file identities, including NTFS file IDs where metadata
/// timestamps are insufficient to distinguish two names for the same inode.
pub fn memory_sources_distinct(first: &Path, second: &Path) -> io::Result<bool> {
    let first = open_memory_source(first)?;
    let second = open_memory_source(second)?;
    #[cfg(unix)]
    {
        Ok(platform::metadata_dev_ino(&first.metadata()?)
            != platform::metadata_dev_ino(&second.metadata()?))
    }
    #[cfg(windows)]
    {
        Ok(same_file::Handle::from_file(first)? != same_file::Handle::from_file(second)?)
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use std::{fs, io::Write, os::windows::fs::OpenOptionsExt};

    #[test]
    fn protected_archive_replacement_rechecks_after_a_sharing_conflict() {
        let temp = tempfile::tempdir().unwrap();
        let archive = temp.path().join("items.jsonl");
        fs::write(&archive, b"old complete archive").unwrap();
        protect_memory_file(&archive).unwrap();
        let mut blocking_reader = Some(
            fs::OpenOptions::new()
                .read(true)
                .share_mode(0x1 | 0x2) // FILE_SHARE_READ | FILE_SHARE_WRITE
                .open(&archive)
                .unwrap(),
        );
        let mut draft = tempfile::NamedTempFile::new_in(temp.path()).unwrap();
        draft.write_all(b"clean complete archive").unwrap();
        let mut attempts = 0;
        publish_memory_archive(&archive, draft, || {
            attempts += 1;
            assert_eq!(fs::read(&archive).unwrap(), b"old complete archive");
            assert!(fs::metadata(&archive).unwrap().permissions().readonly());
            if attempts == 2 {
                drop(blocking_reader.take());
            }
            Ok(())
        })
        .unwrap();
        assert!(attempts >= 2);
        assert_eq!(fs::read(&archive).unwrap(), b"clean complete archive");
        assert!(fs::metadata(&archive).unwrap().permissions().readonly());
    }
}

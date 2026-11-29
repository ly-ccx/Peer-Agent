//! Filesystem primitives shared by the offline memory migration and its writer gate.
use crate::{StoreError, platform};
use std::{fs::File, io, path::Path};

pub struct MemoryMigrationLock(platform::DirectoryGuard);

impl MemoryMigrationLock {
    pub fn acquire(directory: &Path) -> Result<Self, StoreError> {
        platform::DirectoryGuard::lock_nonblocking(directory).map(Self)
    }

    pub fn acquire_writer(directory: &Path) -> Result<Self, StoreError> {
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

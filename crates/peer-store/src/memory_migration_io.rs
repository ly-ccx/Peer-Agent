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

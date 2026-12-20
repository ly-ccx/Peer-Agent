//! Fixed observations of the append-only Evidence log.
use crate::{DirectoryLock, StoreError, files, platform};
use std::{fs::File, io, path::Path, sync::atomic::AtomicBool, time::Duration};

pub(super) const LOCK_WAIT: Duration = Duration::from_secs(2);

pub(crate) struct EvidenceSnapshot {
    file: same_file::Handle,
    version: files::FileIdentity,
}

impl EvidenceSnapshot {
    pub(super) fn open(path: &Path) -> Result<Option<Self>, StoreError> {
        match platform::open_readonly_nofollow(path) {
            Ok(file) => {
                let metadata = file.metadata().map_err(|_| StoreError::ReadFailed)?;
                if !metadata.is_file() {
                    return Err(StoreError::ReadFailed);
                }
                Ok(Some(Self {
                    file: same_file::Handle::from_file(file).map_err(|_| StoreError::ReadFailed)?,
                    version: files::from_metadata(&metadata),
                }))
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(_) => Err(StoreError::ReadFailed),
        }
    }

    pub(super) fn committed(
        path: &Path,
        cancel: Option<&AtomicBool>,
    ) -> Result<Option<Self>, StoreError> {
        if files::identity(path)?.is_none() {
            return Ok(None);
        }
        // The registration lock is held only while sampling the file. A writer
        // may be between write_all and sync_all, even at a complete newline.
        let _lock = DirectoryLock::acquire(path, LOCK_WAIT, cancel)?;
        Self::open(path)?
            .ok_or(StoreError::VersionChanged)
            .map(Some)
    }

    pub(super) fn size(&self) -> u64 {
        self.version.size
    }

    pub(super) fn file(&self) -> &File {
        self.file.as_file()
    }

    fn check_current(&self, named: &Self) -> Result<(), StoreError> {
        if self.file != named.file
            || named.size() < self.size()
            || (named.size() == self.size() && named.version != self.version)
        {
            return Err(StoreError::VersionChanged);
        }
        Ok(())
    }

    pub(super) fn current(&self, path: &Path) -> Result<Self, StoreError> {
        let named = Self::open(path)?.ok_or(StoreError::VersionChanged)?;
        self.check_current(&named)?;
        Ok(named)
    }

    pub(super) fn extend(
        &mut self,
        path: &Path,
        cancel: Option<&AtomicBool>,
    ) -> Result<(), StoreError> {
        if self.current(path)?.size() > self.size() {
            let _lock = DirectoryLock::acquire(path, LOCK_WAIT, cancel)?;
            self.version = self.current(path)?.version;
        }
        Ok(())
    }

    pub(super) fn version(&self) -> &files::FileIdentity {
        &self.version
    }
}

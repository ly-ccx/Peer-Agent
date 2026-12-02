//! Fixed observations of the append-only Evidence log.
use crate::{DirectoryLock, StoreError, durable_jsonl as log, files, platform};
use sha2::{Digest, Sha256};
use std::{
    fs::File,
    io::{self, Read, Seek, SeekFrom},
    path::Path,
    sync::atomic::AtomicBool,
    time::Duration,
};

pub(super) const LOCK_WAIT: Duration = Duration::from_secs(2);

pub(super) struct EvidenceRecordLocation {
    pub offset: u64,
    pub size: u64,
    pub digest: sha2::digest::Output<Sha256>,
}

pub(crate) struct EvidenceSnapshot {
    file: same_file::Handle,
    version: files::FileIdentity,
    pub(super) proofs: Vec<EvidenceRecordLocation>,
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
                    proofs: Vec::new(),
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

    fn digest_range(
        &self,
        offset: u64,
        mut remaining: u64,
        cancel: Option<&AtomicBool>,
    ) -> Result<sha2::digest::Output<Sha256>, StoreError> {
        let mut file = self.file();
        file.seek(SeekFrom::Start(offset))
            .map_err(|_| StoreError::ReadFailed)?;
        let mut hash = Sha256::new();
        let mut buffer = [0; 64 * 1024];
        while remaining > 0 {
            log::check_cancel(cancel)?;
            let count = remaining.min(buffer.len() as u64) as usize;
            file.read_exact(&mut buffer[..count]).map_err(|error| {
                if error.kind() == io::ErrorKind::UnexpectedEof {
                    StoreError::VersionChanged
                } else {
                    StoreError::ReadFailed
                }
            })?;
            remaining -= count as u64;
            hash.update(&buffer[..count]);
        }
        Ok(hash.finalize())
    }

    pub(super) fn verify_bytes(
        &self,
        expected: Sha256,
        cancel: Option<&AtomicBool>,
    ) -> Result<(), StoreError> {
        if self.digest_range(0, self.size(), cancel)? != expected.finalize() {
            return Err(StoreError::VersionChanged);
        }
        Ok(())
    }

    pub(super) fn verify_proofs(&self, path: &Path) -> Result<(), StoreError> {
        let named = self.current(path)?;
        for proof in &self.proofs {
            if named.digest_range(proof.offset, proof.size, None)? != proof.digest {
                return Err(StoreError::VersionChanged);
            }
        }
        named.current(path)?;
        Ok(())
    }

    pub(super) fn version(&self) -> &files::FileIdentity {
        &self.version
    }
}

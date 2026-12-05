use crate::platform::memory::MemoryDirectory;
use peer_protocol::memory::MemoryErrorCode;
use std::{path::Path, sync::Arc};

/// An open directory identity. Unix creates children relative to the handle and
/// Windows holds the verified parent open without sharing delete/rename access.
#[derive(Clone)]
pub struct BoundDirectory(Arc<MemoryDirectory>);

impl BoundDirectory {
    pub fn open(path: &Path) -> Result<Self, MemoryErrorCode> {
        MemoryDirectory::root(path).map(Self)
    }

    pub fn path(&self) -> &Path {
        self.0.path()
    }

    pub fn check_current(&self) -> Result<(), MemoryErrorCode> {
        self.0.check_current()
    }

    pub fn publish_child(&self, staged: &str, destination: &str) -> Result<(), MemoryErrorCode> {
        self.0.publish_child_directory(staged, destination)
    }

    pub fn create_child(&self, name: &str) -> Result<Self, MemoryErrorCode> {
        self.0.create_exclusive_child(name).map(Self)
    }

    pub(crate) fn child(&self, name: &str, create: bool) -> Result<Self, MemoryErrorCode> {
        validate_name(name)?;
        self.0.child(name, create).map(Self)
    }

    pub(crate) fn names(&self) -> Result<Vec<String>, MemoryErrorCode> {
        self.0.names()
    }

    /// Read a bounded regular child from this verified directory identity.
    pub fn read_file(&self, name: &str, limit: usize) -> Result<Option<Vec<u8>>, MemoryErrorCode> {
        validate_name(name)?;
        Ok(self.0.read(name, limit)?.map(|file| file.bytes))
    }

    pub(crate) fn write_file(
        &self,
        name: &str,
        bytes: &[u8],
        before_publish: impl FnOnce() -> Result<(), MemoryErrorCode>,
    ) -> Result<(), MemoryErrorCode> {
        validate_name(name)?;
        let staged = format!(".peer-stage-{}", uuid::Uuid::new_v4());
        self.0.stage(&staged, bytes)?;
        let key = self
            .0
            .file_key(&staged)?
            .ok_or(MemoryErrorCode::StorageUnavailable)?;
        let result = before_publish().and_then(|()| self.0.replace(&staged, name));
        if result.is_err() {
            let _ = self.0.unlink_stage(&staged, &key);
        }
        result
    }

    pub(crate) fn remove_file(&self, name: &str) -> Result<(), MemoryErrorCode> {
        validate_name(name)?;
        if let Some(key) = self.0.file_key(name)? {
            self.0.unlink_stage(name, &key)?;
        }
        Ok(())
    }
}

fn validate_name(name: &str) -> Result<(), MemoryErrorCode> {
    if name.contains(['\\', ':'])
        || Path::new(name).file_name() != Some(name.as_ref())
        || !matches!(
            Path::new(name).components().next(),
            Some(std::path::Component::Normal(_))
        )
    {
        return Err(MemoryErrorCode::PathEscape);
    }
    Ok(())
}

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
}

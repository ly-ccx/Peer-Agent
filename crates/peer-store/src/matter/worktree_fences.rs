//! ADR 160. The domain owns both the migration and the scoped read implementation.
use super::*;

pub const MIGRATION: Option<(u32, &str)> = None;

impl MatterRead<'_> {
    pub fn has_unreconciled_fence(&self, _id: &str) -> MatterStoreResult<bool> {
        Err(MatterStoreError::Schema {
            found: self.version,
            supported: SCHEMA_VERSION,
        })
    }
}

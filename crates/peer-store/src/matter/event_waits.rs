//! ADR 160. The domain owns both the migration and the scoped read implementation.
use super::*;

pub const MIGRATION: Option<(u32, &str)> = None;

impl MatterRead<'_> {
    pub fn armed_wait_count(&self, _id: &str) -> MatterStoreResult<u64> {
        Err(MatterStoreError::Schema {
            found: self.version,
            supported: SCHEMA_VERSION,
        })
    }
}

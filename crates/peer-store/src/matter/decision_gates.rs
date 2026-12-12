//! ADR 160. The domain owns both the migration and the scoped read implementation.
use super::*;

pub const MIGRATION: Option<(u32, &str)> = None;

impl MatterRead<'_> {
    pub fn open_gate(&self, _id: &str) -> MatterStoreResult<Option<Value>> {
        Err(MatterStoreError::Schema {
            found: self.version,
            supported: SCHEMA_VERSION,
        })
    }
}

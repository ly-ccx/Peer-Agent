//! Static domain hooks. Stores and projection share the caller's snapshot.
mod cite;
mod gates;
mod handoff;
pub mod services;
mod waits;
pub(crate) mod workbench;
use peer_store::matter::{MatterRead, MatterStoreResult, MatterWrite};
use serde_json::Value;

pub(crate) fn revision(
    tx: &MatterWrite<'_>,
    id: &str,
    doc: &Value,
    before: bool,
) -> MatterStoreResult<()> {
    if before {
        waits::before_terminal(tx, id, doc)?;
        workbench::before_terminal(tx, id, doc)?;
        gates::before_terminal(tx, id, doc)
    } else {
        waits::after_revision(tx, id, doc)?;
        workbench::after_revision(tx, id, doc)?;
        gates::after_revision(tx, id, doc)
    }
}
pub(crate) fn project_detail(
    tx: &peer_store::matter::DetailSnapshot,
    id: &str,
    doc: &mut Value,
) -> MatterStoreResult<()> {
    if tx.matter_id() != id {
        return Err(peer_store::matter::MatterStoreError::Unavailable);
    }
    waits::project_detail(tx, doc)?;
    workbench::project_detail(tx, doc)?;
    gates::project_detail(tx, id, doc)
}
pub(crate) use workbench::admit_execution;

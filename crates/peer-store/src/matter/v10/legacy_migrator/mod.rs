//! Offline migration and archival compatibility. The live opener retains
//! header validation, writer fencing and the existing typed command adapter.
use super::*;
pub mod alias_proof;
mod bindings;
mod compat;
pub mod cutover;
pub mod importer;
pub mod legacy_archive;
mod legacy_resource;
pub mod legacy_window;
pub mod shadow_verifier;
pub(super) mod upgrade;
pub use legacy_resource::LegacyResource;
#[cfg(test)]
mod wave3_tests;

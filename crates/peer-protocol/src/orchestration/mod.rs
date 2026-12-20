//! ADR 160. Only static descriptions may enter System Context.
mod catalog;
mod schema;
pub use schema::*;
mod errors;
mod wire;
pub use catalog::*;
pub use errors::*;
pub use wire::*;
mod gates;
mod waits;
mod workbench;

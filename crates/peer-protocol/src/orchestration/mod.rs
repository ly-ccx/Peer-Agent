//! ADR 160. Only static descriptions may enter System Context.
mod catalog;
pub mod group;
mod managed;
pub use managed::*;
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

#![forbid(unsafe_code)]
//! Local computer-use admission and execution contracts (ADR 157).
//! The enclosing Desktop host supplies verified identities, permission decisions,
//! single-writer storage, and the reviewed OS and CDP adapters.

mod domain;
mod driver;
mod host;
mod lifecycle;
mod policy;
mod screen;

pub mod helper;
#[cfg(feature = "test-fixtures")]
pub mod synthetic;

pub use domain::*;
pub use driver::*;
pub use host::*;
pub use lifecycle::*;
pub use policy::*;
pub use screen::*;

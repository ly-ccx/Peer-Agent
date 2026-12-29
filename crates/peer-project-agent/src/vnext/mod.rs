//! Isolated ADR 163 host. Construction is explicit and never opens the live store.
pub mod actions;
pub mod authority;
pub mod context;
pub mod conversation;
#[cfg(feature = "local-daily")]
pub mod desktop_retry;
pub mod engine;
pub mod host;
pub mod input;
pub mod offline;
pub mod projection;
pub mod scheduler;
use peer_store::matter::v10 as db;
#[derive(Debug, PartialEq, Eq)]
pub enum VNextError {
    PermissionDenied,
    StaleEpoch,
    SourceMissing,
    ContextIncomplete {
        missing_ref: String,
        reason: &'static str,
    },
    Conflict,
    Retryable,
    Superseded,
    InfraUnavailable,
    Incompatible,
    Interrupted,
    EffectUnknown,
}
impl From<db::Error> for VNextError {
    fn from(e: db::Error) -> Self {
        use db::Error::*;
        match e {
            Fenced => Self::StaleEpoch,
            OperationConflict | Conflict | EvidenceConflict | DigestConflict => Self::Conflict,
            Sql(rusqlite::Error::QueryReturnedNoRows) => Self::SourceMissing,
            Io(_) => Self::Retryable,
            Unknown => Self::EffectUnknown,
            Invalid | Version(_) => Self::Incompatible,
            _ => Self::InfraUnavailable,
        }
    }
}
pub type Result<T> = std::result::Result<T, VNextError>;
#[cfg(test)]
mod tests;

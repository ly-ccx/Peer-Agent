#![forbid(unsafe_code)]

mod approval;
mod connection;
mod d3;
mod identity;
mod mirror;
mod pairing;
mod push;

pub use approval::*;
pub use connection::*;
pub use d3::*;
pub use identity::*;
pub use mirror::*;
pub use pairing::*;
pub use push::*;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("invalid mobile protocol data")]
    Invalid,
    #[error("remote identity or cryptographic proof rejected")]
    Authentication,
    #[error("pairing offer expired")]
    Expired,
    #[error("pairing offer already consumed or unavailable")]
    PairingUnavailable,
    #[error("device authorization revoked or unavailable")]
    Revoked,
    #[error("no authenticated connection")]
    Offline,
    #[error("operation conflicts with current state")]
    Conflict,
    #[error("host rejected request: {0:?}")]
    Rejected(Box<Rejection>),
    #[error("sync gap: expected event {expected}")]
    SyncGap { expected: u64 },
    #[error("local database operation failed")]
    Storage(#[from] rusqlite::Error),
    #[error("secure random number generation failed")]
    Random,
}

pub type Result<T> = std::result::Result<T, Error>;

fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
}

fn random_key() -> Result<[u8; 32]> {
    let mut key = [0; 32];
    getrandom::fill(&mut key).map_err(|_| Error::Random)?;
    Ok(key)
}

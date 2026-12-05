#![forbid(unsafe_code)]
//! Managed browser surfaces. Endpoints and CDP frames stay inside this crate.
pub mod explicit_attach;
pub mod host_bridge;
mod transport;
pub use peer_protocol::browser::TargetKind;
pub use tokio_util::sync::CancellationToken;
pub use transport::{
    CdpEvent, CdpTarget, CdpTransport, DialogInputReceipt, Method, WebSocketCdpTransport,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BrowserError {
    TargetKindUnavailable,
    BrowserUnavailable,
    ProfileUnavailable,
    GuiUnavailable,
    UnsupportedCapability,
    Cancelled,
    Timeout,
    Disconnected,
    EventContinuityLost,
    StaleElementRef,
    Paused,
    Busy,
    Unknown,
    OriginDenied,
    NavigationFailed,
    UnstableOrObstructed,
    SensitiveControl,
    TransferRequired,
    Protocol,
    CleanupIncomplete,
}
pub mod egress;
mod lease;
pub mod managed;
pub mod named_profile;

pub mod supervisor;

pub mod action;
pub mod observation;
pub mod screenshot;
pub mod transfer;
pub mod wait;

#[cfg(test)]
#[path = "../tests/fixture/comparison.rs"]
mod comparison;

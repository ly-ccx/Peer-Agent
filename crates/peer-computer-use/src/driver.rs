use crate::{
    ActionKind, DeliveryMode, DesktopAction, FilteredTree, Preflight, ReasonCode, RedactedFrame,
    Sha256Digest, SurfaceSafety, WindowStamp,
};
use std::time::Instant;

pub struct WindowFacts {
    pub stamp: WindowStamp,
    pub safety: SurfaceSafety,
}

pub struct DriverObservation {
    pub tree: FilteredTree,
    pub frame: Option<RedactedFrame>,
}

#[derive(Clone, PartialEq, Eq)]
pub enum Effect {
    /// A postcondition tied to the actual operation and a stable semantic state.
    VerifiedChange(Sha256Digest),
    VerifiedUnchanged,
    Acknowledged,
    Unknown,
}

pub struct Primitive<'a> {
    pub target: &'a WindowStamp,
    pub action: &'a DesktopAction,
    pub delivery: DeliveryMode,
    pub element_token: Option<u64>,
    pub fence: Option<u64>,
    pub epoch: u64,
    pub deadline: Instant,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DriverCompletion {
    Quiesced,
    Unconfirmed,
}

pub struct DispatchResult {
    pub effect: Effect,
    pub completion: DriverCompletion,
}

/// Implemented only by trusted Desktop adapters. Identity/safety reads may
/// inspect metadata, never protected content. Adapter work obeys deadlines,
/// with independent stop/close and no fallback, retries, or focus stealing.
/// Before accessing content or starting an OS write the adapter must invoke
/// the host guard in the same serialized OS path as its final identity/safety
/// and hit checks. After it succeeds, errors are conservatively unknown.
pub trait DesktopOsDriver: Send + Sync + 'static {
    fn ready(&self) -> bool;
    fn probe(&self, deadline: Instant) -> Result<Preflight, ReasonCode>;
    fn identify(&self, target: &WindowStamp, deadline: Instant) -> Result<WindowFacts, ReasonCode>;
    fn supports(&self, action: ActionKind, delivery: DeliveryMode) -> bool;
    fn observe(
        &self,
        primitive: &Primitive<'_>,
        guard: &mut dyn FnMut() -> Result<(), ReasonCode>,
    ) -> Result<DriverObservation, ReasonCode>;
    fn dispatch(
        &self,
        primitive: &Primitive<'_>,
        guard: &mut dyn FnMut() -> Result<(), ReasonCode>,
    ) -> Result<DispatchResult, ReasonCode>;
    fn stop(&self, epoch: u64, deadline: Instant) -> DriverCompletion;
    fn close(&self);
}

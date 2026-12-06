use crate::{
    ActionKind, ActionReceipt, CallId, Effect, Owner, ReasonCode, Sha256Digest, WindowStamp,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::VecDeque,
    sync::atomic::{AtomicBool, Ordering},
    time::Instant,
};

#[derive(Clone, Default)]
pub struct Cancellation(std::sync::Arc<AtomicBool>);

impl Cancellation {
    pub fn cancel(&self) {
        self.0.store(true, Ordering::Release);
    }

    pub fn cancelled(&self) -> bool {
        self.0.load(Ordering::Acquire)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LeaseState {
    Active,
    Draining,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ForegroundLease {
    pub id: String,
    pub fence: u64,
    pub epoch: u64,
    pub owner: Owner,
    pub target: WindowStamp,
    pub expires: Instant,
}

/// Production implements this at the ADR 151 store seam. Expiry does not
/// clear a lease which might still have input queued in the OS.
pub trait ForegroundLeases: Send + Sync + 'static {
    fn cleanup_pending(&self) -> Result<bool, ReasonCode> {
        Ok(false)
    }

    fn acquire(
        &self,
        owner: &Owner,
        target: &WindowStamp,
        epoch: u64,
        expires: Instant,
    ) -> Result<ForegroundLease, ReasonCode>;
    fn check(&self, lease: &ForegroundLease, now: Instant) -> Result<(), ReasonCode>;
    fn release_quiesced(&self, lease: &ForegroundLease) -> Result<(), ReasonCode>;
}

#[derive(Clone)]
pub struct IncompleteDispatch {
    pub intent: ActionReceipt,
    pub lease: Option<ForegroundLease>,
}

/// Existing host-owned persistence seam. Reserve must atomically commit
/// a unique thin intent before any input can reach the OS. Settle is
/// insert-once and returns the original result on every duplicate.
/// Recovery returns every unclean intent even if it already settled unknown.
/// Implementations may not persist action text, pixels, screen labels or refs.
pub trait DispatchJournal: Send + Sync + 'static {
    fn reserve(&self, intent: &IncompleteDispatch) -> Result<(), ReasonCode>;
    fn settled(&self, call: &CallId) -> Result<Option<ActionReceipt>, ReasonCode>;
    fn settle_once(&self, receipt: ActionReceipt) -> Result<ActionReceipt, ReasonCode>;
    fn unclean(&self) -> Result<Vec<IncompleteDispatch>, ReasonCode>;
    fn mark_quiesced(&self, call: &CallId) -> Result<(), ReasonCode>;
    fn unresolved(&self, owner: &Owner) -> Result<bool, ReasonCode>;
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ProgressDecision {
    Continue,
    Remind,
    Stalled,
}

#[derive(Clone, Eq, PartialEq, Serialize, Deserialize)]
struct StableFact {
    target: Sha256Digest,
    operation: u8,
    intent: Sha256Digest,
    effect: Option<Sha256Digest>,
    no_change: bool,
}

#[derive(Default, Serialize, Deserialize)]
pub(crate) struct StallState {
    recent: VecDeque<(Sha256Digest, Sha256Digest)>,
    previous: Option<StableFact>,
    repeating: u8,
    no_progress: u8,
    reminded: bool,
    stalled: bool,
}

impl StallState {
    pub(crate) fn stalled(&self) -> bool {
        self.stalled
    }

    pub(crate) fn settle(
        &mut self,
        target: Sha256Digest,
        action: ActionKind,
        intent: Sha256Digest,
        effect: &Effect,
    ) -> ProgressDecision {
        let (effect, no_change) = match effect {
            Effect::VerifiedChange(hash) => (Some(*hash), false),
            Effect::VerifiedUnchanged => (None, true),
            Effect::Acknowledged => (None, false),
            Effect::Unknown => return ProgressDecision::Continue,
        };
        if self.stalled {
            return ProgressDecision::Stalled;
        }
        let fact = StableFact {
            target,
            operation: action as u8,
            intent,
            effect,
            no_change,
        };
        if let Some(hash) = effect
            && !self.recent.contains(&(target, hash))
        {
            self.recent.push_back((target, hash));
            if self.recent.len() > 128 {
                self.recent.pop_front();
            }
            self.previous = Some(fact);
            self.repeating = 1;
            self.no_progress = 0;
            self.reminded = false;
            return ProgressDecision::Continue;
        }
        self.repeating = if self.previous.as_ref() == Some(&fact) {
            self.repeating.saturating_add(1)
        } else {
            1
        };
        self.previous = Some(fact);
        self.no_progress = self.no_progress.saturating_add(1);
        if self.reminded {
            self.stalled = true;
            ProgressDecision::Stalled
        } else if self.repeating >= 3 || self.no_progress >= 5 {
            self.reminded = true;
            ProgressDecision::Remind
        } else {
            ProgressDecision::Continue
        }
    }
}

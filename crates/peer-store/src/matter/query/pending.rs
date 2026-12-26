//! Discard an outstanding reply when a different registration of its own
//! workspace is observed before adoption. No remembered head or auth grant.
use super::*;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, Weak};

#[derive(Default)]
pub(in crate::matter) struct Pending(Mutex<Vec<Weak<Registration>>>);

pub(super) struct Registration {
    claims: Claims,
    invalid: AtomicBool,
}

pub(super) type Owners = std::collections::HashMap<String, Principal>;
enum Claims {
    One(String, Principal),
    Batch(Arc<Owners>),
}
impl Claims {
    fn get(&self, scope: &str) -> Option<&Principal> {
        match self {
            Self::One(key, p) => (key == scope).then_some(p),
            Self::Batch(items) => items.get(scope),
        }
    }
}
pub(super) enum Ticket {
    Missing,
    Host,
    Registered(Arc<Registration>),
}
impl Pending {
    fn remember(&self, claims: Claims) -> MatterStoreResult<Arc<Registration>> {
        let current = Arc::new(Registration {
            claims,
            invalid: AtomicBool::new(false),
        });
        let mut active = self.0.lock().map_err(|_| E::Unavailable)?;
        active.retain(|w| w.strong_count() != 0);
        if active.len() >= 3 * v10::actor::RO_POOL_SIZE {
            return Err(E::Busy);
        }
        active.push(Arc::downgrade(&current));
        Ok(current)
    }
    fn compare(
        &self,
        scope: &str,
        source: Option<&Principal>,
        current: Option<&Arc<Registration>>,
    ) -> MatterStoreResult<()> {
        let active = self.0.lock().map_err(|_| E::Unavailable)?;
        for old in active.iter().filter_map(Weak::upgrade) {
            if current.is_some_and(|same| Arc::ptr_eq(same, &old)) {
                continue;
            }
            if let Some(known) = old.claims.get(scope)
                && source != Some(known)
            {
                old.invalid.store(true, Ordering::Relaxed);
            }
        }
        Ok(())
    }
    pub(super) fn observe(&self, scope: &str, principal: &Principal) -> MatterStoreResult<Ticket> {
        if principal.is_none() {
            return Ok(Ticket::Host);
        }
        let current = self.remember(Claims::One(scope.to_owned(), principal.clone()))?;
        self.compare(scope, Some(principal), Some(&current))?;
        Ok(Ticket::Registered(current))
    }
    pub(super) fn batch(&self, owners: &Arc<Owners>) -> MatterStoreResult<Ticket> {
        if owners.is_empty() {
            return Ok(Ticket::Host);
        }
        let current = self.remember(Claims::Batch(Arc::clone(owners)))?;
        // One bounded lookup per lock, even for a large inventory.
        for (scope, p) in owners.iter() {
            budget()?;
            self.compare(scope, Some(p), Some(&current))?;
        }
        Ok(Ticket::Registered(current))
    }
    pub(super) fn invalidate(&self, scope: &str) {
        let _ = self.compare(scope, None, None);
    }
    pub(super) fn accept(
        &self,
        pool: &RoPool,
        ticket: &Ticket,
        deadline: Instant,
    ) -> MatterStoreResult<()> {
        let _delivery = self.0.lock().map_err(|_| E::Unavailable)?;
        let stale = match ticket {
            Ticket::Missing => pool.bound(),
            Ticket::Host => false,
            Ticket::Registered(ticket) => ticket.invalid.load(Ordering::Relaxed),
        };
        if stale || !pool.accepting() {
            return Err(E::Unavailable);
        }
        if Instant::now() >= deadline {
            return Err(E::Busy);
        }
        Ok(())
    }
}

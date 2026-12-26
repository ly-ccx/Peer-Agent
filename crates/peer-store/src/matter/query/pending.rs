//! Discard an outstanding reply when a different registration of its own
//! workspace is observed before adoption. No remembered head or auth grant.
use super::*;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, Weak};

#[derive(Default)]
pub(in crate::matter) struct Pending(Mutex<Vec<Weak<Registration>>>);

pub(super) struct Registration {
    scope: String,
    principal: Principal,
    invalid: AtomicBool,
}

pub(super) enum Ticket {
    Missing,
    Host,
    Registered(Arc<Registration>),
}
impl Pending {
    fn visit(
        &self,
        scope: &str,
        principal: &Principal,
        insert: bool,
    ) -> MatterStoreResult<Option<Arc<Registration>>> {
        let mut active = self.0.lock().map_err(|_| E::Unavailable)?;
        active.retain(|weak| {
            let Some(old) = weak.upgrade() else {
                return false;
            };
            if old.scope == scope && (!insert || old.principal != *principal) {
                old.invalid.store(true, Ordering::Relaxed);
            }
            true
        });
        if !insert {
            return Ok(None);
        }
        if active.len() >= 3 * v10::actor::RO_POOL_SIZE {
            return Err(E::Busy);
        }
        let current = Arc::new(Registration {
            scope: scope.to_owned(),
            principal: principal.clone(),
            invalid: AtomicBool::new(false),
        });
        active.push(Arc::downgrade(&current));
        Ok(Some(current))
    }

    pub(super) fn observe(&self, scope: &str, principal: &Principal) -> MatterStoreResult<Ticket> {
        if principal.is_none() {
            return Ok(Ticket::Host);
        }
        self.visit(scope, principal, true)?
            .map(Ticket::Registered)
            .ok_or(E::Unavailable)
    }
    pub(super) fn invalidate(&self, scope: &str) {
        // Poison also makes every adoption fail closed.
        let _ = self.visit(scope, &None, false);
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

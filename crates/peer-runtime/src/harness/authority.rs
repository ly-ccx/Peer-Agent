//! An event only invalidates a previous observation. It never grants access.
//! Keep the receiver across protocol frames so racing updates remain visible.
use peer_store::AuthorityEvents;
use std::path::Path;
use tokio::time::{Instant, sleep_until};

const LOST: &str = "runtime_authority_changed";

pub struct AuthorityGuard {
    events: AuthorityEvents,
    expires: Instant,
}

impl AuthorityGuard {
    pub fn subscribe(
        home: &Path,
        workspace: &str,
        admitted: &(dyn Fn() -> bool + Sync),
    ) -> Result<Self, &'static str> {
        let events = AuthorityEvents::subscribe(home, workspace).map_err(|_| LOST)?;
        let mut guard = Self {
            events,
            expires: Instant::now(),
        };
        guard.revalidate(admitted)?;
        Ok(guard)
    }
    pub fn revalidate(&mut self, admitted: &(dyn Fn() -> bool + Sync)) -> Result<(), &'static str> {
        let now = Instant::now();
        self.expires = now + self.events.remaining().map_err(|_| LOST)?;
        if !admitted() {
            return Err(LOST);
        }
        Ok(())
    }
    pub async fn revoked(&mut self, admitted: &(dyn Fn() -> bool + Sync)) {
        loop {
            tokio::select! {
                result=self.events.changed()=>if result.is_err(){return},
                _=sleep_until(self.expires)=>{}
            }
            if self.revalidate(admitted).is_err() {
                return;
            }
        }
    }
}

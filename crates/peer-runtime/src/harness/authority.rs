//! An event only invalidates a previous observation. It never grants access.
//! Keep the receiver across protocol frames so racing updates remain visible.
use peer_store::AuthorityEvents;
use std::{path::Path, time::Duration};
use tokio::time::{Instant, sleep, sleep_until};

const LOST: &str = "runtime_authority_changed";
const TRANSIENT_BACKOFFS_MS: [u64; 5] = [100, 250, 500, 1_000, 2_000];
const TRANSIENT_BUDGET: Duration = Duration::from_secs(10);

/// Three-state authority verdict separating real revocations from transient I/O
/// or lock contention so healthy long-running workers are never falsely killed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AuthorityCheck {
    Valid,
    DowngradedOrReplaced(&'static str),
    TransientError(&'static str),
}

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
    pub fn subscribe_checked(
        home: &Path,
        workspace: &str,
        check: &(dyn Fn() -> AuthorityCheck + Sync),
    ) -> Result<Self, &'static str> {
        let events = AuthorityEvents::subscribe(home, workspace).map_err(|err| match err {
            peer_store::StoreError::LeaseOwnershipLost => "host_lease_takeover",
            peer_store::StoreError::LockBusy | peer_store::StoreError::VersionChanged => {
                "authority_check_unavailable"
            }
            _ => "watcher_lost",
        })?;
        let mut guard = Self {
            events,
            expires: Instant::now(),
        };
        guard.revalidate_checked(check)?;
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
    pub fn revalidate_checked(
        &mut self,
        check: &(dyn Fn() -> AuthorityCheck + Sync),
    ) -> Result<(), &'static str> {
        let now = Instant::now();
        match self.events.remaining() {
            Ok(rem) => self.expires = now + rem,
            Err(peer_store::StoreError::LeaseOwnershipLost) => {
                return Err("host_lease_takeover");
            }
            Err(_) => {
                return Err("watcher_lost");
            }
        }
        match check() {
            AuthorityCheck::Valid => Ok(()),
            AuthorityCheck::DowngradedOrReplaced(code) => Err(code),
            AuthorityCheck::TransientError(code) => Err(code),
        }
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
    /// Wait until authority is genuinely revoked (fail-closed immediately) or a
    /// transient check failure persists past `TRANSIENT_BUDGET`. Returns the
    /// precise machine reason code rather than collapsing everything into
    /// `runtime_authority_changed`.
    pub async fn revoked_checked(
        &mut self,
        check: &(dyn Fn() -> AuthorityCheck + Sync),
    ) -> &'static str {
        let mut transient_since: Option<Instant> = None;
        let mut attempt = 0usize;
        loop {
            if let Some(started) = transient_since {
                let elapsed = started.elapsed();
                if elapsed >= TRANSIENT_BUDGET {
                    return "authority_check_unavailable";
                }
                let backoff = Duration::from_millis(
                    TRANSIENT_BACKOFFS_MS[attempt.min(TRANSIENT_BACKOFFS_MS.len() - 1)],
                )
                .min(TRANSIENT_BUDGET.saturating_sub(elapsed));
                attempt = attempt.saturating_add(1);
                tokio::select! {
                    result = self.events.changed() => if result.is_err() { return "watcher_lost"; },
                    _ = sleep(backoff) => {}
                }
            } else {
                tokio::select! {
                    result = self.events.changed() => if result.is_err() { return "watcher_lost"; },
                    _ = sleep_until(self.expires) => {}
                }
            }
            match self.events.remaining() {
                Ok(rem) => self.expires = Instant::now() + rem,
                Err(peer_store::StoreError::LeaseOwnershipLost) => return "host_lease_takeover",
                Err(peer_store::StoreError::LockBusy | peer_store::StoreError::VersionChanged) => {
                    transient_since.get_or_insert_with(Instant::now);
                    continue;
                }
                Err(_) => return "watcher_lost",
            }
            match check() {
                AuthorityCheck::Valid => {
                    transient_since = None;
                    attempt = 0;
                }
                AuthorityCheck::DowngradedOrReplaced(code) => return code,
                AuthorityCheck::TransientError(_) => {
                    transient_since.get_or_insert_with(Instant::now);
                }
            }
        }
    }
}

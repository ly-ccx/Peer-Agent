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
        let mut guard = Self::observe(home, workspace)?;
        guard.revalidate_checked(check)?;
        Ok(guard)
    }

    pub async fn subscribe_ready(
        home: &Path,
        workspace: &str,
        check: &(dyn Fn() -> AuthorityCheck + Sync),
    ) -> Result<Self, &'static str> {
        let mut guard = Self::observe(home, workspace)?;
        guard.confirm(check).await?;
        Ok(guard)
    }

    fn observe(home: &Path, workspace: &str) -> Result<Self, &'static str> {
        let events = AuthorityEvents::subscribe(home, workspace).map_err(|err| match err {
            peer_store::StoreError::LeaseOwnershipLost => "host_lease_takeover",
            peer_store::StoreError::LockBusy | peer_store::StoreError::VersionChanged => {
                "authority_check_unavailable"
            }
            _ => "watcher_lost",
        })?;
        Ok(Self {
            events,
            expires: Instant::now(),
        })
    }
    pub fn revalidate(&mut self, admitted: &(dyn Fn() -> bool + Sync)) -> Result<(), &'static str> {
        let now = Instant::now();
        self.expires = now + self.events.remaining().map_err(|_| LOST)?;
        if !admitted() {
            return Err(LOST);
        }
        Ok(())
    }
    fn current(&mut self, check: &(dyn Fn() -> AuthorityCheck + Sync)) -> AuthorityCheck {
        use AuthorityCheck::*;
        use peer_store::StoreError;
        let now = Instant::now();
        match self.events.remaining() {
            Ok(rem) => self.expires = now + rem,
            Err(StoreError::LeaseOwnershipLost) => {
                return DowngradedOrReplaced("host_lease_takeover");
            }
            Err(StoreError::LockBusy | StoreError::VersionChanged) => {
                return TransientError("authority_check_unavailable");
            }
            Err(_) => return DowngradedOrReplaced("watcher_lost"),
        }
        check()
    }

    pub fn revalidate_checked(
        &mut self,
        check: &(dyn Fn() -> AuthorityCheck + Sync),
    ) -> Result<(), &'static str> {
        match self.current(check) {
            AuthorityCheck::Valid => Ok(()),
            AuthorityCheck::DowngradedOrReplaced(code) | AuthorityCheck::TransientError(code) => {
                Err(code)
            }
        }
    }

    /// Re-read only the authority facts. No driver operation, request or tool
    /// is created here. A persistent read failure is never a grant.
    pub async fn confirm(
        &mut self,
        check: &(dyn Fn() -> AuthorityCheck + Sync),
    ) -> Result<(), &'static str> {
        let deadline = Instant::now() + TRANSIENT_BUDGET;
        let mut backoff = TRANSIENT_BACKOFFS_MS.iter().copied();
        loop {
            match self.current(check) {
                AuthorityCheck::Valid => return Ok(()),
                AuthorityCheck::DowngradedOrReplaced(reason) => return Err(reason),
                AuthorityCheck::TransientError(_) => {}
            }
            let delay = backoff
                .next()
                .unwrap_or(TRANSIENT_BACKOFFS_MS[TRANSIENT_BACKOFFS_MS.len() - 1]);
            tokio::select! {
                biased;
                _ = sleep_until(deadline) => return Err("authority_check_unavailable"),
                changed = self.events.changed() => changed.map_err(|_| "watcher_lost")?,
                _ = sleep(Duration::from_millis(delay)) => {}
            }
        }
    }

    /// Keep the *same* future pending while an observation is invalid. Unlike a
    /// separate watchdog racing a future, this cannot return an operation's result
    /// during a transient gap or reset the retry budget on each transport frame.
    pub async fn while_valid<T>(
        &mut self,
        check: &(dyn Fn() -> AuthorityCheck + Sync),
        operation: impl std::future::Future<Output = T>,
    ) -> Result<T, &'static str> {
        tokio::pin!(operation);
        loop {
            tokio::select! {
                biased;
                changed = self.events.changed() => changed.map_err(|_| "watcher_lost")?,
                _ = sleep_until(self.expires) => {},
                value = &mut operation => return Ok(value),
            }
            self.confirm(check).await?;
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
        match self
            .while_valid(check, std::future::pending::<std::convert::Infallible>())
            .await
        {
            Err(code) => code,
            Ok(never) => match never {},
        }
    }
}

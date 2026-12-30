//! Only observe admission. A transient read parks the same driver future.
//! Synchronous capability checks still require a positive, current decision.
use super::CancellationToken;
use peer_runtime::harness::{AuthorityCheck, AuthorityGuard};
use std::{future::Future, path::Path};
use tokio::time::Instant;

type Check<'a> = dyn Fn() -> AuthorityCheck + Sync + 'a;

pub(in crate::runner) struct TurnWatch<'a> {
    guard: AuthorityGuard,
    cancel: &'a CancellationToken,
    check: &'a Check<'a>,
    pub(in crate::runner) deadline: Option<Instant>,
}

impl<'a> TurnWatch<'a> {
    pub(in crate::runner) fn new(
        guard: AuthorityGuard,
        cancel: &'a CancellationToken,
        check: &'a Check<'a>,
        deadline: Option<Instant>,
    ) -> Self {
        Self {
            guard,
            cancel,
            check,
            deadline,
        }
    }

    pub(in crate::runner) async fn subscribe(
        home: &Path,
        workspace: &str,
        cancel: &'a CancellationToken,
        check: &'a Check<'a>,
    ) -> Result<Self, &'static str> {
        let guard = tokio::select! {
            biased;
            _ = cancel.cancelled() => return Err("CANCELLED"),
            observed = AuthorityGuard::subscribe_ready(home, workspace, check) => observed?,
        };
        Ok(Self::new(guard, cancel, check, None))
    }

    pub(in crate::runner) async fn confirm(&mut self) -> Result<(), &'static str> {
        tokio::select! {
            biased;
            _ = self.cancel.cancelled() => Err("CANCELLED"),
            _ = timeout(self.deadline) => Err("runtime_turn_timeout"),
            verified = self.guard.confirm(self.check) => verified,
        }
    }

    // The driver can pause the execution clock for an approval. Cancellation
    // and invalidations always remain active, including during a busy re-read.
    pub(super) async fn during<T>(
        &mut self,
        operation: impl Future<Output = T>,
        limit: Option<Instant>,
    ) -> Result<T, &'static str> {
        tokio::select! {
            biased;
            _ = self.cancel.cancelled() => Err("CANCELLED"),
            _ = timeout(limit) => Err("runtime_turn_timeout"),
            value = self.guard.while_valid(self.check, operation) => value,
        }
    }

    pub(in crate::runner) async fn drive<T>(
        &mut self,
        operation: impl Future<Output = Result<T, &'static str>>,
        limit: Option<Instant>,
    ) -> Result<T, &'static str> {
        self.during(operation, limit).await?
    }
}

async fn timeout(limit: Option<Instant>) {
    match limit {
        Some(end) => tokio::time::sleep_until(end).await,
        None => std::future::pending().await,
    }
}

pub(super) fn policy_check<T: PartialEq>(
    observed: Result<T, &'static str>,
    expected: T,
) -> AuthorityCheck {
    use AuthorityCheck::*;
    match observed {
        Ok(current) if current == expected => Valid,
        Ok(_) | Err("access_identity_invalid") => DowngradedOrReplaced("policy_revoked"),
        Err("access_policy_busy" | "access_policy_unavailable") => {
            TransientError("authority_check_unavailable")
        }
        Err(_) => DowngradedOrReplaced("runtime_authority_changed"),
    }
}

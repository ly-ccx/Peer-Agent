//! A background wall-clock guard cancels through the ordinary stop path and
//! keeps polling until the owner settles the execution and its effects.
use crate::CancellationToken;
use std::{
    future::Future,
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};

pub const UNATTENDED_TIMEOUT: Duration = Duration::from_secs(30 * 60);

pub struct BackgroundDeadline {
    parent: CancellationToken,
    token: CancellationToken,
    timeout: Duration,
    expired: AtomicBool,
}

impl BackgroundDeadline {
    pub fn new(parent: &CancellationToken, timeout: Duration) -> Self {
        Self {
            parent: parent.clone(),
            token: parent.child_token(),
            timeout,
            expired: AtomicBool::new(false),
        }
    }

    pub fn token(&self) -> &CancellationToken {
        &self.token
    }

    pub fn timed_out(&self) -> bool {
        self.expired.load(Ordering::Acquire) && !self.parent.is_cancelled()
    }

    pub async fn run<F: Future>(&self, work: F) -> F::Output {
        tokio::pin!(work);
        tokio::select! {
            biased;
            _ = self.parent.cancelled() => work.await,
            output = &mut work => output,
            _ = tokio::time::sleep(self.timeout) => {
                self.expired.store(true, Ordering::Release);
                self.token.cancel();
                work.await
            }
        }
    }
}

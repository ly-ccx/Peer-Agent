//! Both native and external workers hold this lease through terminal publication.
use super::*;
pub(super) struct WorkerRunLease {
    home: std::path::PathBuf,
    scope: String,
    pub(super) run: String,
    pub(super) token: i64,
    pub(super) lost: CancellationToken,
    heartbeat: Option<std::thread::JoinHandle<()>>,
    stop: CancellationToken,
    pub(super) retain: bool,
}

impl WorkerRunLease {
    pub(super) fn token(&self) -> Option<i64> {
        (!self.lost.is_cancelled()).then_some(self.token)
    }
    pub(super) fn new(
        home: &Path,
        scope: &str,
        matter: &str,
        run: &str,
        token: i64,
        cancel: &CancellationToken,
    ) -> Self {
        let lost = CancellationToken::new();
        let cancel = cancel.clone();
        let heartbeat_lost = lost.clone();
        let (beat_home, beat_scope, beat_matter, beat_run) = (
            home.to_owned(),
            scope.to_owned(),
            matter.to_owned(),
            run.to_owned(),
        );
        // Slow, synchronous tools can occupy the entire LocalSet. Give the
        // lease its own clock, and keep it alive until terminal publication.
        let stop = CancellationToken::new();
        let shutdown = stop.clone();
        let on_failure = cancel.clone();
        let heartbeat = std::thread::Builder::new()
            .name("worker-lease".into())
            .spawn(move || {
                let Ok(runtime) = tokio::runtime::Builder::new_current_thread()
                    .enable_time()
                    .build()
                else {
                    heartbeat_lost.cancel();
                    cancel.cancel();
                    return;
                };
                runtime.block_on(async move {
                    let task = spawn_lease_heartbeat(heartbeat_lost, cancel, move || {
                        crate::matter::beat_external_lease_status(
                            &beat_home,
                            &beat_scope,
                            &beat_matter,
                            &beat_run,
                            token,
                        )
                    });
                    tokio::select! {_=shutdown.cancelled()=>{},_=task=>{}}
                });
            })
            .ok();
        if heartbeat.is_none() {
            lost.cancel();
            on_failure.cancel();
        }
        Self {
            stop,
            home: home.to_owned(),
            scope: scope.to_owned(),
            run: run.to_owned(),
            token,
            lost,
            heartbeat,
            retain: false,
        }
    }

    pub(super) fn retain(&mut self) {
        self.retain = true;
    }
}

impl Drop for WorkerRunLease {
    fn drop(&mut self) {
        self.stop.cancel();
        if let Some(thread) = self.heartbeat.take() {
            let _ = thread.join();
        }
        if !self.retain {
            let _ = crate::matter::release_external_lease(
                &self.home,
                &self.scope,
                &self.run,
                self.token,
            );
        }
    }
}

const LEASE_HEARTBEAT_PERIOD: Duration = Duration::from_secs(15);
const LEASE_TTL_WINDOW: Duration = Duration::from_secs(60);
const LEASE_SAFETY_MARGIN: Duration = Duration::from_secs(5);
const LEASE_BUSY_BACKOFFS: [Duration; 3] = [
    Duration::from_secs(3),
    Duration::from_secs(6),
    Duration::from_secs(10),
];

pub(super) fn spawn_lease_heartbeat(
    lost: CancellationToken,
    cancel: CancellationToken,
    mut beat: impl FnMut() -> peer_store::matter::LeaseBeatStatus + Send + 'static,
) -> tokio::task::JoinHandle<()> {
    use peer_store::matter::LeaseBeatStatus;
    let mut last_ok = tokio::time::Instant::now();
    tokio::spawn(async move {
        let mut wait = LEASE_HEARTBEAT_PERIOD;
        let mut busy_attempt = 0usize;
        let mut next_tick = last_ok + wait;
        loop {
            tokio::select! {
                biased;
                _ = cancel.cancelled() => break,
                _ = tokio::time::sleep_until(next_tick) => {}
            }
            if cancel.is_cancelled() {
                break;
            }
            match beat() {
                LeaseBeatStatus::Ok => {
                    last_ok = tokio::time::Instant::now();
                    busy_attempt = 0;
                    wait = LEASE_HEARTBEAT_PERIOD;
                    next_tick = last_ok + wait;
                }
                LeaseBeatStatus::TransientBusy => {
                    let deadline = last_ok + LEASE_TTL_WINDOW.saturating_sub(LEASE_SAFETY_MARGIN);
                    let now = tokio::time::Instant::now();
                    if now >= deadline {
                        lost.cancel();
                        cancel.cancel();
                        break;
                    }
                    let backoff =
                        LEASE_BUSY_BACKOFFS[busy_attempt.min(LEASE_BUSY_BACKOFFS.len() - 1)];
                    busy_attempt = busy_attempt.saturating_add(1);
                    let remaining = deadline.saturating_duration_since(now);
                    wait = backoff.min(remaining);
                    next_tick = now + wait;
                }
                LeaseBeatStatus::FenceLost => {
                    lost.cancel();
                    cancel.cancel();
                    break;
                }
            }
        }
    })
}

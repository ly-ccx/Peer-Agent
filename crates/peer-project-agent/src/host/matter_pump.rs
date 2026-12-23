//! One blocking pass per workspace. A pass covers exactly the tickets issued
//! before it began. Later waiters share the next pass, even if the first
//! caller drops its future while disk work is in progress.
use super::*;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

#[derive(Default)]
pub(super) struct Flight {
    requested: AtomicU64,
    quiet: std::sync::Mutex<Option<(String, Instant, Duration)>>,
    state: Arc<tokio::sync::Mutex<Progress>>,
}
#[derive(Default)]
struct Progress {
    through: u64,
    failure: Option<(&'static str, Instant)>,
}

impl Flight {
    async fn run(&self, job: impl FnOnce() -> Option<Result<(), &'static str>> + Send + 'static) {
        let ticket = self.requested.fetch_add(1, Ordering::AcqRel) + 1;
        let mut state = self.state.clone().lock_owned().await;
        if state.through >= ticket {
            return;
        }
        let through = self.requested.load(Ordering::Acquire);
        if let Err(err) = tokio::task::spawn_blocking(move || {
            let Some(result) = job() else { return };
            state.through = through;
            match result {
                Ok(()) => state.failure = None,
                Err(code)
                    if state.failure.is_none_or(|(old, at)| {
                        old != code || at.elapsed() >= Duration::from_secs(60)
                    }) =>
                {
                    peer_runtime::diagnostics::stderr_line(format_args!(
                        "Matter pump failed: {code}"
                    ));
                    state.failure = Some((code, Instant::now()));
                }
                Err(_) => {}
            }
        })
        .await
        {
            peer_runtime::diagnostics::stderr_line(format_args!("Matter pump task failed: {err}"));
        }
    }
}

impl NativeProjectHost {
    pub async fn settle_worker_matter_async(&self, workspace: &str, cancel: &CancellationToken) {
        self.pump_matter_async(workspace, None, cancel).await
    }

    pub(super) async fn pump_matter_async(
        &self,
        workspace: &str,
        _main: Option<&str>,
        cancel: &CancellationToken,
    ) {
        let Some(epoch) = self.lease_epoch(workspace) else {
            return;
        };
        let flight = self
            .pump_flights
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .entry(workspace.to_owned())
            .or_default()
            .clone();
        let throttle = flight.clone();
        let home = self.data_home.clone();
        let supervisor = self.supervisor.clone();
        let hub = self.coordination.clone();
        let listener = self.matter_changed_listener.clone();
        let workspace = workspace.to_owned();

        let cancel = cancel.clone();
        flight
            .run(move || {
                let valid = || !cancel.is_cancelled() && hub.holds_generation(&workspace, &epoch);
                if !valid() {
                    return None;
                }
                let db = peer_store::matter::MatterStore::new(&home);
                let stamp = || db.observation_stamp().map(|s| format!("{epoch}:{s}"));
                let before = stamp();
                let mut quiet = throttle.quiet.lock().unwrap_or_else(|e| e.into_inner());
                if let Some((key, until, _)) = quiet.as_ref()
                    && Some(key) == before.as_ref()
                    && Instant::now() < *until
                {
                    return Some(Ok(()));
                }
                let result = MatterService::new(&home).reconcile_controls(&supervisor, &workspace);
                let last = quiet.take();
                if (result.as_ref().is_ok_and(Vec::is_empty) || result.is_err())
                    && valid()
                    && let Some(key) = before.filter(|s| stamp().as_ref() == Some(s))
                {
                    let delay = last
                        .filter(|v| v.0 == key)
                        .map_or(Duration::from_millis(100), |v| {
                            (v.2 * 2).min(Duration::from_secs(2))
                        });
                    *quiet = Some((key, Instant::now() + delay, delay));
                }
                drop(quiet);
                if !valid() {
                    return None;
                }
                Some(
                    result
                        .map(|rows| {
                            let callback = listener.lock().ok().and_then(|v| v.clone());
                            if let Some(callback) = callback {
                                for row in rows {
                                    if let (Some(id), Some(revision)) =
                                        (row["matterId"].as_str(), row["revision"].as_u64())
                                    {
                                        callback(&workspace, id, revision);
                                    }
                                }
                            }
                        })
                        .map_err(|err| err.project_error().code),
                )
            })
            .await
    }
}

#[tokio::test]
async fn overlapping_tickets_share_one_trailing_pass() {
    let flight = Arc::new(Flight::default());
    let (started, ready) = tokio::sync::oneshot::channel();
    let (release, wait) = std::sync::mpsc::channel();
    let leader = flight.clone();
    let first = tokio::spawn(async move {
        leader
            .run(move || {
                started.send(()).unwrap();
                wait.recv_timeout(Duration::from_secs(5)).unwrap();
                Some(Ok(()))
            })
            .await;
    });
    ready.await.unwrap();
    let tmp = tempfile::tempdir().unwrap();
    let fact = tmp.path().join("fact");
    let passes = Arc::new(AtomicU64::new(0));
    let mut followers = Vec::new();
    for _ in 0..32 {
        let (flight, fact, passes) = (flight.clone(), fact.clone(), passes.clone());
        followers.push(tokio::spawn(async move {
            flight
                .run(move || {
                    assert_eq!(std::fs::read(fact).unwrap(), b"committed");
                    passes.fetch_add(1, Ordering::SeqCst);
                    Some(Ok(()))
                })
                .await;
        }));
    }
    while flight.requested.load(Ordering::Acquire) < 33 {
        tokio::task::yield_now().await;
    }
    assert_eq!(passes.load(Ordering::SeqCst), 0);
    std::fs::write(fact, b"committed").unwrap();
    release.send(()).unwrap();
    first.await.unwrap();
    for waiter in followers {
        waiter.await.unwrap();
    }
    assert_eq!(passes.load(Ordering::SeqCst), 1);
}

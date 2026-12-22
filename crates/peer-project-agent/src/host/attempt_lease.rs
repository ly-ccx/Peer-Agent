//! Own renewal from the durable claim, including preparation and isolated input.
//! A blocked local model executor must not block its own heartbeat.
use super::*;
use peer_store::matter::v10 as db;
use std::{
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};

pub struct AttemptLease {
    stop: mpsc::Sender<()>,
    worker: Option<thread::JoinHandle<()>>,
}
impl Drop for AttemptLease {
    fn drop(&mut self) {
        let _ = self.stop.send(());
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}
impl NativeProjectHost {
    pub fn input_lease_ms(&self) -> i64 {
        #[cfg(test)]
        if self.short_input_lease {
            return 2000;
        }
        120_000
    }
    pub fn keep_input_alive(
        &self,
        f: db::Fence<'_>,
        epoch: &str,
        a: &db::ClaimedTurnAttempt,
        cancel: &CancellationToken,
    ) -> Result<AttemptLease, ProjectError> {
        if self.host_id() != f.owner || !self.holds_lease_generation(f.workspace, epoch) {
            return Err(ProjectError::code("LEASE_REQUIRED"));
        }
        let hub = self.coordination.clone();
        let (home, workspace, owner, epoch) = (
            self.data_home.clone(),
            f.workspace.to_owned(),
            f.owner.to_owned(),
            epoch.to_owned(),
        );
        let (generation, attempt, lease) = (f.generation, a.attempt_id.clone(), a.lease_generation);
        let ttl = self.input_lease_ms();
        let host_interval = Duration::from_secs(4);
        let interval = if ttl == 2000 {
            Duration::from_millis(300)
        } else {
            host_interval
        };
        let claimed_at = f.now;
        let (stop, rx) = mpsc::channel();
        let cancel = cancel.clone();
        let worker = thread::Builder::new()
            .name("input-lease".into())
            .spawn(move || {
                // Count claim I/O against the first interval, and each refresh
                // against the next one. Never add a full sleep after a slow fsync.
                let elapsed = chrono::Utc::now()
                    .timestamp_millis()
                    .saturating_sub(claimed_at);
                let mut delay =
                    interval.saturating_sub(Duration::from_millis(elapsed.max(0) as u64));
                let mut kernel = None;
                let mut next_host = Instant::now() + delay;
                while let Err(mpsc::RecvTimeoutError::Timeout) = rx.recv_timeout(delay) {
                    if cancel.is_cancelled() {
                        break;
                    }
                    let tick = Instant::now();
                    // Validate the on-disk epoch every tick. Short attempt
                    // leases do not shorten the independent host file lease.
                    if !hub.holds_generation(&workspace, &epoch)
                        || (tick >= next_host
                            && (!matches!(
                                hub.heartbeat(&workspace, chrono::Utc::now().timestamp_millis()),
                                Ok(true)
                            ) || !hub.holds_generation(&workspace, &epoch)))
                    {
                        eprintln!("[peer-scheduler] input heartbeat lost host generation");
                        cancel.cancel();
                        break;
                    }
                    if tick >= next_host {
                        next_host = tick + host_interval;
                    }
                    let result = (|| {
                        let k = match &mut kernel {
                            Some(k) => k,
                            None => kernel.insert(db::MatterKernelV10::open_live(&home)?),
                        };
                        let f = db::Fence {
                            workspace: &workspace,
                            owner: &owner,
                            generation,
                            now: chrono::Utc::now().timestamp_millis(),
                        };
                        k.renew_input_claim(f, &attempt, lease, ttl)
                    })();
                    match result {
                        Ok(true) => delay = interval.saturating_sub(tick.elapsed()),
                        Ok(false) => break, // settled or sealed
                        Err(db::Error::Fenced) => {
                            eprintln!("[peer-scheduler] input heartbeat fenced");
                            cancel.cancel();
                            break;
                        }
                        Err(_) => {
                            // Retry transient I/O. Every retry still requires the original
                            // live writer and claim. Never acquire a successor generation.
                            eprintln!("[peer-scheduler] input heartbeat unavailable, retrying");
                            kernel = None;
                            delay = Duration::from_millis(250);
                        }
                    }
                }
            })
            .map_err(|_| ProjectError::code("LEASE_REQUIRED"))?;
        Ok(AttemptLease {
            stop,
            worker: Some(worker),
        })
    }
}

#[test]
fn cross_ttl_blocked_preparation_then_abandoned_claim_is_recovered_once() {
    use super::foreground::Foreground;
    let home = tempfile::tempdir().unwrap();
    crate::test_model::seed_injected_model(home.path());
    let ws = tempfile::tempdir().unwrap();
    let mut host = NativeProjectHost::new(home.path(), "test", Some(1)).unwrap();
    host.short_input_lease = true;
    let (entry, profile) = host.bind_workspace(ws.path(), Some("Preparation")).unwrap();
    let w = &entry.workspace_id;
    host.ensure_lease(w).unwrap();
    host.submit_user_input(w, "prep-input", "prepare", None)
        .unwrap();
    let mut fg = Foreground::open(&host, &profile).unwrap();
    let fence = fg.fence(&host, w).unwrap();
    let a = fg
        .kernel
        .claim_queued_attempt(
            db::Operation {
                fence,
                key: "prep-claim",
            },
            &fg.logical,
            fence.now + host.input_lease_ms(),
            None,
        )
        .unwrap()
        .unwrap();
    let cancel = CancellationToken::new();
    let keeper = host
        .keep_input_alive(fence, &host.lease_epoch(w).unwrap(), &a, &cancel)
        .unwrap();
    let mut reclaim = |n| {
        let f = db::Fence {
            now: chrono::Utc::now().timestamp_millis(),
            ..fence
        };
        fg.kernel
            .reclaim_expired_leases_batch(
                db::Operation {
                    fence: f,
                    key: &format!("prep-reclaim-{n}"),
                },
                32,
            )
            .unwrap()
            .inputs
    };
    // Neither a LocalSet nor a model poll is running.
    for i in 0..35 {
        thread::sleep(Duration::from_millis(200));
        assert_eq!(reclaim(i), 0)
    }
    assert!(!cancel.is_cancelled());
    drop(keeper);
    thread::sleep(Duration::from_millis(2150));
    assert_eq!(reclaim(35), 1);
    assert_eq!(reclaim(36), 0);
    let db = rusqlite::Connection::open_with_flags(
        home.path().join(peer_store::matter::MATTER_DATABASE),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .unwrap();
    assert!(db.prepare("SELECT 1 FROM turn_attempts WHERE attempt_id=? AND state='effect_unknown' AND retryable=0 AND failure_stage='lease_recovery' AND failure_cause_code='LEASE_EXPIRED' AND user_safe_message IS NOT NULL AND diagnostic_json IS NOT NULL").unwrap().exists([&a.attempt_id]).unwrap());
}

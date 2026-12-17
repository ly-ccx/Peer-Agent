use super::*;
use db::DueKind::{Input, Mail};

#[derive(Default)]
struct Single {
    fail: bool,
    tokens: Vec<CancellationToken>,
}
impl Dispatcher for Single {
    fn single_concurrency(&self, _: &Bot) -> bool {
        true
    }
    fn claim(
        &mut self,
        _: &mut db::MatterKernelV10,
        _: db::DueItem,
        _: i64,
        token: CancellationToken,
    ) -> Result<Job> {
        if self.fail {
            return Err(Error::Conflict);
        }
        self.tokens.push(token.clone());
        Ok(Box::pin(async move {
            token.cancelled().await;
            Box::new(|_: &mut db::MatterKernelV10, _| Ok(())) as Commit
        }))
    }
}

#[tokio::test]
async fn duplicate_and_failed_claim_preserve_original_preemption_target() {
    let dir = tempfile::tempdir().unwrap();
    let mut k = db::MatterKernelV10::open_isolated(dir.path()).unwrap();
    let mut flight = InFlight::default();
    let mut d = Single {
        fail: true,
        ..Single::default()
    };
    let stop = CancellationToken::new();
    let due = |kind| db::DueItem {
        workspace_id: "w".into(),
        bot_id: "b".into(),
        key: "task".into(),
        kind,
        due_at_ms: 1,
    };
    assert_eq!(
        flight.dispatch(&mut k, &mut d, due(Mail), 1, &stop),
        Err(Error::Conflict)
    );
    assert!(
        flight.pending.is_empty()
            && flight.background.is_empty()
            && flight.slots.busy_background_bots.is_empty()
    );

    d.fail = false;
    assert!(
        flight
            .dispatch(&mut k, &mut d, due(Mail), 1, &stop)
            .unwrap()
    );
    assert!(
        !flight
            .dispatch(&mut k, &mut d, due(Mail), 1, &stop)
            .unwrap()
    );
    assert_eq!(d.tokens.len(), 1);
    tokio::task::yield_now().await;
    let original = d.tokens[0].clone();
    d.fail = true;
    assert_eq!(
        flight.dispatch(&mut k, &mut d, due(Input), 1, &stop),
        Err(Error::Conflict)
    );
    assert!(!original.is_cancelled());
    assert!(flight.slots.busy_foreground_bots.is_empty());
    assert_eq!(flight.pending.len(), 1);

    d.fail = false;
    assert!(
        flight
            .dispatch(&mut k, &mut d, due(Input), 1, &stop)
            .unwrap()
    );
    assert!(original.is_cancelled());
    assert!(!d.tokens[1].is_cancelled());
    assert!(
        !flight
            .dispatch(&mut k, &mut d, due(Input), 1, &stop)
            .unwrap()
    );
    assert_eq!(flight.jobs.len(), 2);
    let (key, commit) = tokio::time::timeout(Duration::from_secs(1), flight.jobs.join_next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert!(matches!(key.1, Lane::Background));
    flight.release(key);
    commit(&mut k, 1).unwrap();
    assert!(flight.slots.busy_background_bots.is_empty() && flight.background.is_empty());
    assert_eq!(flight.slots.busy_foreground_bots.len(), 1);
    assert!(
        !flight
            .dispatch(&mut k, &mut d, due(Mail), 1, &stop)
            .unwrap()
    );
}

#[tokio::test]
async fn adr164_single_workspace_commit_error_isolates_backoff_and_preserves_healthy_jobs() {
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    let dir = tempfile::tempdir().unwrap();
    let mut k = db::MatterKernelV10::open_live(dir.path()).unwrap();
    let f = |w: &'static str, now: i64| db::Fence {
        workspace: w,
        owner: "host-a",
        generation: 1,
        now,
    };
    let op = |w: &'static str, key: &'static str, now: i64| db::Operation {
        fence: f(w, now),
        key,
    };
    let now = SystemClock.wall_ms();
    let l_ok1 = k
        .initialize_workspace(f("ws-ok-inflight", now), now + 60_000, "bot-ok-1")
        .unwrap();
    let l_bad = k
        .initialize_workspace(f("ws-bad", now), now + 60_000, "bot-bad")
        .unwrap();
    let l_ok2 = k
        .initialize_workspace(f("ws-ok-queued", now), now + 60_000, "bot-ok-2")
        .unwrap();
    // Enqueue ws-ok-inflight first (t=now), then ws-bad (t=now+1), then ws-ok-queued (t=now+2).
    // This simultaneously verifies:
    // 1. ws-ok-inflight is already in-flight in `flight.jobs` when ws-bad fails commit and is NEVER aborted;
    // 2. ws-ok-queued (queued BEHIND ws-bad in due order) is NOT starved while ws-bad is in backoff!
    k.enqueue_input(
        op("ws-ok-inflight", "enq-ok-1", now),
        &l_ok1,
        "in-ok-1",
        "inflight",
    )
    .unwrap();
    k.enqueue_input(op("ws-bad", "enq-bad", now + 1), &l_bad, "in-bad", "broken")
        .unwrap();
    k.enqueue_input(
        op("ws-ok-queued", "enq-ok-2", now + 2),
        &l_ok2,
        "in-ok-2",
        "queued",
    )
    .unwrap();

    let ok1_finished = Arc::new(AtomicBool::new(false));
    let ok1_aborted = Arc::new(AtomicBool::new(false));
    let ok2_finished = Arc::new(AtomicBool::new(false));
    let ok2_aborted = Arc::new(AtomicBool::new(false));
    let bad_claims = Arc::new(AtomicUsize::new(0));
    let stop = CancellationToken::new();

    struct FaultyAndHealthy {
        ok1_finished: Arc<AtomicBool>,
        ok1_aborted: Arc<AtomicBool>,
        ok2_finished: Arc<AtomicBool>,
        ok2_aborted: Arc<AtomicBool>,
        bad_claims: Arc<AtomicUsize>,
        stop: CancellationToken,
    }
    impl Dispatcher for FaultyAndHealthy {
        fn schedule_filter(&self) -> db::DueScheduleFilter {
            db::DueScheduleFilter {
                writer_owner: Some("host-a".into()),
                sources: Some(vec![Input]),
                ..Default::default()
            }
        }
        fn claim(
            &mut self,
            k: &mut db::MatterKernelV10,
            item: db::DueItem,
            now: i64,
            cancel: CancellationToken,
        ) -> Result<Job> {
            if item.workspace_id == "ws-bad" {
                self.bad_claims.fetch_add(1, Ordering::SeqCst);
                return Ok(Box::pin(async move {
                    Box::new(|_: &mut db::MatterKernelV10, _| Err(Error::Conflict)) as Commit
                }));
            }
            let is_ok1 = item.workspace_id == "ws-ok-inflight";
            let finished = if is_ok1 {
                self.ok1_finished.clone()
            } else {
                self.ok2_finished.clone()
            };
            let aborted = if is_ok1 {
                self.ok1_aborted.clone()
            } else {
                self.ok2_aborted.clone()
            };
            let other_finished = if is_ok1 {
                self.ok2_finished.clone()
            } else {
                self.ok1_finished.clone()
            };
            let stop = self.stop.clone();
            let ws = item.workspace_id.clone();
            let logical = item.key.clone();
            let _ = k.claim_next_due_input(
                db::Operation {
                    fence: db::Fence {
                        workspace: &ws,
                        owner: "host-a",
                        generation: 1,
                        now,
                    },
                    key: if is_ok1 { "claim-ok-1" } else { "claim-ok-2" },
                },
                &logical,
                now + 30_000,
            );
            Ok(Box::pin(async move {
                let wait_ms = if is_ok1 { 150 } else { 60 };
                tokio::select! {
                    _ = cancel.cancelled() => {
                        aborted.store(true, Ordering::SeqCst);
                    }
                    _ = tokio::time::sleep(Duration::from_millis(wait_ms)) => {
                        finished.store(true, Ordering::SeqCst);
                        if other_finished.load(Ordering::SeqCst) {
                            stop.cancel();
                        }
                    }
                }
                Box::new(|_: &mut db::MatterKernelV10, _| Ok(())) as Commit
            }))
        }
    }

    let mut dispatcher = FaultyAndHealthy {
        ok1_finished: ok1_finished.clone(),
        ok1_aborted: ok1_aborted.clone(),
        ok2_finished: ok2_finished.clone(),
        ok2_aborted: ok2_aborted.clone(),
        bad_claims: bad_claims.clone(),
        stop: stop.clone(),
    };
    let mut scheduler = UnifiedScheduler::default();
    tokio::time::timeout(
        Duration::from_secs(5),
        scheduler.run(&mut k, &SystemClock, &mut dispatcher, stop.clone()),
    )
    .await
    .expect("scheduler must complete without hanging")
    .expect("single-workspace commit errors must never exit UnifiedScheduler::run");

    assert!(
        ok1_finished.load(Ordering::SeqCst),
        "in-flight healthy workspace job must finish completely"
    );
    assert!(
        !ok1_aborted.load(Ordering::SeqCst),
        "in-flight healthy workspace job must NEVER be aborted by a bad sibling workspace"
    );
    assert!(
        ok2_finished.load(Ordering::SeqCst),
        "queued healthy workspace behind backed-off bad workspace must NOT be starved"
    );
    assert!(!ok2_aborted.load(Ordering::SeqCst));
    assert_eq!(
        scheduler.counters.isolated_commit_errors.load(Relaxed),
        1,
        "bad workspace must be isolated and backed off instead of hot-spinning"
    );
    assert_eq!(
        bad_claims.load(Ordering::SeqCst),
        1,
        "backoff window (~1s) must suppress immediate hot retry while healthy jobs finish (~150ms)"
    );
}

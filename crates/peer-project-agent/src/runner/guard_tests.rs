//! Exercise the same receiver and biased select used by external transports.
use super::*;
use peer_runtime::harness::AuthorityGuard;
use peer_store::{HostIdentity, HostLeaseStore, HostSurface, PolicyStore};
use std::{future::poll_fn, sync::atomic::AtomicUsize};
use tokio::time::{Instant as Clock, timeout};

fn owner(id: &str) -> HostIdentity {
    HostIdentity::new(id, HostSurface::Desktop, 1, "test").unwrap()
}
fn now() -> i64 {
    parse_iso_ms(&now_iso()).unwrap()
}
fn fixture() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    HostLeaseStore::new(dir.path())
        .acquire("scope", &owner("holder"), now())
        .unwrap();
    dir
}

#[tokio::test]
async fn w4_idle_and_parent_cancellation() {
    let home = fixture();
    let cancel = CancellationToken::new();
    let polls = Arc::new(AtomicUsize::new(0));
    let mut jobs = tokio::task::JoinSet::new();
    let (armed, mut ready) = tokio::sync::mpsc::unbounded_channel();
    for _ in 0..64 {
        let mut armed = Some(armed.clone());
        let guard = AuthorityGuard::subscribe(home.path(), "scope", &|| true).unwrap();
        let token = cancel.child_token();
        let polls = polls.clone();
        jobs.spawn(async move {
            let mut watch = TurnWatch::new(guard, &token, &|| true, None);
            let drive = watch.drive::<()>(std::future::pending(), None);
            tokio::pin!(drive);
            poll_fn(|cx| {
                polls.fetch_add(1, Ordering::SeqCst);
                let result = drive.as_mut().poll(cx);
                if let Some(armed) = armed.take() {
                    assert!(result.is_pending());
                    armed.send(()).unwrap();
                }
                result
            })
            .await
        });
    }
    drop(armed);
    timeout(Duration::from_secs(1), async {
        for _ in 0..64 {
            ready.recv().await.unwrap();
        }
    })
    .await
    .unwrap();
    assert_eq!(polls.load(Ordering::SeqCst), 64);
    tokio::time::sleep(Duration::from_secs(1)).await;
    let wakes = polls.load(Ordering::SeqCst) - 64;
    assert_eq!(wakes, 0);
    let started = Instant::now();
    cancel.cancel();
    while let Some(job) = timeout(Duration::from_secs(1), jobs.join_next())
        .await
        .unwrap()
    {
        assert_eq!(job.unwrap(), Err("CANCELLED"));
    }
    let elapsed = started.elapsed();
    eprintln!(
        "W4 guards=64 idle_ms=1000 polls_after_arm={wakes} cancel_all_us={}",
        elapsed.as_micros()
    );
    assert!(elapsed < Duration::from_millis(20));
}

#[tokio::test]
async fn w4_policy_commit_revokes_and_blocks_next_dispatch() {
    use peer_protocol::LocalAccessLevel::{AskBeforeLocal, FullLocal};
    let home = tempfile::tempdir().unwrap();
    let ws = tempfile::tempdir().unwrap();
    let host = crate::NativeProjectHost::new(home.path(), "test", Some(1)).unwrap();
    let (entry, _) = host.bind_workspace(ws.path(), Some("test")).unwrap();
    let w = &entry.workspace_id;
    host.ensure_lease(w).unwrap();
    let access = crate::verifier::delegated_access(home.path(), w).unwrap();
    let policy = PolicyStore::new(home.path());
    policy.update_existing(w, 1, FullLocal, &now_iso()).unwrap();
    let admitted = || access.snapshot().ok() == Some((FullLocal, 2));
    let guard = AuthorityGuard::subscribe(home.path(), w, &admitted).unwrap();
    let token = CancellationToken::new();
    let mut watch = TurnWatch::new(guard, &token, &admitted, None);
    let mut started = None;
    let revoke = async {
        tokio::task::yield_now().await;
        started = Some(Instant::now());
        policy
            .update_existing(w, 2, AskBeforeLocal, &now_iso())
            .unwrap();
    };
    let (out, ()) = tokio::join!(
        timeout(
            Duration::from_secs(1),
            watch.drive::<()>(std::future::pending(), None)
        ),
        revoke
    );
    let elapsed = started.unwrap().elapsed();
    assert_eq!(out.unwrap(), Err("runtime_authority_changed"));
    assert!(AuthorityGuard::subscribe(home.path(), w, &admitted).is_err());
    assert_eq!(
        super::acp::check_open_authority(&token, admitted),
        Err("runtime_authority_changed")
    );
    eprintln!(
        "W4 policy_write_to_block_us={} synchronous_denial=true",
        elapsed.as_micros()
    );
    assert!(elapsed < Duration::from_millis(20));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn w4_mixed_guard_races() {
    let home = fixture();
    let mut jobs = tokio::task::JoinSet::new();
    let revoked = Arc::new(AtomicBool::new(false));
    let parent = CancellationToken::new();
    let ready = Arc::new(tokio::sync::Barrier::new(101));
    let finished = CancellationToken::new();
    for index in 0..100 {
        let guard = AuthorityGuard::subscribe(home.path(), "scope", &|| true).unwrap();
        let kind = index % 4;
        let token = if kind == 0 {
            parent.child_token()
        } else {
            CancellationToken::new()
        };
        let ready = ready.clone();
        let revoked = revoked.clone();
        let finished = finished.clone();
        jobs.spawn(async move {
            let admitted = || kind != 1 || !revoked.load(Ordering::SeqCst);
            let mut watch = TurnWatch::new(guard, &token, &admitted, None);
            ready.wait().await;
            let end = (kind == 2).then(|| Clock::now() + Duration::from_millis(25));
            let result = watch
                .drive(
                    async {
                        if kind != 3 {
                            std::future::pending::<()>().await
                        }
                        finished.cancelled().await;
                        Ok(())
                    },
                    end,
                )
                .await;
            (kind, result)
        });
    }
    let mut counts = [0; 4];
    timeout(Duration::from_secs(3), async {
        ready.wait().await;
        revoked.store(true, Ordering::SeqCst);
        parent.cancel();
        assert!(
            HostLeaseStore::new(home.path())
                .request_takeover("scope", &owner("requester"), now())
                .unwrap()
        );
        finished.cancel();
        while let Some(job) = jobs.join_next().await {
            let (kind, result) = job.unwrap();
            assert_eq!(
                result,
                [
                    Err("CANCELLED"),
                    Err("runtime_authority_changed"),
                    Err("runtime_turn_timeout"),
                    Ok(())
                ][kind]
            );
            counts[kind] += 1;
        }
    })
    .await
    .unwrap();
    assert_eq!(counts, [25; 4]);
    eprintln!("W4 cancel/revoke/deadline/complete={counts:?} missing=0 revoked_success=0");
}

#[tokio::test]
async fn w4_lost_heartbeat_expires_without_mutation() {
    let home = tempfile::tempdir().unwrap();
    HostLeaseStore::new(home.path())
        .acquire(
            "scope",
            &owner("holder"),
            now() - peer_store::HOST_LEASE_STALE_MS + 150,
        )
        .unwrap();
    let mut guard = AuthorityGuard::subscribe(home.path(), "scope", &|| true).unwrap();
    timeout(Duration::from_secs(1), guard.revoked(&|| true))
        .await
        .unwrap();
    assert!(guard.revalidate(&|| true).is_err());
}

#[tokio::test]
async fn w4_renewed_lease_and_external_replacement() {
    let home = tempfile::tempdir().unwrap();
    let peer_store::AcquireLease::Acquired { mut token, .. } = HostLeaseStore::new(home.path())
        .acquire(
            "scope",
            &owner("holder"),
            now() - peer_store::HOST_LEASE_STALE_MS + 200,
        )
        .unwrap()
    else {
        panic!("lease unavailable")
    };
    let mut guard = AuthorityGuard::subscribe(home.path(), "scope", &|| true).unwrap();
    token.heartbeat(now()).unwrap();
    assert!(
        timeout(Duration::from_millis(250), guard.revoked(&|| true))
            .await
            .is_err()
    );
    // Simulate a separate process replacing a lease, without a local publisher.
    let dir = token.workspace_dir().unwrap();
    let mut record = token.record().clone();
    record.host_id = "replacement".into();
    std::fs::write(dir.join("next"), serde_json::to_vec(&record).unwrap()).unwrap();
    let started = Instant::now();
    std::fs::rename(dir.join("next"), dir.join("host.lease")).unwrap();
    timeout(Duration::from_secs(1), guard.revoked(&|| true))
        .await
        .unwrap();
    assert!(!token.holds().unwrap());
    eprintln!(
        "W4 renewed_before_expiry=true external_replace_us={}",
        started.elapsed().as_micros()
    );
}

#[tokio::test]
async fn w4_cross_process_policy_change_with_open_wal() {
    use peer_protocol::LocalAccessLevel::{AskBeforeLocal, FullLocal};
    const CHILD: &str = "PEER_W4_POLICY_CHILD";
    if let Some(root) = std::env::var_os(CHILD) {
        let workspace = std::env::var("PEER_W4_POLICY_WORKSPACE").unwrap();
        PolicyStore::new(Path::new(&root))
            .update_existing(&workspace, 2, AskBeforeLocal, &now_iso())
            .unwrap();
        return;
    }
    let home = tempfile::tempdir().unwrap();
    let ws = tempfile::tempdir().unwrap();
    let host = crate::NativeProjectHost::new(home.path(), "test", Some(1)).unwrap();
    let (entry, _) = host.bind_workspace(ws.path(), Some("test")).unwrap();
    let w = &entry.workspace_id;
    host.ensure_lease(w).unwrap();
    let access = crate::verifier::delegated_access(home.path(), w).unwrap();
    PolicyStore::new(home.path())
        .update_existing(w, 1, FullLocal, &now_iso())
        .unwrap();

    // Keep the existing WAL open. A commit need not create a directory entry.
    let reader = rusqlite::Connection::open_with_flags(
        home.path().join("project-runtime/bot-access.sqlite"),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .unwrap();
    reader
        .execute_batch("BEGIN; SELECT * FROM access_policy;")
        .unwrap();
    let admitted = || access.snapshot().ok() == Some((FullLocal, 2));
    let mut guard = AuthorityGuard::subscribe(home.path(), w, &admitted).unwrap();
    let child = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "runner::guard_tests::w4_cross_process_policy_change_with_open_wal",
        ])
        .env(CHILD, home.path())
        .env("PEER_W4_POLICY_WORKSPACE", w)
        .status()
        .unwrap();
    assert!(child.success());
    assert!(!admitted());
    timeout(Duration::from_secs(1), guard.revoked(&admitted))
        .await
        .expect("missing cross-process policy event");
    assert!(guard.revalidate(&admitted).is_err());
    drop(reader);
}
// The approval clock is paused only where the protocol permits it.
pub(super) struct TurnWatch<'a> {
    guard: peer_runtime::harness::AuthorityGuard,
    cancel: &'a CancellationToken,
    pub(super) admitted: &'a (dyn Fn() -> bool + Sync),
}
impl<'a> TurnWatch<'a> {
    pub(super) fn new(
        guard: peer_runtime::harness::AuthorityGuard,
        cancel: &'a CancellationToken,
        admitted: &'a (dyn Fn() -> bool + Sync),
        _deadline: Option<tokio::time::Instant>,
    ) -> Self {
        Self {
            cancel,
            admitted,
            guard,
        }
    }
    pub(super) async fn drive<T>(
        &mut self,
        operation: impl std::future::Future<Output = Result<T, &'static str>>,
        limit: Option<tokio::time::Instant>,
    ) -> Result<T, &'static str> {
        let timeout = async {
            match limit {
                Some(at) => tokio::time::sleep_until(at).await,
                None => std::future::pending().await,
            }
        };
        tokio::select! {
            biased;
            _ = self.cancel.cancelled() => Err("CANCELLED"),
            _ = self.guard.revoked(self.admitted) => Err("runtime_authority_changed"),
            _ = timeout => Err("runtime_turn_timeout"),
            result = operation => result,
        }
    }
}

//! Exercise the same receiver and biased select used by external transports.
use super::dispatch::TurnWatch;
use super::*;
use peer_runtime::harness::{AuthorityCheck, AuthorityGuard};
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
            let mut watch = TurnWatch::new(guard, &token, &|| AuthorityCheck::Valid, None);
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
    let check = || {
        if admitted() {
            AuthorityCheck::Valid
        } else {
            AuthorityCheck::DowngradedOrReplaced("runtime_authority_changed")
        }
    };
    let mut watch = TurnWatch::new(guard, &token, &check, None);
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
    assert_eq!(watch.confirm().await, Err("runtime_authority_changed"));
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
            let check = || {
                if admitted() {
                    AuthorityCheck::Valid
                } else {
                    AuthorityCheck::DowngradedOrReplaced("runtime_authority_changed")
                }
            };
            let mut watch = TurnWatch::new(guard, &token, &check, None);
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

#[tokio::test]
async fn r43_authority_guard_6_case_matrix() {
    use peer_runtime::harness::{AuthorityCheck, AuthorityGuard};
    use std::sync::atomic::{AtomicU8, Ordering};

    let home = tempfile::tempdir().unwrap();
    let w = "ws-r43";
    let dir = home.path().join("project-runtime").join(w);
    std::fs::create_dir_all(&dir).unwrap();
    let id = peer_store::HostIdentity::new(
        "host-a",
        peer_store::HostSurface::Desktop,
        std::process::id(),
        "0.2",
    )
    .unwrap();
    let _token = peer_store::HostLeaseStore::new(home.path())
        .acquire(w, &id, now())
        .unwrap();

    // Case 1 & 2: TransientError followed by Valid recovers without killing;
    // local_cancel exits via cancel token, NEVER hijacked into authority_changed.
    let mode = std::sync::Arc::new(AtomicU8::new(1)); // 1 = transient, 0 = valid, 2 = downgraded
    let m1 = mode.clone();
    let check = move || match m1.load(Ordering::SeqCst) {
        0 => AuthorityCheck::Valid,
        1 => AuthorityCheck::TransientError("authority_check_unavailable"),
        _ => AuthorityCheck::DowngradedOrReplaced("policy_revoked"),
    };
    mode.store(0, Ordering::SeqCst);
    let mut guard = AuthorityGuard::subscribe_checked(home.path(), w, &check).unwrap();
    let cancel = CancellationToken::new();
    let c_clone = cancel.clone();
    let task = tokio::spawn(async move {
        tokio::select! {
            biased;
            _ = c_clone.cancelled() => "cancelled_cleanly",
            reason = guard.revoked_checked(&check) => reason,
        }
    });
    mode.store(1, Ordering::SeqCst);
    // Notify directory change (simulates vault_* / unrelated WAL noise + transient BUSY).
    let _ = std::fs::write(dir.join("noise.tmp"), b"x");
    tokio::time::sleep(Duration::from_millis(200)).await;
    mode.store(0, Ordering::SeqCst);
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(
        !task.is_finished(),
        "transient error must not kill healthy worker"
    );
    cancel.cancel();
    assert_eq!(task.await.unwrap(), "cancelled_cleanly");

    // Case 3: Genuine policy downgrade fails closed immediately with `policy_revoked`.
    let m2 = std::sync::Arc::new(AtomicU8::new(0));
    let m2_check = m2.clone();
    let check2 = move || {
        if m2_check.load(Ordering::SeqCst) == 0 {
            AuthorityCheck::Valid
        } else {
            AuthorityCheck::DowngradedOrReplaced("policy_revoked")
        }
    };
    let mut guard2 = AuthorityGuard::subscribe_checked(home.path(), w, &check2).unwrap();
    m2.store(2, Ordering::SeqCst);
    let _ = std::fs::write(dir.join("noise2.tmp"), b"y");
    let reason = timeout(Duration::from_secs(2), guard2.revoked_checked(&check2))
        .await
        .expect("downgrade must fail closed promptly");
    assert_eq!(reason, "policy_revoked");

    // Case 4: Replacing host.lease with another pid fails closed with `host_lease_takeover`.
    let valid_check = || AuthorityCheck::Valid;
    let mut guard3 = AuthorityGuard::subscribe_checked(home.path(), w, &valid_check).unwrap();
    let foreign_lease = serde_json::json!({
        "workspaceId": w,
        "hostId": "host-other",
        "surface": "desktop",
        "pid": std::process::id().wrapping_add(100),
        "appVersion": "0.2",
        "acquiredAt": "2026-12-23T00:00:00.000Z",
        "heartbeatAt": "2099-12-23T00:00:00.000Z"
    });
    let tmp_lease = dir.join("host.lease.takeover.tmp");
    std::fs::write(&tmp_lease, serde_json::to_vec(&foreign_lease).unwrap()).unwrap();
    // Atomic rename mirrors `HostLeaseStore::acquire` and fires directory kqueue NOTE_WRITE.
    std::fs::rename(&tmp_lease, dir.join("host.lease")).unwrap();
    let reason3 = timeout(Duration::from_secs(2), guard3.revoked_checked(&valid_check))
        .await
        .expect("foreign host.lease takeover must fail closed promptly");
    assert_eq!(reason3, "host_lease_takeover");
}

// Use the production foreground transport with an actual lease notification.
// A transient read failure must not turn one in-flight operation into two.
#[tokio::test]
async fn r46_recheck_keeps_one_inflight_read_until_verified() {
    let home = tempfile::tempdir().unwrap();
    let ws = tempfile::tempdir().unwrap();
    let host = crate::NativeProjectHost::new(home.path(), "test", Some(1)).unwrap();
    let (entry, _) = host.bind_workspace(ws.path(), Some("test")).unwrap();
    let w = &entry.workspace_id;
    host.ensure_lease(w).unwrap();
    let _bound_access = crate::verifier::delegated_access(home.path(), w).unwrap();
    let policy = PolicyStore::new(home.path());
    let token = CancellationToken::new();
    let checks = AtomicUsize::new(0);
    let guard = AuthorityGuard::subscribe(home.path(), w, &|| true).unwrap();
    let check = || {
        if checks.fetch_add(1, Ordering::SeqCst) == 0 {
            AuthorityCheck::TransientError("authority_check_unavailable")
        } else {
            AuthorityCheck::Valid
        }
    };
    let mut watch = super::dispatch::TurnWatch::new(guard, &token, &check, None);
    let starts = AtomicUsize::new(0);
    let operation = async {
        starts.fetch_add(1, Ordering::SeqCst);
        // Commit publishes synchronously. The virtual clock must not race the OS file watcher.
        policy
            .update_existing(w, 1, peer_protocol::LocalAccessLevel::FullLocal, &now_iso())
            .unwrap();
        tokio::time::sleep(Duration::from_millis(250)).await;
        Ok(42u32)
    };
    let result = timeout(Duration::from_secs(3), watch.drive(operation, None))
        .await
        .unwrap();
    assert_eq!(result, Ok(42));
    assert!(checks.load(Ordering::SeqCst) >= 2);
    assert_eq!(starts.load(Ordering::SeqCst), 1);
}

#[test]
fn r46_recheck_interruption_retains_reason_after_tools() {
    use super::external_settlement::{TurnContent, classify_acp_interruption};
    let content = TurnContent {
        engine_progress: true,
        ..Default::default()
    };
    for code in [
        "runtime_authority_changed",
        "authority_check_unavailable",
        "policy_revoked",
        "host_lease_takeover",
        "watcher_lost",
    ] {
        for empty in [true, false] {
            let error = classify_acp_interruption(ProjectError::code(code), &content, empty);
            assert_eq!(error.code, code);
        }
    }
}

#[tokio::test(start_paused = true)]
async fn r46_recheck_busy_deadline_cancellation_and_revocation_do_not_repoll() {
    for (case, expected) in [
        ("busy", "authority_check_unavailable"),
        ("revoked", "policy_revoked"),
        ("cancel", "CANCELLED"),
        ("expired", "runtime_turn_timeout"),
    ] {
        let home = tempfile::tempdir().unwrap();
        let ws = tempfile::tempdir().unwrap();
        let host = crate::NativeProjectHost::new(home.path(), "test", Some(1)).unwrap();
        let (entry, _) = host.bind_workspace(ws.path(), Some("test")).unwrap();
        let w = &entry.workspace_id;
        host.ensure_lease(w).unwrap();
        let _bound_access = crate::verifier::delegated_access(home.path(), w).unwrap();
        let policy = PolicyStore::new(home.path());
        let guard = AuthorityGuard::subscribe(home.path(), w, &|| true).unwrap();
        let cancel = CancellationToken::new();
        let checks = AtomicUsize::new(0);
        let check = || {
            let n = checks.fetch_add(1, Ordering::SeqCst);
            if case == "revoked" && n > 0 {
                AuthorityCheck::DowngradedOrReplaced("policy_revoked")
            } else {
                AuthorityCheck::TransientError("authority_check_unavailable")
            }
        };
        let mut watch = TurnWatch::new(guard, &cancel, &check, None);
        let polls = AtomicUsize::new(0);
        let op = async {
            // Commit publishes synchronously. The virtual clock must not race the OS file watcher.
            policy
                .update_existing(w, 1, peer_protocol::LocalAccessLevel::FullLocal, &now_iso())
                .unwrap();
            polls.fetch_add(1, Ordering::SeqCst);
            tokio::time::sleep(Duration::from_millis(15)).await;
            polls.fetch_add(1, Ordering::SeqCst);
            Ok(())
        };
        let start = Clock::now();
        let limit = (case == "expired").then(|| start + Duration::from_millis(60));
        let stop = async {
            if case == "cancel" {
                tokio::time::sleep(Duration::from_millis(50)).await;
                cancel.cancel();
            }
        };
        let (outcome, ()) = tokio::join!(watch.drive(op, limit), stop);
        assert_eq!(outcome, Err(expected), "{case}");
        assert_eq!(
            polls.load(Ordering::SeqCst),
            1,
            "driver advanced under uncertainty: {case}"
        );
        assert!(checks.load(Ordering::SeqCst) > 0);
        if case == "busy" {
            assert!(start.elapsed() >= Duration::from_secs(10));
            assert!(start.elapsed() < Duration::from_secs(11));
        } else {
            assert!(start.elapsed() < Duration::from_secs(1));
        }
    }
}

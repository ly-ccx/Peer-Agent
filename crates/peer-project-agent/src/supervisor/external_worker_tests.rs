use super::*;
use peer_protocol::runtime_harness::RuntimeKind;

#[tokio::test(start_paused = true)]
async fn matter_worker_heartbeat_covers_slow_preparation_and_cancels_on_fence_loss() {
    let temp = tempfile::tempdir().unwrap();
    let store = peer_store::matter::MatterStore::new(temp.path());
    let workspace = tempfile::tempdir().unwrap();
    let host = crate::NativeProjectHost::new(temp.path(), "test", Some(1)).unwrap();
    let (entry, profile) = host.bind_workspace(workspace.path(), None).unwrap();
    let scope = entry.workspace_id;
    host.ensure_lease(&scope).unwrap();
    let parent = host.logical_main(&profile).unwrap();
    let opened=crate::matter::MatterService::new(temp.path()).dispatch_supervised(host.supervisor(),&crate::matter::LiveDispatch{
        scope:&scope,workspace:workspace.path(),conversation_id:&parent,anchors:&["input".into()],holds_lease:true},
        &json!({"operationId":"heartbeat","title":"Lease fixture","goal":"Watch progress","doneMeans":"Report collected","deliveryContract":"research_report","specBody":"Watch progress during execution.","isolation":"none"})).unwrap();
    let run = opened["runId"].as_str().unwrap();
    let matter = opened["matterId"].as_str().unwrap();
    let start = chrono::Utc::now().timestamp_millis();
    assert_eq!(store.reclaim_expired_run_leases(&scope, start).unwrap(), 0);
    let lease = store
        .acquire_worker_run_lease(&scope, matter, run, 0, start)
        .unwrap();
    let worker_scope = scope.clone();
    let worker_run = run.to_owned();
    let local_cancel = CancellationToken::new();
    let lost = CancellationToken::new();
    let started = tokio::time::Instant::now();
    let token = lease.fencing_token;
    let data_home = temp.path().to_owned();
    let (beats, mut observed) = tokio::sync::mpsc::unbounded_channel();
    let task =
        spawn_lease_heartbeat(lost.clone(), local_cancel.clone(), move || {
            let at = start + started.elapsed().as_millis() as i64;
            let status = peer_store::matter::MatterStore::new(&data_home)
                .heartbeat_run_lease_status(&worker_scope, &worker_run, token, at);
            let _ = beats.send((at, status == peer_store::matter::LeaseBeatStatus::Ok));
            status
        });
    for sec in [
        start + 15_000,
        start + 30_000,
        start + 45_000,
        start + 60_000,
        start + 75_000,
        start + 90_000,
    ] {
        tokio::time::advance(Duration::from_secs(15)).await;
        assert_eq!(observed.recv().await, Some((sec, true)));
        assert_eq!(store.reclaim_expired_run_leases(&scope, sec).unwrap(), 0);
        assert!(!local_cancel.is_cancelled());
    }
    // A stale fencing token must stop the executor on the first failed beat.
    store
        .release_run_lease(&scope, run, token, start + 90_001)
        .unwrap();
    assert!(
        store
            .acquire_worker_run_lease(&scope, matter, run, 0, start + 90_002)
            .is_err()
    );
    tokio::time::advance(Duration::from_secs(15)).await;
    assert_eq!(observed.recv().await, Some((start + 105_000, false)));
    task.await.unwrap();
    assert!(lost.is_cancelled());
    assert!(local_cancel.is_cancelled());
}

#[test]
fn codex_write_worker_retains_edit_and_shell_capabilities_while_readonly_stays_read_only() {
    let bridge = WorkerBridge::new(RuntimeKind::Codex).unwrap();
    let (projected, _) = bridge.projection();
    let write_allowlist = vec![
        "local.file.read".to_owned(),
        "local.file.list".to_owned(),
        "local.file.search".to_owned(),
        "local.git.query".to_owned(),
        "local.image.read".to_owned(),
        "local.file.edit".to_owned(),
        "local.shell.exec".to_owned(),
    ];
    let write_caps = filter_worker_bridge_capabilities(&projected, &write_allowlist, false);
    assert!(write_caps.iter().any(|cap| cap == "local.file.edit"));
    assert!(write_caps.iter().any(|cap| cap == "local.shell.exec"));

    let readonly_caps = filter_worker_bridge_capabilities(&projected, &write_allowlist, true);
    assert!(
        readonly_caps
            .iter()
            .all(|cap| peer_policy::UNIFIED_READONLY_TOOLS.contains(&cap.as_str()))
    );
    assert!(!readonly_caps.iter().any(|cap| cap == "local.file.edit"));
    assert!(!readonly_caps.iter().any(|cap| cap == "local.shell.exec"));
}

#[tokio::test(start_paused = true)]
async fn r42_heartbeat_retries_transient_busy_without_cancelling_and_fails_closed_on_fence_loss() {
    use peer_store::matter::LeaseBeatStatus;
    let lost = CancellationToken::new();
    let cancel = CancellationToken::new();
    let calls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let calls_ref = calls.clone();
    let task = spawn_lease_heartbeat(lost.clone(), cancel.clone(), move || {
        match calls_ref.fetch_add(1, std::sync::atomic::Ordering::SeqCst) {
            0 | 1 => LeaseBeatStatus::TransientBusy,
            2 => LeaseBeatStatus::Ok,
            _ => LeaseBeatStatus::FenceLost,
        }
    });

    // 1st beat at 15s -> TransientBusy (retries after 3s, NOT cancelled)
    tokio::time::advance(Duration::from_secs(15)).await;
    tokio::task::yield_now().await;
    assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 1);
    assert!(!lost.is_cancelled());
    assert!(!cancel.is_cancelled());

    // 2nd beat at +3s -> TransientBusy (retries after 6s, NOT cancelled)
    tokio::time::advance(Duration::from_secs(3)).await;
    tokio::task::yield_now().await;
    assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 2);
    assert!(!lost.is_cancelled());
    assert!(!cancel.is_cancelled());

    // 3rd beat at +6s -> Ok (resets period back to 15s)
    tokio::time::advance(Duration::from_secs(6)).await;
    tokio::task::yield_now().await;
    assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 3);
    assert!(!lost.is_cancelled());

    // 4th beat at +15s -> FenceLost (immediately fails closed!)
    tokio::time::advance(Duration::from_secs(15)).await;
    task.await.unwrap();
    assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 4);
    assert!(lost.is_cancelled());
    assert!(cancel.is_cancelled());
}

#[test]
fn r43_cancel_cause_classifier_never_defaults_unknown_to_user_cancelled() {
    assert_eq!(
        classify_worker_cancel_cause(Some("user_cancelled")),
        "user_cancelled"
    );
    assert_eq!(
        classify_worker_cancel_cause(Some("user_cancel")),
        "user_cancelled"
    );
    assert_eq!(
        classify_worker_cancel_cause(Some("matter handoff")),
        "host_handoff_replaced"
    );
    assert_eq!(
        classify_worker_cancel_cause(Some("host_shutdown")),
        "host_shutdown"
    );
    assert_eq!(
        classify_worker_cancel_cause(Some("host_lease_takeover")),
        "host_lease_takeover"
    );
    assert_eq!(
        classify_worker_cancel_cause(Some("lease_lost")),
        "lease_lost"
    );
    assert_eq!(
        classify_worker_cancel_cause(Some("policy_revoked")),
        "policy_revoked"
    );
    assert_eq!(
        classify_worker_cancel_cause(Some("watcher_lost")),
        "watcher_lost"
    );
    assert_eq!(
        classify_worker_cancel_cause(Some("authority_check_unavailable")),
        "authority_check_unavailable"
    );
    assert_eq!(
        classify_worker_cancel_cause(Some("aborted")),
        "engine_interrupted"
    );
    assert_eq!(classify_worker_cancel_cause(Some("")), "engine_interrupted");
    assert_eq!(classify_worker_cancel_cause(None), "engine_interrupted");
}

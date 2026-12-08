//! Dead claims release themselves. A live holder still blocks the directory.
use peer_protocol::{
    ConversationExecutionIdentity, ExecutionResourceOwner, ExecutionResourceScope,
    SessionExecutionIdentity,
};
use peer_store::{
    ExecutionResourceStore, HostResourcePlan, OwnedResourceClaim, ResourceAcquire,
    ResourceReservation, StaleClaimQuery,
};
use std::{fs, path::Path};

const AT: &str = "2026-12-08T10:00:00.000Z";
const NEW_EPOCH: &str = "desktop-new";

fn dir(root: &Path, name: &str) -> std::path::PathBuf {
    let path = root.join(name);
    fs::create_dir_all(&path).unwrap();
    path
}

fn plan(path: &Path, name: &str) -> HostResourcePlan {
    HostResourcePlan {
        execution: SessionExecutionIdentity {
            plan_id: format!("plan-{name}"),
            session_id: format!("session-{name}"),
            execution_epoch: format!("epoch-{name}"),
            goal_revision: None,
            generation: None,
        },
        workspace_id: format!("ws-{name}"),
        directory: Some(path.to_path_buf()),
        title: name.into(),
        read_only: false,
    }
}

fn direct(label: &str, epoch: &str) -> ExecutionResourceOwner {
    ExecutionResourceOwner::DirectTurn {
        workspace_id: format!("ws-{label}"),
        conversation_id: format!("conv-{label}"),
        turn_id: format!("turn-{label}"),
        tool_call_id: format!("call-{label}"),
        host_epoch: epoch.into(),
    }
}

fn worker(label: &str, epoch: &str) -> ExecutionResourceOwner {
    ExecutionResourceOwner::NativeWorker {
        workspace_id: format!("ws-{label}"),
        execution: ConversationExecutionIdentity {
            conversation_id: format!("conv-{label}"),
            stream_id: format!("stream-{label}"),
        },
        tool_call_id: None,
        host_epoch: epoch.into(),
    }
}

fn scope(path: &Path) -> ExecutionResourceScope {
    ExecutionResourceScope::Directory {
        path: path.to_str().unwrap().into(),
    }
}

fn hold(
    store: &mut ExecutionResourceStore,
    owner: ExecutionResourceOwner,
    path: &Path,
) -> OwnedResourceClaim {
    match store
        .acquire_owned(owner, &[scope(path)], None, AT)
        .unwrap()
    {
        ResourceAcquire::Acquired(claim) => claim,
        ResourceAcquire::Blocked(blocker) => panic!("unexpected blocker {blocker:?}"),
    }
}

fn reserve(store: &mut ExecutionResourceStore, path: &Path, name: &str, epoch: &str) -> String {
    let plan = plan(path, name);
    let reserved = store
        .reserve(
            &plan,
            ResourceReservation {
                host_epoch: epoch,
                scopes: &[],
                record_conflict: false,
            },
            AT,
        )
        .unwrap();
    assert_eq!(reserved["allowed"], true, "{reserved}");
    reserved["claims"][0]["claimId"]
        .as_str()
        .unwrap()
        .to_owned()
}

fn boot(
    store: &mut ExecutionResourceStore,
    alive: impl Fn(&peer_store::RecordedProcess<'_>) -> bool,
) {
    store
        .reap_stale_claims(&StaleClaimQuery {
            current_host_epoch: NEW_EPOCH,
            now: AT,
            recorder_alive: &alive,
        })
        .unwrap();
}

#[test]
fn boot_reap_releases_old_claims_and_the_next_write_succeeds() {
    let home = tempfile::tempdir().unwrap();
    let root = tempfile::tempdir().unwrap();
    let parent = dir(root.path(), "Peer-Agent");
    let child = dir(&parent, "worktrees");
    let child = dir(&child, "task");
    let reserved_dir = dir(root.path(), "reserved");
    let active_dir = dir(root.path(), "active");
    let reconciling_dir = dir(root.path(), "reconciling");
    let missing_epoch_dir = dir(root.path(), "missing-epoch");
    let retained_dir = dir(root.path(), "retained");

    let mut store = ExecutionResourceStore::open_or_initialize(home.path()).unwrap();
    // Reserve before any acquire. acquire and reserve both run the lazy reaper,
    // which would close a reconciling row before the boot sweep can see it.
    let reserved_id = reserve(&mut store, &reserved_dir, "reserved", "old-host");
    let active_id = reserve(&mut store, &active_dir, "active", "old-host");
    let reconciling_id = reserve(&mut store, &reconciling_dir, "reconciling", "old-host");
    assert!(
        store
            .activate(&plan(&active_dir, "active"), "old-host", AT)
            .unwrap()
    );
    let parent_claim = hold(&mut store, direct("parent", "old-host"), &parent);
    let retained = hold(&mut store, worker("retained", "old-host"), &retained_dir);
    store.retain_owned_unknown(&retained, AT).unwrap();
    store
        .protect(
            &plan(&reconciling_dir, "reconciling"),
            Some("old-host"),
            None,
            "reconciling",
            &[],
            AT,
        )
        .unwrap();
    store
        .protect(
            &plan(&missing_epoch_dir, "missing"),
            None,
            None,
            "reconciling",
            &[],
            AT,
        )
        .unwrap();
    let missing_id = store
        .claims_for(&plan(&missing_epoch_dir, "missing"))
        .unwrap()
        .pop()
        .unwrap()["claimId"]
        .as_str()
        .unwrap()
        .to_owned();

    boot(&mut store, |_| false);

    for id in [&reserved_id, &active_id, &reconciling_id] {
        let claim = store.claim(id).unwrap().unwrap();
        assert_eq!(claim["state"], "released", "{claim}");
        assert_eq!(claim["releaseReason"], "host_restarted_auto_reaped");
        assert!(store.has_closure(&plan_for_claim(&claim)).unwrap());
    }
    let missing = store.claim(&missing_id).unwrap().unwrap();
    assert_eq!(missing["state"], "released");
    assert_eq!(missing["releaseReason"], "stale_owner_auto_reaped");

    let parent_audit = store.stored_release(parent_claim.id()).unwrap().unwrap();
    assert_eq!(parent_audit["releaseReason"], "host_restarted_auto_reaped");
    assert_eq!(parent_audit["state"], "released");
    let retained_audit = store.stored_release(retained.id()).unwrap().unwrap();
    assert_eq!(
        retained_audit["releaseReason"],
        "host_restarted_auto_reaped"
    );

    let again = hold(&mut store, direct("restarted", NEW_EPOCH), &parent);
    store.finish_owned(&again, AT).unwrap();
    let nested = hold(&mut store, direct("child", NEW_EPOCH), &child);
    store.finish_owned(&nested, AT).unwrap();
    assert!(store.snapshot().unwrap().is_empty());
}

#[test]
fn cross_session_acquire_reaps_a_finished_owner() {
    let home = tempfile::tempdir().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let mut store = ExecutionResourceStore::open_or_initialize(home.path()).unwrap();
    let first = hold(&mut store, direct("session-a", "epoch-a"), dir.path());
    store.retain_owned_unknown(&first, AT).unwrap();

    let second = hold(&mut store, direct("session-b", "epoch-b"), dir.path());
    let audit = store.stored_release(first.id()).unwrap().unwrap();
    assert_eq!(audit["releaseReason"], "owner_dead_auto_reaped");
    assert_eq!(audit["previousPhase"], "retained_unknown");
    let status = store.owner_status(first.id()).unwrap().unwrap();
    assert!(!status.live);
    assert_eq!(
        status.release_reason.as_deref(),
        Some("owner_dead_auto_reaped")
    );
    assert_eq!(status.state, "released");
    store.finish_owned(&second, AT).unwrap();
}

#[test]
fn live_worker_blocks_with_the_holder_then_yields_after_finish() {
    let home = tempfile::tempdir().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let mut store = ExecutionResourceStore::open_or_initialize(home.path()).unwrap();
    let live = hold(&mut store, worker("live", "epoch-live"), dir.path());

    let blocked = store
        .acquire_owned(
            direct("other", "epoch-other"),
            &[scope(dir.path())],
            None,
            AT,
        )
        .unwrap();
    let ResourceAcquire::Blocked(blocker) = blocked else {
        panic!("a live worker must keep the directory");
    };
    assert_eq!(blocker.code, "resource_busy");
    assert_eq!(blocker.next_action, "wait_for_resource");
    assert_eq!(blocker.workspace_id, "ws-live");
    assert_eq!(blocker.holder_id, "conv-live:stream-live");
    assert_eq!(blocker.state, "active");
    assert_eq!(blocker.owner_kind, "native_worker");
    assert!(blocker.message.contains("conv-live:stream-live"));
    assert!(
        blocker.message.contains(dir.path().to_str().unwrap())
            || blocker
                .path
                .contains(dir.path().file_name().unwrap().to_str().unwrap())
    );
    assert!(!blocker.message.contains("对账"));

    store.finish_owned(&live, AT).unwrap();
    let next = hold(&mut store, direct("other", "epoch-other"), dir.path());
    store.finish_owned(&next, AT).unwrap();
    let finished = store.owner_status(live.id()).unwrap().unwrap();
    assert_eq!(finished.state, "released");
    assert!(finished.release_reason.is_none());
}

#[test]
fn boot_keeps_a_proven_live_recorder_and_reaps_unrecorded_handles() {
    let home = tempfile::tempdir().unwrap();
    let root = tempfile::tempdir().unwrap();
    let alive_dir = dir(root.path(), "alive");
    let dead_dir = dir(root.path(), "dead-pid");
    let handle_dir = dir(root.path(), "open-handle");
    let mut store = ExecutionResourceStore::open_or_initialize(home.path()).unwrap();

    let alive_id = reserve(&mut store, &alive_dir, "alive", "old-host");
    let dead_id = reserve(&mut store, &dead_dir, "dead", "old-host");
    let handle_id = reserve(&mut store, &handle_dir, "handle", "old-host");
    for (path, name) in [
        (&alive_dir, "alive"),
        (&dead_dir, "dead"),
        (&handle_dir, "handle"),
    ] {
        store
            .protect(
                &plan(path, name),
                Some("old-host"),
                None,
                "reconciling",
                &[],
                AT,
            )
            .unwrap();
    }
    store
        .mark_handle(
            &plan(&alive_dir, "alive"),
            &serde_json::json!({
                "handleId": "alive",
                "toolCallId": "call-alive",
                "state": "active",
                "pid": 42,
                "pidStart": "start-a",
                "bootId": "boot",
                "hostId": "old-host"
            }),
            AT,
        )
        .unwrap();
    store
        .mark_handle(
            &plan(&dead_dir, "dead"),
            &serde_json::json!({
                "handleId": "dead",
                "toolCallId": "call-dead",
                "state": "active",
                "pid": 99,
                "pidStart": "start-b",
                "bootId": "boot",
                "hostId": "old-host"
            }),
            AT,
        )
        .unwrap();
    store
        .mark_handle(
            &plan(&handle_dir, "handle"),
            &serde_json::json!({
                "handleId": "open",
                "toolCallId": "call-open",
                "state": "active"
            }),
            AT,
        )
        .unwrap();

    boot(&mut store, |process| {
        process.pid == 42 && process.pid_start == "start-a"
    });

    assert_eq!(
        store.claim(&alive_id).unwrap().unwrap()["state"],
        "reconciling"
    );
    for id in [&dead_id, &handle_id] {
        let released = store.claim(id).unwrap().unwrap();
        assert_eq!(released["state"], "released", "{released}");
        assert_eq!(released["releaseReason"], "host_restarted_auto_reaped");
        assert!(store.has_closure(&plan_for_claim(&released)).unwrap());
    }
    let recovered = hold(&mut store, direct("restarted", NEW_EPOCH), &handle_dir);
    store.finish_owned(&recovered, AT).unwrap();
    assert_eq!(
        store.claim(&alive_id).unwrap().unwrap()["state"],
        "reconciling"
    );
}

#[test]
fn abandoned_reap_keeps_an_open_handle_that_has_no_pid() {
    let home = tempfile::tempdir().unwrap();
    let root = tempfile::tempdir().unwrap();
    let path = dir(root.path(), "live-handle");
    let mut store = ExecutionResourceStore::open_or_initialize(home.path()).unwrap();
    let id = reserve(&mut store, &path, "live-handle", "this-host");
    store
        .protect(
            &plan(&path, "live-handle"),
            Some("this-host"),
            None,
            "reconciling",
            &[],
            AT,
        )
        .unwrap();
    store
        .mark_handle(
            &plan(&path, "live-handle"),
            &serde_json::json!({
                "handleId": "open",
                "toolCallId": "call-open",
                "state": "active"
            }),
            AT,
        )
        .unwrap();

    store.reap_abandoned_claims(AT).unwrap();

    assert_eq!(store.claim(&id).unwrap().unwrap()["state"], "reconciling");
}

fn plan_for_claim(claim: &serde_json::Value) -> HostResourcePlan {
    HostResourcePlan {
        execution: SessionExecutionIdentity {
            plan_id: claim["execution"]["planId"].as_str().unwrap().into(),
            session_id: claim["execution"]["sessionId"].as_str().unwrap().into(),
            execution_epoch: claim["execution"]["executionEpoch"]
                .as_str()
                .unwrap()
                .into(),
            goal_revision: None,
            generation: None,
        },
        workspace_id: claim["workspaceId"].as_str().unwrap().into(),
        directory: None,
        title: "audit".into(),
        read_only: false,
    }
}

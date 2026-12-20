use peer_protocol::{ExecutionResourceOwner, ExecutionResourceScope, SessionExecutionIdentity};
use peer_store::{
    ExecutionResourceStore, HostResourcePlan, OwnedResourceClaim, ResourceAcquire, ResourceError,
    ResourceReservation, checkout_write_scope, git_common_dir,
};
use std::{
    fs,
    path::Path,
    process::Command,
    sync::Barrier,
    thread,
    time::{Duration, Instant},
};

const AT: &str = "2026-12-02T08:00:00.000Z";

fn direct(label: &str) -> ExecutionResourceOwner {
    ExecutionResourceOwner::DirectTurn {
        workspace_id: format!("workspace-{label}"),
        conversation_id: format!("conversation-{label}"),
        turn_id: format!("turn-{label}"),
        tool_call_id: format!("call-{label}"),
        host_epoch: format!("host-{label}"),
    }
}

fn legacy(path: &Path) -> HostResourcePlan {
    HostResourcePlan {
        execution: SessionExecutionIdentity {
            plan_id: "legacy-plan".into(),
            session_id: "legacy-session".into(),
            execution_epoch: "legacy-epoch".into(),
            goal_revision: None,
            generation: None,
        },
        workspace_id: "legacy-workspace".into(),
        directory: Some(path.into()),
        title: "legacy".into(),
        read_only: false,
    }
}

fn acquired(outcome: ResourceAcquire) -> OwnedResourceClaim {
    match outcome {
        ResourceAcquire::Acquired(claim) => claim,
        ResourceAcquire::Blocked(blocker) => panic!("unexpected blocker {blocker:?}"),
    }
}

fn directory(path: &Path) -> ExecutionResourceScope {
    ExecutionResourceScope::Directory {
        path: path.to_str().unwrap().into(),
    }
}

fn common(path: &Path) -> ExecutionResourceScope {
    ExecutionResourceScope::GitCommonDir {
        path: git_common_dir(path)
            .unwrap()
            .unwrap()
            .to_str()
            .unwrap()
            .into(),
    }
}

fn git(path: &Path, args: &[&str]) {
    let output = Command::new("git")
        .current_dir(path)
        .args(args)
        .output()
        .unwrap();
    assert!(output.status.success(), "{:?}", output);
}

#[test]
fn live_mcp_claims_are_shared_only_by_the_owning_execution_and_never_when_unknown() {
    let home = tempfile::tempdir().unwrap();
    let repo = tempfile::tempdir().unwrap();
    git(repo.path(), &["init", "-b", "main"]);
    let mut store = ExecutionResourceStore::open_or_initialize(home.path()).unwrap();
    let scope = directory(repo.path());
    let scopes = [scope.clone(), common(repo.path())];
    let owner = direct("bot");
    let connection = acquired(
        store
            .acquire_owned(owner.clone(), &scopes, None, AT)
            .unwrap(),
    );
    store.dispatch_owned(&connection, AT).unwrap();

    let mut next = owner;
    let ExecutionResourceOwner::DirectTurn { tool_call_id, .. } = &mut next else {
        unreachable!()
    };
    *tool_call_id = "follow-up".into();
    let companion = std::slice::from_ref(&connection);
    assert_eq!(
        store
            .acquire_owned_with_connections(next.clone(), &scopes, None, companion, AT)
            .unwrap_err(),
        ResourceError::ClaimScope
    );
    store.keep_live_connection(&connection, AT).unwrap();
    assert_eq!(
        store
            .acquire_owned_with_connections(direct("foreign"), &scopes, None, companion, AT)
            .unwrap_err(),
        ResourceError::ClaimScope
    );
    let mut newer = next.clone();
    let ExecutionResourceOwner::DirectTurn { host_epoch, .. } = &mut newer else {
        unreachable!()
    };
    *host_epoch = "next-epoch".into();
    assert_eq!(
        store
            .acquire_owned_with_connections(newer, &scopes, None, companion, AT)
            .unwrap_err(),
        ResourceError::ClaimScope
    );
    let following = acquired(
        store
            .acquire_owned_with_connections(next, std::slice::from_ref(&scope), None, companion, AT)
            .unwrap(),
    );
    assert_eq!(
        store
            .extend_owned(&following, &scopes[1..], companion, AT)
            .unwrap(),
        None
    );
    store.finish_owned(&following, AT).unwrap();
    for scope in &scopes {
        assert!(matches!(
            store
                .acquire_owned(direct("foreign"), std::slice::from_ref(scope), None, AT)
                .unwrap(),
            ResourceAcquire::Blocked(_)
        ));
    }

    store.retain_owned_unknown(&connection, AT).unwrap();
    assert_eq!(
        store.keep_live_connection(&connection, AT),
        Err(ResourceError::ClaimScope)
    );
    // The connection is no longer a live writer. The next acquire reaps it.
    let ResourceAcquire::Acquired(_) = store
        .acquire_owned(direct("foreign"), &scopes, None, AT)
        .unwrap()
    else {
        panic!("a dead retained connection must not block");
    };
    let audit = store.stored_release(connection.id()).unwrap().unwrap();
    assert_eq!(audit["releaseReason"], "owner_dead_auto_reaped");
    assert_eq!(audit["state"], "released");
}

#[test]
fn legacy_and_direct_admission_are_symmetric_and_stale_release_cannot_touch_a_new_holder() {
    let home = tempfile::tempdir().unwrap();
    let cwd = tempfile::tempdir().unwrap();
    let mut store = ExecutionResourceStore::initialize(home.path(), None).unwrap();
    let old = legacy(cwd.path());
    let reserve = || ResourceReservation {
        host_epoch: "old",
        scopes: &[],
        record_conflict: false,
    };
    let scope = directory(cwd.path());
    let first = acquired(
        store
            .acquire_owned(direct("first"), std::slice::from_ref(&scope), None, AT)
            .unwrap(),
    );
    let decision = store.reserve(&old, reserve(), AT).unwrap();
    assert_eq!(decision["blocker"]["ownerKind"], "direct_turn");
    store.finish_owned(&first, AT).unwrap();

    let second = acquired(
        store
            .acquire_owned(direct("second"), std::slice::from_ref(&scope), None, AT)
            .unwrap(),
    );
    assert_eq!(
        store.finish_owned(&first, AT),
        Err(ResourceError::ReceiptStale)
    );
    assert_eq!(store.admit_owned(&first), Err(ResourceError::ClaimClosed));
    assert_eq!(
        store.retain_owned_unknown(&first, AT),
        Err(ResourceError::ReceiptStale)
    );
    assert!(store.admit_owned(&second).is_ok());
    store.finish_owned(&second, AT).unwrap();

    assert_eq!(store.reserve(&old, reserve(), AT).unwrap()["allowed"], true);
    let original_legacy_row = store.claims_for(&old).unwrap();
    drop(store);
    let mut reopened = ExecutionResourceStore::initialize(home.path(), None).unwrap();
    assert_eq!(reopened.claims_for(&old).unwrap(), original_legacy_row);
    let ResourceAcquire::Blocked(blocked) = reopened
        .acquire_owned(direct("third"), &[scope], None, AT)
        .unwrap()
    else {
        panic!("legacy claimant must block direct writes");
    };
    assert_eq!(blocked.owner_kind, "legacy_plan");
}

#[cfg(unix)]
#[test]
fn path_aliases_and_subdirectories_compete_across_workspaces() {
    let home = tempfile::tempdir().unwrap();
    let cwd = tempfile::tempdir().unwrap();
    let repo = cwd.path().join("repository");
    fs::create_dir_all(repo.join("subdir")).unwrap();
    git(&repo, &["init", "-b", "main"]);
    let alias = cwd.path().join("alias");
    std::os::unix::fs::symlink(&repo, &alias).unwrap();
    let mut store = ExecutionResourceStore::initialize(home.path(), None).unwrap();
    let first = acquired(
        store
            .acquire_owned(
                direct("one"),
                &[checkout_write_scope(&repo).unwrap()],
                None,
                AT,
            )
            .unwrap(),
    );
    let second = store
        .acquire_owned(
            direct("two"),
            &[checkout_write_scope(alias.join("subdir")).unwrap()],
            None,
            AT,
        )
        .unwrap();
    assert!(matches!(second, ResourceAcquire::Blocked(_)));
    store.dispatch_owned(&first, AT).unwrap();
    store.retain_owned_unknown(&first, AT).unwrap();
    drop(store);
    let mut store = ExecutionResourceStore::open_or_initialize(home.path()).unwrap();
    assert!(matches!(
        store
            .acquire_owned(
                direct("alias"),
                &[checkout_write_scope(alias).unwrap()],
                None,
                AT
            )
            .unwrap(),
        ResourceAcquire::Acquired(_)
    ));
    assert_eq!(
        store.stored_release(first.id()).unwrap().unwrap()["releaseReason"],
        "owner_dead_auto_reaped"
    );
}

#[test]
fn separate_linked_checkouts_and_common_dir_have_independent_scopes() {
    let home = tempfile::tempdir().unwrap();
    let root = tempfile::tempdir().unwrap();
    let repo = root.path().join("repo");
    let first = root.path().join("first");
    let second = root.path().join("second");
    fs::create_dir(&repo).unwrap();
    git(&repo, &["init", "-b", "main"]);
    git(
        &repo,
        &[
            "-c",
            "user.name=Peer",
            "-c",
            "user.email=peer@example.test",
            "commit",
            "--allow-empty",
            "-m",
            "base",
        ],
    );
    git(
        &repo,
        &["worktree", "add", "-b", "first", first.to_str().unwrap()],
    );
    git(
        &repo,
        &["worktree", "add", "-b", "second", second.to_str().unwrap()],
    );
    assert_eq!(common(&repo), common(&first));
    assert_eq!(common(&first), common(&second));
    let mut store = ExecutionResourceStore::initialize(home.path(), None).unwrap();
    let one = acquired(
        store
            .acquire_owned(direct("first"), &[directory(&first)], None, AT)
            .unwrap(),
    );
    let two = acquired(
        store
            .acquire_owned(direct("second"), &[directory(&second)], None, AT)
            .unwrap(),
    );
    let metadata = acquired(
        store
            .acquire_owned(direct("metadata"), &[common(&repo)], None, AT)
            .unwrap(),
    );
    store.finish_owned(&one, AT).unwrap();
    // A failed union cannot leave the newly free checkout partially reserved.
    assert!(matches!(
        store
            .acquire_owned(
                direct("opaque"),
                &[directory(&first), common(&first)],
                None,
                AT
            )
            .unwrap(),
        ResourceAcquire::Blocked(_)
    ));
    assert!(
        store
            .inspect_owned_resources(&[directory(&first)])
            .unwrap()
            .is_none()
    );
    assert!(store.admit_owned(&two).is_ok());
    store.finish_owned(&metadata, AT).unwrap();
    assert!(matches!(
        store
            .acquire_owned(
                direct("opaque"),
                &[directory(&first), common(&first)],
                None,
                AT
            )
            .unwrap(),
        ResourceAcquire::Acquired(_)
    ));
}

#[test]
fn claim_race_child() {
    let Ok(root) = std::env::var("PEER_RESOURCE_RACE_HOME") else {
        return;
    };
    let root = Path::new(&root);
    let contender = std::env::var("PEER_RESOURCE_RACE_CONTENDER").unwrap();
    let scope = match std::env::var("PEER_RESOURCE_RACE_SCOPE").unwrap().as_str() {
        "directory" => directory(&root.join("repo")),
        "git" => common(&root.join("repo")),
        other => panic!("invalid fixture scope {other}"),
    };
    let mut store = ExecutionResourceStore::open_existing_writable(root).unwrap();
    fs::write(root.join(format!("ready-{contender}")), "").unwrap();
    let deadline = Instant::now() + Duration::from_secs(15);
    while !root.join("go").exists() {
        assert!(Instant::now() < deadline);
        thread::sleep(Duration::from_millis(5));
    }
    let result = store
        .acquire_owned(direct(&contender), &[scope], None, AT)
        .unwrap();
    let receipt = if matches!(result, ResourceAcquire::Acquired(_)) {
        "acquired"
    } else {
        "blocked"
    };
    fs::write(root.join(format!("result-{contender}")), receipt).unwrap();
}

#[test]
fn real_processes_compete_for_the_same_checkout_and_git_common_dir() {
    for scope in ["directory", "git"] {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path();
        let repo = home.join("repo");
        fs::create_dir(&repo).unwrap();
        git(&repo, &["init", "-b", "main"]);
        drop(ExecutionResourceStore::initialize(home, None).unwrap());
        let mut children: Vec<_> = ["one", "two"]
            .into_iter()
            .map(|label| {
                Command::new(std::env::current_exe().unwrap())
                    .args(["--exact", "claim_race_child"])
                    .env("PEER_RESOURCE_RACE_HOME", home)
                    .env("PEER_RESOURCE_RACE_SCOPE", scope)
                    .env("PEER_RESOURCE_RACE_CONTENDER", label)
                    .spawn()
                    .unwrap()
            })
            .collect();
        let deadline = Instant::now() + Duration::from_secs(15);
        while !["one", "two"]
            .into_iter()
            .all(|label| home.join(format!("ready-{label}")).exists())
        {
            if Instant::now() >= deadline {
                for child in &mut children {
                    let _ = child.kill();
                    let _ = child.wait();
                }
                panic!("fixture contenders failed to start");
            }
            thread::sleep(Duration::from_millis(5));
        }
        fs::write(home.join("go"), "").unwrap();
        for child in &mut children {
            assert!(child.wait().unwrap().success());
        }
        let mut results = ["one", "two"]
            .map(|label| fs::read_to_string(home.join(format!("result-{label}"))).unwrap());
        results.sort();
        assert_eq!(results, ["acquired", "blocked"]);
    }
}

#[test]
fn ordinary_admission_waits_for_first_resource_schema_commit() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path();
    let project_runtime = home.join("project-runtime");
    fs::create_dir(&project_runtime).unwrap();
    let ledger = project_runtime.join("execution-resources.sqlite");
    fs::File::create_new(&ledger).unwrap();
    let starting = Barrier::new(3);
    thread::scope(|threads| {
        let reading = threads.spawn(|| {
            starting.wait();
            ExecutionResourceStore::open_existing(home)
                .unwrap()
                .revision()
        });
        let opening = threads.spawn(|| {
            starting.wait();
            ExecutionResourceStore::open_or_initialize(home)
                .unwrap()
                .revision()
        });
        starting.wait();
        // Keep the file visible before its schema commits, as on a cold Bot Host.
        thread::sleep(Duration::from_millis(50));
        assert!(!reading.is_finished());
        assert!(!opening.is_finished());
        drop(ExecutionResourceStore::initialize(home, None).unwrap());
        assert_eq!(reading.join().unwrap(), Ok(0));
        assert_eq!(opening.join().unwrap(), Ok(0));
    });
}

#[test]
fn threads_contend_for_one_atomic_reservation() {
    let home = tempfile::tempdir().unwrap();
    let cwd = tempfile::tempdir().unwrap();
    drop(ExecutionResourceStore::initialize(home.path(), None).unwrap());
    let scope = directory(cwd.path());
    let ready = Barrier::new(2);
    let results = thread::scope(|threads| {
        let (home, ready, scope) = (home.path(), &ready, &scope);
        let start = |label| {
            threads.spawn(move || {
                let mut store = ExecutionResourceStore::open_existing_writable(home).unwrap();
                ready.wait();
                matches!(
                    store
                        .acquire_owned(direct(label), std::slice::from_ref(scope), None, AT)
                        .unwrap(),
                    ResourceAcquire::Acquired(_)
                )
            })
        };
        let one = start("one");
        let two = start("two");
        [one.join().unwrap(), two.join().unwrap()]
    });
    assert_ne!(results[0], results[1]);
}

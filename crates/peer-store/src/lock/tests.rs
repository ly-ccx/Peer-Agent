use super::*;
use std::{
    io::Read,
    process::{Child, Command, Stdio},
    sync::Barrier,
};

#[test]
#[ignore = "subprocess fixture"]
fn wait_for_stdin_close() {
    std::io::stdin().read_to_end(&mut Vec::new()).unwrap();
}

fn child() -> Child {
    Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "lock::tests::wait_for_stdin_close", "--ignored"])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .spawn()
        .unwrap()
}

fn dead_child_pid() -> i32 {
    let mut child = child();
    let pid = child.id() as i32;
    drop(child.stdin.take());
    assert!(child.wait().unwrap().success());
    drop(child);
    assert!(pid_is_dead(pid));
    pid
}

fn assert_busy(file: &Path) {
    assert!(matches!(
        DirectoryLock::acquire_recoverable(file, Duration::from_millis(20), None),
        Err(StoreError::LockBusy)
    ));
}

fn write_owner(path: &Path, owner: &Owner) -> Vec<u8> {
    let bytes = serde_json::to_vec(owner).unwrap();
    fs::write(path.join(OWNER_FILE), &bytes).unwrap();
    bytes
}

#[test]
fn bare_acquisition_preserves_the_multi_file_crash_fence() {
    let root = tempfile::tempdir().unwrap();
    let file = root.path().join("index.jsonl");
    let path = lock_path(&file);
    let held = DirectoryLock::acquire(&file, Duration::ZERO, None).unwrap();
    assert_eq!(fs::read_dir(&path).unwrap().count(), 0);
    held.release().unwrap();

    fs::create_dir(&path).unwrap();
    let mut owner = Owner::local().unwrap();
    owner.pid = dead_child_pid();
    let raw = write_owner(&path, &owner);
    assert!(matches!(
        DirectoryLock::acquire(&file, Duration::from_millis(20), None),
        Err(StoreError::LockBusy)
    ));
    assert_eq!(fs::read(path.join(OWNER_FILE)).unwrap(), raw);
}

#[test]
fn dead_local_owner_is_reclaimed_and_leaves_no_quarantine() {
    let root = tempfile::tempdir().unwrap();
    let file = root.path().join("llm-providers.json");
    let path = lock_path(&file);
    fs::create_dir(&path).unwrap();
    let mut owner = Owner::local().unwrap();
    owner.pid = dead_child_pid();
    write_owner(&path, &owner);

    let lock = DirectoryLock::acquire_recoverable(&file, Duration::ZERO, None).unwrap();
    lock.check_owned().unwrap();
    let current = Owner::read(&path).unwrap();
    assert_eq!(current.pid, std::process::id() as i32);
    assert_ne!(current.nonce, owner.nonce);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o700
        );
        assert_eq!(
            fs::metadata(path.join(OWNER_FILE))
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o600
        );
    }
    lock.release().unwrap();
    assert_eq!(fs::read_dir(root.path()).unwrap().count(), 0);
}

#[test]
fn live_foreign_and_unknown_owners_stay_busy() {
    let root = tempfile::tempdir().unwrap();
    let file = root.path().join("llm-providers.json");
    let path = lock_path(&file);
    fs::create_dir(&path).unwrap();
    let mut child = child();
    let mut owner = Owner::local().unwrap();
    let host = owner.host.clone();
    owner.pid = child.id() as i32;
    let live = write_owner(&path, &owner);
    assert_busy(&file);
    assert_eq!(fs::read(path.join(OWNER_FILE)).unwrap(), live);
    drop(child.stdin.take());
    assert!(child.wait().unwrap().success());

    owner.pid = std::process::id() as i32;
    let own = write_owner(&path, &owner);
    assert_busy(&file);
    assert_eq!(fs::read(path.join(OWNER_FILE)).unwrap(), own);
    owner.pid = child.id() as i32;
    drop(child);
    owner.host = "different-fixture-host.invalid".to_owned();
    let foreign = write_owner(&path, &owner);
    assert_busy(&file);
    assert_eq!(fs::read(path.join(OWNER_FILE)).unwrap(), foreign);

    owner.host = host;
    let mut invalid = serde_json::to_value(&owner).unwrap();
    invalid["unexpected"] = true.into();
    let invalid = serde_json::to_vec(&invalid).unwrap();
    fs::write(path.join(OWNER_FILE), &invalid).unwrap();
    assert_busy(&file);
    assert_eq!(fs::read(path.join(OWNER_FILE)).unwrap(), invalid);

    let known = write_owner(&path, &owner);
    fs::write(path.join("unknown"), b"preserve me").unwrap();
    assert_busy(&file);
    assert!(!DirectoryLock::reclaim_empty_legacy(&file).unwrap());
    assert_eq!(fs::read(path.join(OWNER_FILE)).unwrap(), known);
    assert_eq!(fs::read(path.join("unknown")).unwrap(), b"preserve me");
    assert_eq!(fs::read_dir(root.path()).unwrap().count(), 1);
}

#[test]
fn system_process_remains_busy_even_when_the_probe_is_denied() {
    // PID 1 on Unix and PID 4 on Windows are live system processes, and
    // querying another user's system process can return a permission error.
    #[cfg(unix)]
    let system_pid = 1;
    #[cfg(windows)]
    let system_pid = 4;
    assert!(!pid_is_dead(system_pid));
}

#[test]
fn bare_legacy_lock_stays_busy_until_explicit_offline_reclaim() {
    let root = tempfile::tempdir().unwrap();
    let file = root.path().join("llm-providers.json");
    let path = lock_path(&file);
    fs::create_dir(&path).unwrap();
    assert_busy(&file);
    #[cfg(unix)]
    {
        let yesterday = SystemTime::now() - Duration::from_secs(86_400);
        File::open(&path)
            .unwrap()
            .set_times(fs::FileTimes::new().set_modified(yesterday))
            .unwrap();
        assert_busy(&file);
    }
    assert!(DirectoryLock::reclaim_empty_legacy(&file).unwrap());
    assert!(!DirectoryLock::reclaim_empty_legacy(&file).unwrap());
    DirectoryLock::acquire_recoverable(&file, Duration::ZERO, None)
        .unwrap()
        .release()
        .unwrap();
    assert_eq!(fs::read_dir(root.path()).unwrap().count(), 0);
}

#[test]
fn concurrent_reclaimers_retire_one_candidate() {
    const ROUNDS: usize = if cfg!(windows) { 200 } else { 50 };
    const CONTENDERS: usize = 4;
    let root = tempfile::tempdir().unwrap();
    let file = root.path().join("llm-providers.json");
    let path = lock_path(&file);
    let dead_pid = dead_child_pid();
    for round in 1..=ROUNDS {
        fs::create_dir(&path).unwrap();
        let mut owner = Owner::local().unwrap();
        owner.pid = dead_pid;
        write_owner(&path, &owner);

        let ready = Barrier::new(CONTENDERS);
        let won = thread::scope(|scope| {
            let contenders = (0..CONTENDERS)
                .map(|_| {
                    scope.spawn(|| {
                        let id = directory_identity(&path).unwrap();
                        let observed = Owner::read(&path).unwrap();
                        ready.wait();
                        quarantine_lock(&path, id, Some(&observed.nonce))
                    })
                })
                .collect::<Vec<_>>();
            contenders
                .into_iter()
                .map(|thread| {
                    thread.join().unwrap().unwrap_or_else(|error| {
                        panic!("concurrent recovery failed in round {round}: {error:?}")
                    })
                })
                .filter(|won| *won)
                .count()
        });
        assert_eq!(won, 1, "round {round}");
        assert_eq!(
            fs::read_dir(root.path()).unwrap().count(),
            0,
            "round {round}"
        );
    }
    println!("{ROUNDS} rounds with {CONTENDERS} reclaimers produced one winner each");
    let next = DirectoryLock::acquire_recoverable(&file, Duration::ZERO, None).unwrap();
    assert_busy(&file);
    next.check_owned().unwrap();
    next.release().unwrap();
    assert_eq!(fs::read_dir(root.path()).unwrap().count(), 0);
}

#[cfg(windows)]
#[test]
fn windows_quarantine_move_refuses_existing_targets_and_sharing_conflicts() {
    use std::os::windows::fs::OpenOptionsExt;
    use winsafe::co::ERROR;

    let root = tempfile::tempdir().unwrap();
    let source = root.path().join("source");
    let target = root.path().join("target");
    fs::create_dir(&source).unwrap();
    fs::create_dir(&target).unwrap();
    let target_id = directory_identity(&target).unwrap();
    let collision = platform::move_lock_noreplace(&source, &target).unwrap_err();
    assert!(
        matches!(
            collision.kind(),
            io::ErrorKind::AlreadyExists | io::ErrorKind::PermissionDenied
        ),
        "existing-target error: {collision:?}"
    );
    assert!(path_has_identity(&target, &target_id));
    drop(target_id);
    fs::remove_dir(&target).unwrap();

    const FILE_SHARE_READ_WRITE: u32 = 0x0000_0003;
    const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
    let held = OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ_WRITE)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
        .open(&source)
        .unwrap();
    let sharing = platform::move_lock_noreplace(&source, &target).unwrap_err();
    assert_eq!(
        sharing.raw_os_error(),
        Some(ERROR::SHARING_VIOLATION.raw() as i32)
    );
    assert!(!target.exists());
    drop(held);

    platform::move_lock_noreplace(&source, &target).unwrap();
    let missing = platform::move_lock_noreplace(&source, &target).unwrap_err();
    assert_eq!(missing.kind(), io::ErrorKind::NotFound);
    println!(
        "Win32 move errors: existing target {collision:?}, sharing {sharing:?}, missing source {missing:?}"
    );
}

#[cfg(windows)]
#[test]
fn windows_concurrent_raw_quarantine_moves_preserve_the_directory() {
    use std::collections::BTreeMap;

    const ROUNDS: usize = 50;
    let mut outcomes = BTreeMap::new();
    let root = tempfile::tempdir().unwrap();
    let source = root.path().join("source");
    let target = root.path().join("target");
    for round in 1..=ROUNDS {
        fs::create_dir(&source).unwrap();
        fs::write(source.join("body"), b"verify source identity").unwrap();
        let ready = Barrier::new(2);
        let results = thread::scope(|scope| {
            let contender = || {
                let id = directory_identity(&source).unwrap();
                ready.wait();
                (id, platform::move_lock_noreplace(&source, &target))
            };
            let first = scope.spawn(contender);
            let second = scope.spawn(contender);
            [first.join().unwrap(), second.join().unwrap()]
        });
        // MoveFileEx may accept a same-object rename. Production must arbitrate
        // before it calls this API, regardless of how many raw calls succeed.
        assert!(
            results.iter().any(|(_, result)| result.is_ok()),
            "round {round}: {results:?}"
        );
        for (id, result) in results {
            assert!(path_has_identity(&target, &id));
            let code = result.err().map(|error| error.raw_os_error().unwrap());
            *outcomes.entry(code).or_insert(0) += 1;
        }
        assert!(!source.exists());
        assert_eq!(
            fs::read(target.join("body")).unwrap(),
            b"verify source identity"
        );
        fs::remove_file(target.join("body")).unwrap();
        fs::remove_dir(&target).unwrap();
    }
    println!("{ROUNDS} rounds of unguarded Win32 moves (None is success): {outcomes:?}");
}

#[test]
fn a_preexisting_generation_quarantine_is_preserved() {
    let root = tempfile::tempdir().unwrap();
    let file = root.path().join("llm-providers.json");
    let path = lock_path(&file);
    fs::create_dir(&path).unwrap();
    let mut owner = Owner::local().unwrap();
    owner.pid = dead_child_pid();
    let raw = write_owner(&path, &owner);
    let moved = root
        .path()
        .join(format!("llm-providers.json.lock.reclaim.{}", owner.nonce));
    fs::create_dir(&moved).unwrap();

    assert_busy(&file);
    assert!(moved.is_dir());
    assert_eq!(fs::read(path.join(OWNER_FILE)).unwrap(), raw);
}

#[cfg(windows)]
#[test]
fn quarantine_move_waits_for_a_concurrent_owner_read_handle() {
    let root = tempfile::tempdir().unwrap();
    let path = lock_path(&root.path().join("llm-providers.json"));
    fs::create_dir(&path).unwrap();
    let id = directory_identity(&path).unwrap();
    let mut owner = Owner::local().unwrap();
    owner.pid = dead_child_pid();
    write_owner(&path, &owner);

    let reader = platform::open_readonly_nofollow(&path.join(OWNER_FILE)).unwrap();
    let conflict = platform::move_lock_noreplace(&path, &root.path().join("probe")).unwrap_err();
    assert!(windows_lock_conflict(&conflict), "{conflict:?}");
    thread::scope(|scope| {
        scope.spawn(move || {
            thread::sleep(Duration::from_millis(25));
            drop(reader);
        });
        assert!(quarantine_lock(&path, id, Some(&owner.nonce)).unwrap());
    });
    assert_eq!(fs::read_dir(root.path()).unwrap().count(), 0);
}

#[cfg(windows)]
#[test]
fn quarantine_move_preserves_a_replacement_after_a_sharing_conflict() {
    let root = tempfile::tempdir().unwrap();
    let path = lock_path(&root.path().join("llm-providers.json"));
    fs::create_dir(&path).unwrap();
    let id = directory_identity(&path).unwrap();
    let mut owner = Owner::local().unwrap();
    owner.pid = dead_child_pid();
    let original = write_owner(&path, &owner);
    let moved = root.path().join("quarantine");
    let displaced = root.path().join("original");
    let reader = platform::open_readonly_nofollow(&path.join(OWNER_FILE)).unwrap();
    let mut reader = Some(reader);
    let replacement = Owner::local().unwrap();
    let retired = move_to_quarantine(&path, &moved, &id, Some(&owner.nonce), |from, to| {
        let conflict = platform::move_lock_noreplace(from, to).unwrap_err();
        assert!(windows_lock_conflict(&conflict), "{conflict:?}");
        drop(reader.take().expect("a replacement must prevent a retry"));
        fs::rename(from, &displaced).unwrap();
        fs::create_dir(from).unwrap();
        write_owner(from, &replacement);
        Err(conflict)
    });
    assert!(!retired.unwrap());
    assert!(!moved.exists());
    assert_eq!(Owner::read(&path).unwrap().nonce, replacement.nonce);
    assert_eq!(fs::read(displaced.join(OWNER_FILE)).unwrap(), original);
}

#[cfg(windows)]
#[test]
fn quarantine_cleanup_waits_for_a_concurrent_owner_read_handle() {
    let root = tempfile::tempdir().unwrap();
    let path = lock_path(&root.path().join("llm-providers.json"));
    fs::create_dir(&path).unwrap();
    let id = directory_identity(&path).unwrap();
    let mut owner = Owner::local().unwrap();
    owner.pid = dead_child_pid();
    write_owner(&path, &owner);
    let moved = root.path().join("quarantine");
    fs::rename(&path, &moved).unwrap();
    // Allow other readers to verify the owner while denying owner deletion.
    use std::os::windows::fs::OpenOptionsExt;
    let reader = OpenOptions::new()
        .read(true)
        .share_mode(0x0000_0003) // FILE_SHARE_READ | FILE_SHARE_WRITE
        .open(moved.join(OWNER_FILE))
        .unwrap();
    let conflict = fs::remove_file(moved.join(OWNER_FILE)).unwrap_err();
    assert!(windows_lock_conflict(&conflict), "{conflict:?}");
    thread::scope(|scope| {
        scope.spawn(move || {
            thread::sleep(Duration::from_millis(20));
            drop(reader);
        });
        assert!(finish_quarantine(&moved, &id, Some(&owner.nonce)).unwrap());
    });
    drop(id);
    assert_eq!(fs::read_dir(root.path()).unwrap().count(), 0);
}

#[test]
fn a_quarantined_replacement_and_its_unknown_body_are_preserved() {
    let root = tempfile::tempdir().unwrap();
    let file = root.path().join("llm-providers.json");
    let path = lock_path(&file);
    fs::create_dir(&path).unwrap();
    let stale = directory_identity(&path).unwrap();
    let stale_owner = Owner::local().unwrap();
    write_owner(&path, &stale_owner);
    let displaced = root.path().join("original");
    fs::rename(&path, &displaced).unwrap();

    let next = DirectoryLock::acquire_recoverable(&file, Duration::ZERO, None).unwrap();
    let moved = root.path().join("quarantine");
    fs::rename(&path, &moved).unwrap();
    let owner = fs::read(moved.join(OWNER_FILE)).unwrap();
    fs::write(moved.join("unknown"), b"preserve me").unwrap();

    assert!(matches!(
        finish_quarantine(&moved, &stale, Some(&stale_owner.nonce)),
        Err(StoreError::LockOwnershipChanged)
    ));
    assert!(matches!(
        next.check_owned(),
        Err(StoreError::LockOwnershipChanged)
    ));
    assert_eq!(fs::read(moved.join(OWNER_FILE)).unwrap(), owner);
    assert_eq!(fs::read(moved.join("unknown")).unwrap(), b"preserve me");
}

#[test]
fn replacement_owner_record_fences_an_unchanged_directory() {
    let root = tempfile::tempdir().unwrap();
    let file = root.path().join("llm-providers.json");
    let path = lock_path(&file);
    let lock = DirectoryLock::acquire_recoverable(&file, Duration::ZERO, None).unwrap();
    let newer = write_owner(&path, &Owner::local().unwrap());
    assert!(matches!(
        lock.release(),
        Err(StoreError::LockOwnershipChanged)
    ));
    assert_eq!(fs::read(path.join(OWNER_FILE)).unwrap(), newer);
}

#[test]
#[ignore = "subprocess fixture exits without dropping locks"]
fn abandoned_v2_owner() {
    let file = PathBuf::from(std::env::var_os("PEER_TEST_LOCK_FILE").unwrap());
    let _held = DirectoryLock::acquire_v2(&file, Duration::ZERO, None).unwrap();
    std::process::exit(77);
}

#[test]
fn v2_dead_owner_and_abandoned_reclaimer_recover_without_stealing_live_or_bare_locks() {
    let dir = tempfile::tempdir().unwrap();
    for name in ["index.jsonl", "mutation"] {
        let file = dir.path().join(name);
        let path = lock_path(&file);
        let status = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "lock::tests::abandoned_v2_owner", "--ignored"])
            .env("PEER_TEST_LOCK_FILE", &file)
            .status()
            .unwrap();
        assert_eq!(status.code(), Some(77));
        let previous = Owner::read(&path).unwrap();
        let reservation = dir
            .path()
            .join(format!("{name}.lock.reclaim.{}", previous.nonce));
        fs::create_dir(&reservation).unwrap();
        let mut contender = Owner::local().unwrap();
        contender.version = 2;
        write_owner(&reservation, &contender);
        assert!(matches!(
            DirectoryLock::acquire_v2(&file, Duration::ZERO, None),
            Err(StoreError::LockBusy)
        ));
        contender.pid = dead_child_pid();
        write_owner(&reservation, &contender);
        let lock = DirectoryLock::acquire_v2(&file, Duration::ZERO, None).unwrap();
        assert!(!reservation.exists());
        assert!(matches!(
            DirectoryLock::acquire_v2(&file, Duration::ZERO, None),
            Err(StoreError::LockBusy)
        ));
        lock.release().unwrap();
        fs::create_dir(&path).unwrap();
        assert!(matches!(
            DirectoryLock::acquire_v2(&file, Duration::ZERO, None),
            Err(StoreError::LockBusy)
        ));
        assert!(DirectoryLock::reclaim_empty_legacy(&file).unwrap());
    }
}

#[test]
fn page_root_owner_death_allows_a_fresh_document_publication() {
    let home = tempfile::tempdir().unwrap();
    let pages = home.path().join("pages");
    fs::create_dir(&pages).unwrap();
    let status = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "lock::tests::abandoned_v2_owner", "--ignored"])
        .env("PEER_TEST_LOCK_FILE", pages.join("mutation"))
        .status()
        .unwrap();
    assert_eq!(status.code(), Some(77));
    let docs = crate::pages::DocumentPages::new(home.path());
    let commit=docs.create(serde_json::from_value(serde_json::json!({"title":"recovered","operationId":"after-crash","content":"verified","format":"markdown"})).unwrap(),"bot".into(),"t".into()).unwrap();
    assert_eq!(docs.get(&commit.record.id, None).unwrap().2, "verified");
}

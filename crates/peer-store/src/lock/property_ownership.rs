use super::*;
use proptest::prelude::*;
use std::process::{Command, Stdio};

fn reaped_pid() -> i32 {
    let mut child = Command::new(std::env::current_exe().unwrap())
        .arg("--list")
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    let pid = child.id() as i32;
    assert!(child.wait().unwrap().success());
    pid
}

// A crashed process leaves its published owner record, but the OS closes its
// directory handle (important on Windows). Replay the abandoned nonce against
// the live directory identity to test fencing even if an identity is reused.
fn recover_and_check_abandoned_nonce(file: &Path) -> DirectoryLock {
    let mut abandoned = DirectoryLock::acquire_v2(file, Duration::ZERO, None).unwrap();
    let published = lock_path(file);
    let mut record = Owner::read(&published).unwrap();
    record.pid = reaped_pid();
    fs::write(
        published.join(OWNER_FILE),
        serde_json::to_vec(&record).unwrap(),
    )
    .unwrap();
    abandoned.owned = false;
    drop(abandoned);

    let current = DirectoryLock::acquire_v2(file, Duration::ZERO, None).unwrap();
    let stale = DirectoryLock {
        identity: LockIdentity::Recoverable {
            directory: directory_identity(&published).unwrap(),
            nonce: record.nonce,
            atomic_release: true,
        },
        path: published,
        owned: true,
    };
    assert_eq!(stale.release(), Err(StoreError::LockOwnershipChanged));
    current.check_owned().unwrap();
    current
}

proptest! {
    // A1 / INV-02,14. Start from a recovered v2 owner and model later transitions.
    #[test]
    #[ignore = "Nightly samples complete crash, reclamation and release traces"]
    fn property_nightly_v2_lock_ownership_trace(
        actors in 2usize..=4,
        steps in prop::collection::vec((0usize..4,any::<bool>()),2..10),
    ) {
        let root = tempfile::tempdir().unwrap();
        let file = root.path().join("index");
        let acquire = || DirectoryLock::acquire_v2(&file, Duration::ZERO, None);
        let mut held: Vec<Option<DirectoryLock>> = (0..actors).map(|_| None).collect();
        held[0] = Some(recover_and_check_abandoned_nonce(&file));
        let mut live = Some(0);
        for (actor, release) in steps {
            let actor = actor % actors;
            if release {
                if let Some(lock) = held[actor].take() {
                    prop_assert_eq!(live, Some(actor));
                    lock.release().unwrap();
                    live = None;
                }
            } else if live.is_some() {
                prop_assert!(matches!(acquire(), Err(StoreError::LockBusy)));
            } else {
                held[actor] = Some(acquire().unwrap());
                live = Some(actor);
            }
            for (actor, handle) in held.iter().enumerate() {
                let owns = handle
                    .as_ref()
                    .is_some_and(|lock| lock.check_owned().is_ok());
                prop_assert_eq!(owns, live == Some(actor));
            }
        }
        drop(held);
        acquire().unwrap().release().unwrap();
    }
}

// Check crash takeover and nonce fencing once. Each short case then
// checks the model against a new lock through bounded acquire/observe/release.
#[test]
fn property_io_lock_ownership() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("resource");
    let acquire = || DirectoryLock::acquire_v2(&path, Duration::ZERO, None);
    let published = lock_path(&path);
    recover_and_check_abandoned_nonce(&path).release().unwrap();
    proptest!(|(actors in 2usize..=4, steps in prop::collection::vec((0usize..4,0u8..3),2..6))| {
        let mut handles: Vec<Option<DirectoryLock>> = (0..actors).map(|_| None).collect();
        let mut owner = None;
        for (actor, op) in steps {
            let actor = actor % actors;
            match op {
                0 if owner.is_none() => {
                    handles[actor] = Some(acquire().unwrap());
                    owner = Some(actor);
                }
                0 => prop_assert!(matches!(acquire(), Err(StoreError::LockBusy))),
                1 if owner == Some(actor) => {
                    handles[actor].take().unwrap().release().unwrap();
                    owner = None;
                }
                _ => {}
            }
            for (index, handle) in handles.iter().enumerate() {
                prop_assert_eq!(
                    handle.as_ref().is_some_and(|h| h.check_owned().is_ok()),
                    owner == Some(index)
                );
            }
        }
        drop(handles);
        prop_assert!(!published.exists());
    });
}

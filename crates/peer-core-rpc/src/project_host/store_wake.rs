//! Other processes cannot signal our Notify. Watch the file SQLite writes,
//! then re-read under BEGIN IMMEDIATE. Events are hints, never admission facts.
use super::ProjectHostRuntime;
use notify::{Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher};
use peer_runtime::CancellationToken;
use sha2::{Digest, Sha256};
use std::{path::Path, sync::Arc, time::Duration};
use tokio::sync::mpsc;

pub(super) struct StoreWake {
    _watcher: RecommendedWatcher,
    changes: mpsc::Receiver<()>,
}

impl StoreWake {
    pub(super) fn new(file: &Path) -> Option<Self> {
        let (tx, changes) = mpsc::channel(1);
        let mut sender = Some(tx);
        let mut watcher = notify::recommended_watcher(move |event: notify::Result<Event>| {
            match event {
                Ok(event) if event.need_rescan() => { sender.take(); }
                Err(_) | Ok(Event {kind: EventKind::Remove(_) | EventKind::Modify(notify::event::ModifyKind::Name(_)), ..}) => {
                    // The old inode may never emit again. Closing the channel
                    // switches the receiver to bounded reconciliation.
                    sender.take();
                }
                Ok(Event {kind: EventKind::Access(_), ..}) => {}
                Ok(_) => if let Some(tx) = &sender { let _ = tx.try_send(()); },
            }
        })
        .ok()?;
        watcher.watch(file, RecursiveMode::NonRecursive).ok()?;
        Some(Self {
            _watcher: watcher,
            changes,
        })
    }

    pub(super) async fn wait(watch: &mut Option<Self>, fallback: Duration) {
        if let Some(w) = watch {
            if w.changes.recv().await.is_some() {
                return;
            }
            *watch = None;
            return;
        }
        // Preserve external writer discovery on filesystems without watches.
        tokio::time::sleep(fallback).await;
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct FileMetaStamp {
    len: u64,
    modified_ns: i128,
    #[cfg(unix)]
    ino: u64,
    #[cfg(unix)]
    ctime_ns: i128,
}

fn file_meta_stamp(path: &Path) -> Option<FileMetaStamp> {
    let meta = std::fs::metadata(path).ok()?;
    let modified_ns = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_nanos() as i128)
        .unwrap_or(0);
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        Some(FileMetaStamp {
            len: meta.len(),
            modified_ns,
            ino: meta.ino(),
            ctime_ns: i128::from(meta.ctime()) * 1_000_000_000 + i128::from(meta.ctime_nsec()),
        })
    }
    #[cfg(not(unix))]
    {
        Some(FileMetaStamp {
            len: meta.len(),
            modified_ns,
        })
    }
}

fn file_digest(path: &Path) -> Option<[u8; 32]> {
    let bytes = std::fs::read(path).ok()?;
    let mut hasher = Sha256::new();
    hasher.update(&bytes);
    Some(hasher.finalize().into())
}

fn global_policy_stamps(home: &Path) -> (Option<FileMetaStamp>, Option<FileMetaStamp>) {
    (
        file_meta_stamp(&home.join("settings.json")),
        file_meta_stamp(&home.join("project-runtime").join("memory-format.json")),
    )
}

fn global_policy_fingerprint(home: &Path) -> (Option<[u8; 32]>, Option<[u8; 32]>) {
    (
        file_digest(&home.join("settings.json")),
        file_digest(&home.join("project-runtime").join("memory-format.json")),
    )
}

/// Detect external disk changes to `settings.json` and
/// `project-runtime/memory-format.json` in Rust Core (ADR 140 & ADR 165).
///
/// Uses O(1) `stat()` on those 2 exact paths (zero open FDs, zero `kqueue`
/// directory recursion, immune to atomic-rename inode replacement) and reads
/// file bytes only when metadata changes, emitting `project.bot.changed` with
/// `memoryPolicyChanged: true` only when content actually changes.
pub(super) fn spawn_memory_policy_watcher(
    runtime: Arc<ProjectHostRuntime>,
    shutdown: CancellationToken,
) {
    let home =
        std::fs::canonicalize(&runtime.data_home).unwrap_or_else(|_| runtime.data_home.clone());
    let weak = Arc::downgrade(&runtime);
    runtime.spawner.spawn_send(async move {
        let mut last_stamps = global_policy_stamps(&home);
        let mut last_digest = global_policy_fingerprint(&home);
        let mut ticker = tokio::time::interval(Duration::from_millis(250));
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        ticker.tick().await;
        loop {
            tokio::select! {
                _ = shutdown.cancelled() => break,
                _ = ticker.tick() => {}
            }
            let Some(rt) = weak.upgrade() else {
                break;
            };
            let next_stamps = global_policy_stamps(&home);
            if next_stamps == last_stamps {
                continue;
            }
            last_stamps = next_stamps;
            let next_digest = global_policy_fingerprint(&home);
            if next_digest != last_digest {
                last_digest = next_digest;
                let ids = rt.host.profiles().list_workspace_ids();
                if !ids.is_empty() {
                    rt.emit_memory_policy_changed(ids);
                }
            }
        }
    });
}

#[tokio::test]
async fn independent_sqlite_writer_wakes_parked_reader() {
    use rusqlite::Connection;
    for wal in [true, false] {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("store.sqlite");
        let reader = Connection::open(&file).unwrap();
        if wal {
            reader.pragma_update(None, "journal_mode", "WAL").unwrap();
        }
        reader
            .execute_batch("CREATE TABLE work(value INTEGER)")
            .unwrap();
        let watched = if wal {
            dir.path().join("store.sqlite-wal")
        } else {
            file.clone()
        };
        let mut watch = StoreWake::new(&watched);
        assert!(watch.is_some());
        assert!(
            tokio::time::timeout(
                Duration::from_millis(80),
                StoreWake::wait(&mut watch, Duration::from_secs(30))
            )
            .await
            .is_err()
        );
        Connection::open(file)
            .unwrap()
            .execute("INSERT INTO work VALUES(1)", [])
            .unwrap();
        tokio::time::timeout(
            Duration::from_secs(3),
            StoreWake::wait(&mut watch, Duration::from_secs(30)),
        )
        .await
        .unwrap();
        assert_eq!(
            reader
                .query_row("SELECT value FROM work", [], |row| row.get::<_, i64>(0))
                .unwrap(),
            1
        );
    }
}

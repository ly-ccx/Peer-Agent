//! Other processes cannot signal our Notify. Watch the file SQLite writes,
//! then re-read under BEGIN IMMEDIATE. Events are hints, never admission facts.
use notify::{Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher};
use std::{path::Path, time::Duration};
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

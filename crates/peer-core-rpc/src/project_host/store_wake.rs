//! Other processes cannot signal our Notify. Watch the file SQLite writes,
//! then re-read under BEGIN IMMEDIATE. Events are hints, never admission facts.
use super::ProjectHostRuntime;
use notify::{Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher};
use peer_runtime::CancellationToken;
use sha2::{Digest, Sha256};
use std::{
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};
use tokio::sync::mpsc;

const POLICY_WATCH_DEBOUNCE: Duration = Duration::from_millis(50);
const POLICY_WATCH_FALLBACK_POLL: Duration = Duration::from_secs(2);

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

#[cfg(target_os = "macos")]
mod platform_watcher {
    use kqueue::{EventFilter, FilterFlag, Watcher as KqueueWatcher};
    use std::os::unix::fs::MetadataExt;
    use std::path::{Path, PathBuf};
    use tokio::io::{Interest, unix::AsyncFd};

    fn vnode_flags() -> FilterFlag {
        FilterFlag::NOTE_DELETE
            | FilterFlag::NOTE_WRITE
            | FilterFlag::NOTE_EXTEND
            | FilterFlag::NOTE_ATTRIB
            | FilterFlag::NOTE_LINK
            | FilterFlag::NOTE_RENAME
            | FilterFlag::NOTE_REVOKE
    }

    #[derive(Clone, Copy, PartialEq, Eq)]
    struct PathIdentity {
        dev: u64,
        ino: u64,
    }

    fn path_identity(path: &Path, expect_dir: bool) -> Option<PathIdentity> {
        let meta = std::fs::metadata(path).ok()?;
        if expect_dir != meta.is_dir() || (!expect_dir && !meta.is_file()) {
            return None;
        }
        Some(PathIdentity {
            dev: meta.dev(),
            ino: meta.ino(),
        })
    }

    /// Strictly non-recursive macOS kqueue watcher over at most 4 exact paths:
    /// `home`, `home/settings.json`, `home/project-runtime`, and
    /// `home/project-runtime/memory-format.json`.
    ///
    /// Using `kqueue::Watcher` directly through Tokio's `AsyncFd` avoids both
    /// `notify 8.2`'s `KqueueWatcher` directory-event recursive escalation and
    /// kqueue's omission of in-place file writes on parent directory vnodes,
    /// keeping FD usage <= 5 and idle CPU at 0.
    pub(super) struct MemoryPolicyWatcher {
        home: PathBuf,
        settings_path: PathBuf,
        runtime_dir: PathBuf,
        marker_path: PathBuf,
        home_id: Option<PathIdentity>,
        settings_id: Option<PathIdentity>,
        runtime_id: Option<PathIdentity>,
        marker_id: Option<PathIdentity>,
        kq: AsyncFd<KqueueWatcher>,
    }

    impl MemoryPolicyWatcher {
        pub(super) fn new(home: &Path) -> Option<Self> {
            let home_id = path_identity(home, true)?;
            let settings_path = home.join("settings.json");
            let runtime_dir = home.join("project-runtime");
            let marker_path = runtime_dir.join("memory-format.json");

            let mut watcher = KqueueWatcher::new().ok()?;
            watcher
                .add_filename(home, EventFilter::EVFILT_VNODE, vnode_flags())
                .ok()?;

            let mut settings_id = None;
            if let Some(id) = path_identity(&settings_path, false)
                && watcher
                    .add_filename(&settings_path, EventFilter::EVFILT_VNODE, vnode_flags())
                    .is_ok()
            {
                settings_id = Some(id);
            }

            let mut runtime_id = None;
            if let Some(id) = path_identity(&runtime_dir, true)
                && watcher
                    .add_filename(&runtime_dir, EventFilter::EVFILT_VNODE, vnode_flags())
                    .is_ok()
            {
                runtime_id = Some(id);
            }

            let mut marker_id = None;
            if let Some(id) = path_identity(&marker_path, false)
                && watcher
                    .add_filename(&marker_path, EventFilter::EVFILT_VNODE, vnode_flags())
                    .is_ok()
            {
                marker_id = Some(id);
            }

            watcher.watch().ok()?;
            let kq = AsyncFd::with_interest(watcher, Interest::READABLE).ok()?;

            Some(Self {
                home: home.to_path_buf(),
                settings_path,
                runtime_dir,
                marker_path,
                home_id: Some(home_id),
                settings_id,
                runtime_id,
                marker_id,
                kq,
            })
        }

        pub(super) async fn wait_for_change(&mut self) -> bool {
            loop {
                let Ok(mut guard) = self.kq.readable().await else {
                    return false;
                };
                let mut saw_event = false;
                while self.kq.get_ref().poll(None).is_some() {
                    saw_event = true;
                }
                guard.clear_ready();
                if saw_event {
                    return true;
                }
            }
        }

        pub(super) fn drain_pending(&mut self) {
            while self.kq.get_ref().poll(None).is_some() {}
        }

        fn sync_one(
            watcher: &mut KqueueWatcher,
            path: &Path,
            expect_dir: bool,
            tracked: &mut Option<PathIdentity>,
        ) -> bool {
            let current = path_identity(path, expect_dir);
            if current == *tracked {
                return false;
            }
            match current {
                Some(id) => {
                    if watcher
                        .add_filename(path, EventFilter::EVFILT_VNODE, vnode_flags())
                        .is_ok()
                    {
                        *tracked = Some(id);
                        return true;
                    }
                }
                None => {
                    if tracked.is_some() {
                        let _ = watcher.remove_filename(path, EventFilter::EVFILT_VNODE);
                        *tracked = None;
                        return true;
                    }
                }
            }
            false
        }

        pub(super) fn sync_targets(&mut self) {
            let watcher = self.kq.get_mut();
            let mut changed = false;
            changed |= Self::sync_one(watcher, &self.home, true, &mut self.home_id);
            changed |= Self::sync_one(watcher, &self.settings_path, false, &mut self.settings_id);
            changed |= Self::sync_one(watcher, &self.runtime_dir, true, &mut self.runtime_id);
            changed |= Self::sync_one(watcher, &self.marker_path, false, &mut self.marker_id);
            if changed {
                let _ = watcher.watch();
            }
        }

        #[cfg(test)]
        pub(super) fn watched_count(&self) -> usize {
            usize::from(self.home_id.is_some())
                + usize::from(self.settings_id.is_some())
                + usize::from(self.runtime_id.is_some())
                + usize::from(self.marker_id.is_some())
        }
    }
}

#[cfg(any(not(target_os = "macos"), test))]
fn is_relevant_notify_event(
    event: &Event,
    home: &Path,
    settings_path: &Path,
    runtime_dir: &Path,
    marker_path: &Path,
) -> bool {
    if event.need_rescan() {
        return true;
    }
    if matches!(
        event.kind,
        EventKind::Access(
            notify::event::AccessKind::Open(_)
                | notify::event::AccessKind::Read
                | notify::event::AccessKind::Close(notify::event::AccessMode::Read)
        )
    ) {
        return false;
    }
    if event.paths.is_empty() {
        return true;
    }
    event.paths.iter().any(|p| {
        p == settings_path
            || p == marker_path
            || p == runtime_dir
            || p == home
            || p.file_name().is_some_and(|name| {
                name == "settings.json" || name == "memory-format.json" || name == "project-runtime"
            })
    })
}

#[cfg(not(target_os = "macos"))]
mod platform_watcher {
    use super::is_relevant_notify_event;
    use notify::{Event, RecommendedWatcher, RecursiveMode, Watcher};
    use std::path::{Path, PathBuf};
    use tokio::sync::mpsc;

    #[cfg(unix)]
    #[derive(Clone, Copy, PartialEq, Eq)]
    struct DirIdentity {
        dev: u64,
        ino: u64,
    }

    #[cfg(not(unix))]
    #[derive(Clone, Copy, PartialEq, Eq)]
    struct DirIdentity;

    fn dir_identity(path: &Path) -> Option<DirIdentity> {
        let meta = std::fs::metadata(path).ok()?;
        if !meta.is_dir() {
            return None;
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            Some(DirIdentity {
                dev: meta.dev(),
                ino: meta.ino(),
            })
        }
        #[cfg(not(unix))]
        {
            Some(DirIdentity)
        }
    }

    /// Event-driven watcher over `home` and `home/project-runtime` using
    /// `RecursiveMode::NonRecursive` (at most 2 directories, zero recursion).
    pub(super) struct MemoryPolicyWatcher {
        watcher: RecommendedWatcher,
        changes: mpsc::Receiver<()>,
        runtime_dir: PathBuf,
        runtime_id: Option<DirIdentity>,
    }

    impl MemoryPolicyWatcher {
        pub(super) fn new(home: &Path) -> Option<Self> {
            let home_buf = home.to_path_buf();
            let settings_path = home.join("settings.json");
            let runtime_dir = home.join("project-runtime");
            let marker_path = runtime_dir.join("memory-format.json");
            let filter_home = home_buf.clone();
            let filter_runtime = runtime_dir.clone();
            let (tx, changes) = mpsc::channel(1);
            let mut watcher = notify::recommended_watcher(move |res: notify::Result<Event>| {
                let wake = match res {
                    Ok(event) => is_relevant_notify_event(
                        &event,
                        &filter_home,
                        &settings_path,
                        &filter_runtime,
                        &marker_path,
                    ),
                    Err(_) => true,
                };
                if wake {
                    let _ = tx.try_send(());
                }
            })
            .ok()?;

            watcher.watch(&home_buf, RecursiveMode::NonRecursive).ok()?;
            let mut runtime_id = None;
            if let Some(id) = dir_identity(&runtime_dir)
                && watcher
                    .watch(&runtime_dir, RecursiveMode::NonRecursive)
                    .is_ok()
            {
                runtime_id = Some(id);
            }

            Some(Self {
                watcher,
                changes,
                runtime_dir,
                runtime_id,
            })
        }

        pub(super) async fn wait_for_change(&mut self) -> bool {
            self.changes.recv().await.is_some()
        }

        pub(super) fn drain_pending(&mut self) {
            while self.changes.try_recv().is_ok() {}
        }

        pub(super) fn sync_targets(&mut self) {
            let current = dir_identity(&self.runtime_dir);
            if current == self.runtime_id {
                return;
            }
            if self.runtime_id.is_some() {
                let _ = self.watcher.unwatch(&self.runtime_dir);
                self.runtime_id = None;
            }
            if let Some(id) = current
                && self
                    .watcher
                    .watch(&self.runtime_dir, RecursiveMode::NonRecursive)
                    .is_ok()
            {
                self.runtime_id = Some(id);
            }
        }

        #[cfg(test)]
        pub(super) fn watched_count(&self) -> usize {
            1 + usize::from(self.runtime_id.is_some())
        }
    }
}

use platform_watcher::MemoryPolicyWatcher;

async fn run_memory_policy_watcher<F>(home: PathBuf, shutdown: CancellationToken, mut on_change: F)
where
    F: FnMut() -> bool,
{
    let mut watcher = MemoryPolicyWatcher::new(&home);
    let mut last_stamps = global_policy_stamps(&home);
    let mut last_digest = global_policy_fingerprint(&home);

    loop {
        if let Some(active) = watcher.as_mut() {
            let alive = tokio::select! {
                _ = shutdown.cancelled() => break,
                alive = active.wait_for_change() => alive,
            };
            if !alive {
                watcher = None;
            } else {
                let debounce = tokio::time::sleep(POLICY_WATCH_DEBOUNCE);
                tokio::pin!(debounce);
                let mut still_alive = true;
                loop {
                    tokio::select! {
                        _ = shutdown.cancelled() => return,
                        _ = &mut debounce => break,
                        alive = active.wait_for_change(), if still_alive => {
                            if !alive {
                                still_alive = false;
                            }
                        }
                    }
                }
                if !still_alive {
                    watcher = None;
                } else {
                    active.drain_pending();
                    active.sync_targets();
                }
            }
        } else {
            tokio::select! {
                _ = shutdown.cancelled() => break,
                _ = tokio::time::sleep(POLICY_WATCH_FALLBACK_POLL) => {}
            }
        }

        let next_stamps = global_policy_stamps(&home);
        if next_stamps == last_stamps {
            continue;
        }
        last_stamps = next_stamps;
        let next_digest = global_policy_fingerprint(&home);
        if next_digest != last_digest {
            last_digest = next_digest;
            if !on_change() {
                break;
            }
        }
    }
}

/// Detect external disk changes to `settings.json` and
/// `project-runtime/memory-format.json` in Rust Core (ADR 140 & ADR 165).
///
/// Event-driven via non-recursive OS watches on `home` and
/// `home/project-runtime` (zero idle timer wakeups, strictly bounded FDs,
/// dynamic mounting of `project-runtime/` when created after startup),
/// degrading to a 2s fallback poll only if OS watcher creation fails.
/// Debounces bursts by 50ms and emits `project.bot.changed` with
/// `memoryPolicyChanged: true` only when file content actually changes.
pub(super) fn spawn_memory_policy_watcher(
    runtime: Arc<ProjectHostRuntime>,
    shutdown: CancellationToken,
) {
    let home =
        std::fs::canonicalize(&runtime.data_home).unwrap_or_else(|_| runtime.data_home.clone());
    let weak = Arc::downgrade(&runtime);
    runtime
        .spawner
        .spawn_send(run_memory_policy_watcher(home, shutdown, move || {
            let Some(rt) = weak.upgrade() else {
                return false;
            };
            let ids = rt.host.profiles().list_workspace_ids();
            if !ids.is_empty() {
                rt.emit_memory_policy_changed(ids);
            }
            true
        }));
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

#[tokio::test]
async fn memory_policy_watcher_tracks_atomic_rename_and_delayed_runtime_marker() {
    let dir = tempfile::tempdir().unwrap();
    let home = std::fs::canonicalize(dir.path()).unwrap();
    let nested = home.join("projects").join("bot-1").join("sub");
    std::fs::create_dir_all(&nested).unwrap();
    std::fs::write(nested.join("notes.txt"), b"initial").unwrap();

    let settings = home.join("settings.json");
    std::fs::write(&settings, br#"{"memory":{"enabled":true}}"#).unwrap();

    // Verify bounded non-recursive watch count before & after dynamic sync.
    {
        let mut probe = MemoryPolicyWatcher::new(&home).expect("OS policy watcher must initialize");
        assert!(probe.watched_count() <= 2);
        probe.sync_targets();
        assert!(probe.watched_count() <= 2);
    }

    let shutdown = CancellationToken::new();
    let (tx, mut rx) = mpsc::unbounded_channel();
    let task = tokio::spawn(run_memory_policy_watcher(
        home.clone(),
        shutdown.clone(),
        move || {
            let _ = tx.send(());
            true
        },
    ));

    // Give the watcher task a brief moment to register initial watches, then verify
    // zero spurious wakeups while idle or when unrelated files change.
    tokio::time::sleep(Duration::from_millis(80)).await;
    assert!(rx.try_recv().is_err(), "idle watcher must not emit");
    std::fs::write(home.join("unrelated.tmp"), b"noise").unwrap();
    std::fs::write(nested.join("notes.txt"), b"updated-noise").unwrap();
    assert!(
        tokio::time::timeout(Duration::from_millis(200), rx.recv())
            .await
            .is_err(),
        "unrelated file writes must not emit memory policy changes"
    );

    // 1) External atomic rename replacing settings.json wakes via event-driven path (< 2s fallback).
    let tmp_settings = home.join("settings.json.tmp");
    std::fs::write(&tmp_settings, br#"{"memory":{"enabled":false}}"#).unwrap();
    std::fs::rename(&tmp_settings, &settings).unwrap();
    tokio::time::timeout(Duration::from_millis(1500), rx.recv())
        .await
        .expect("atomic rename of settings.json must trigger event-driven wakeup")
        .unwrap();

    // 2) In-place overwrite of existing settings.json (e.g. fs.writeFileSync) also wakes.
    std::fs::write(&settings, br#"{"memory":{"enabled":"false"}}"#).unwrap();
    tokio::time::timeout(Duration::from_millis(1500), rx.recv())
        .await
        .expect("in-place overwrite of settings.json must trigger event-driven wakeup")
        .unwrap();

    // 3) Same-content atomic rename must be deduplicated by digest.
    std::fs::write(&tmp_settings, br#"{"memory":{"enabled":"false"}}"#).unwrap();
    std::fs::rename(&tmp_settings, &settings).unwrap();
    assert!(
        tokio::time::timeout(Duration::from_millis(200), rx.recv())
            .await
            .is_err(),
        "identical settings.json content must not emit"
    );

    // 4) Delayed creation of project-runtime/ mounts the directory watch dynamically without
    // emitting prematurely, then creating and removing memory-format.json both wake immediately.
    let runtime_dir = home.join("project-runtime");
    std::fs::create_dir(&runtime_dir).unwrap();
    assert!(
        tokio::time::timeout(Duration::from_millis(250), rx.recv())
            .await
            .is_err(),
        "creating empty project-runtime/ must not emit"
    );

    let marker = runtime_dir.join("memory-format.json");
    std::fs::write(&marker, br#"{"writerFloor":17}"#).unwrap();
    tokio::time::timeout(Duration::from_millis(1500), rx.recv())
        .await
        .expect("delayed project-runtime/memory-format.json creation must trigger wakeup")
        .unwrap();

    std::fs::remove_file(&marker).unwrap();
    tokio::time::timeout(Duration::from_millis(1500), rx.recv())
        .await
        .expect("removing project-runtime/memory-format.json must trigger wakeup")
        .unwrap();

    // Verify bounded watch count remains <= 4 even with project-runtime/ + nested projects/.
    {
        let mut probe = MemoryPolicyWatcher::new(&home).expect("OS policy watcher must initialize");
        assert!(probe.watched_count() <= 4);
        probe.sync_targets();
        assert!(probe.watched_count() <= 4);
    }

    // Verify notify event filter logic used by Linux/Windows watchers.
    let wal = home.join("matter.sqlite-wal");
    assert!(!is_relevant_notify_event(
        &Event::new(EventKind::Modify(notify::event::ModifyKind::Data(
            notify::event::DataChange::Any,
        )))
        .add_path(wal),
        &home,
        &settings,
        &runtime_dir,
        &marker,
    ));
    assert!(!is_relevant_notify_event(
        &Event::new(EventKind::Access(notify::event::AccessKind::Read)).add_path(settings.clone()),
        &home,
        &settings,
        &runtime_dir,
        &marker,
    ));
    assert!(is_relevant_notify_event(
        &Event::new(EventKind::Access(notify::event::AccessKind::Close(
            notify::event::AccessMode::Write,
        )))
        .add_path(settings.clone()),
        &home,
        &settings,
        &runtime_dir,
        &marker,
    ));
    assert!(is_relevant_notify_event(
        &Event::new(EventKind::Create(notify::event::CreateKind::File)).add_path(marker.clone()),
        &home,
        &settings,
        &runtime_dir,
        &marker,
    ));

    shutdown.cancel();
    tokio::time::timeout(Duration::from_secs(2), task)
        .await
        .expect("watcher task must stop promptly on cancellation")
        .unwrap();
}

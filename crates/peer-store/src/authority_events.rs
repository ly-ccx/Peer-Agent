//! Coalesced invalidation hints, never permission facts. A shared OS watcher
//! covers replacement by other hosts. Local commits also signal synchronously
//! so a WAL write never depends on directory notification granularity.
use crate::{HostLeaseRecord, HostLeaseStore, StoreError, lease};
#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
use macos::{Subscription, watch_directories};
#[cfg(not(target_os = "macos"))]
use notify::{EventKind, RecommendedWatcher as Subscription, RecursiveMode, Watcher};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{Arc, LazyLock, Mutex, Weak},
    time::Duration,
};
use tokio::sync::watch;

struct Source {
    changes: watch::Sender<bool>,
    _watcher: Subscription,
}
static SOURCES: LazyLock<Mutex<HashMap<PathBuf, Weak<Source>>>> = LazyLock::new(Default::default);

pub(crate) fn invalidate(directory: &Path) {
    let source = SOURCES
        .lock()
        .unwrap_or_else(|err| err.into_inner())
        .get(directory)
        .and_then(Weak::upgrade);
    if let Some(source) = source {
        source.changes.send_modify(|_| {});
    }
}

pub(crate) fn policy_committed(home: &Path, workspace: &str) {
    let runtime = home.join("project-runtime");
    let directory = runtime.join(workspace);
    invalidate(&directory);
    // A reader may hold an existing WAL across another process's commit.
    // kqueue cannot observe that write on the directory. Create and unlink
    // an anonymous, empty file inside the affected workspace runtime dir (so
    // unrelated bots are never woken up). Fallback to `runtime` only if the
    // workspace dir has not yet been created.
    #[cfg(target_os = "macos")]
    {
        if directory.is_dir() {
            drop(tempfile::tempfile_in(&directory));
        } else if runtime.is_dir() {
            drop(tempfile::tempfile_in(&runtime));
        }
    }
}

fn subscribe(home: &Path, workspace: &str) -> Result<Arc<Source>, StoreError> {
    let runtime = home.join("project-runtime");
    let directory = runtime.join(workspace);
    let mut sources = SOURCES.lock().unwrap_or_else(|err| err.into_inner());
    sources.retain(|_, s| s.strong_count() != 0);
    if let Some(source) = sources.get(&directory).and_then(Weak::upgrade) {
        return Ok(source);
    }
    let (changes, _) = watch::channel(true);
    let profile = home.join("projects").join(workspace);
    let mut paths = Vec::new();
    if directory.is_dir() {
        // Watch only the workspace-scoped runtime dir to avoid cross-bot WAL noise.
        paths.push(directory.as_path());
    } else {
        paths.push(runtime.as_path());
    }
    if profile.is_dir() {
        paths.push(&profile);
    }
    let watcher = watch_directories(&paths, changes.clone())?;
    let source = Arc::new(Source {
        changes,
        _watcher: watcher,
    });
    sources.insert(directory, Arc::downgrade(&source));
    Ok(source)
}

pub struct AuthorityEvents {
    _source: Arc<Source>,
    changes: watch::Receiver<bool>,
    leases: HostLeaseStore,
    workspace: String,
    generation: HostLeaseRecord,
}
impl AuthorityEvents {
    pub fn subscribe(home: &Path, workspace: &str) -> Result<Self, StoreError> {
        if !crate::valid_id(workspace, true) {
            return Err(StoreError::InvalidInput);
        }
        let source = subscribe(home, workspace)?;
        let changes = source.changes.subscribe();
        let leases = HostLeaseStore::new(home);
        let generation = leases
            .inspect(workspace)?
            .ok_or(StoreError::LeaseOwnershipLost)?;
        Ok(Self {
            _source: source,
            changes,
            leases,
            workspace: workspace.into(),
            generation,
        })
    }
    /// Re-read after renewal and at the previous deadline. An event cannot
    /// extend the expiry of an unchanged heartbeat or replace the generation.
    pub fn remaining(&self) -> Result<Duration, StoreError> {
        if !*self.changes.borrow() {
            return Err(StoreError::ReadFailed);
        }
        let current = self
            .leases
            .inspect(&self.workspace)?
            .ok_or(StoreError::LeaseOwnershipLost)?;
        if !lease::same_generation(&current, &self.generation) {
            return Err(StoreError::LeaseOwnershipLost);
        }
        let remaining = lease::millis(&current.heartbeat_at)?
            .saturating_add(crate::HOST_LEASE_STALE_MS)
            .saturating_sub(chrono::Utc::now().timestamp_millis());
        if remaining <= 0 {
            return Err(StoreError::LeaseOwnershipLost);
        }
        Ok(Duration::from_millis(
            remaining.min(crate::HOST_LEASE_STALE_MS) as u64,
        ))
    }
    pub async fn changed(&mut self) -> Result<(), StoreError> {
        self.changes
            .changed()
            .await
            .map_err(|_| StoreError::ReadFailed)
    }
}

#[cfg(not(target_os = "macos"))]
fn watch_directories(paths: &[&Path], tx: watch::Sender<bool>) -> Result<Subscription, StoreError> {
    let mut watcher =
        notify::recommended_watcher(move |event: notify::Result<notify::Event>| match event {
            Ok(e) if matches!(e.kind, EventKind::Access(_)) => {}
            Ok(e)
                if e.need_rescan()
                    || e.paths.is_empty()
                    || e.paths.iter().any(|p| {
                        matches!(
                            p.file_name().and_then(|n| n.to_str()),
                            Some(
                                "profile.json"
                                    | "host.lease"
                                    | "host.yield"
                                    | "bot-access.sqlite"
                                    | "bot-access.sqlite-wal"
                                    | "matters.sqlite"
                                    | "matters.sqlite-wal"
                                    | "project-runtime"
                            )
                        )
                    }) =>
            {
                tx.send_modify(|_| {})
            }
            Ok(_) => {}
            Err(_) => tx.send_modify(|healthy| *healthy = false),
        })
        .map_err(|_| StoreError::ReadFailed)?;
    for path in paths {
        watcher
            .watch(path, RecursiveMode::NonRecursive)
            .map_err(|_| StoreError::ReadFailed)?;
    }
    Ok(watcher)
}

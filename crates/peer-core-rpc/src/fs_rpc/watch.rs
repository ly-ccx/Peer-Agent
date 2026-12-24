use crate::server::RpcPeer;
use notify::{Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher};
use peer_runtime::CancellationToken;
use serde_json::Value;
use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::sync::mpsc;

const DEBOUNCE_WINDOW: Duration = Duration::from_millis(100);
const MAX_WATCHED_DIRS_PER_OWNER: usize = 256;

struct WatchEntry {
    _watcher: RecommendedWatcher,
    stop: CancellationToken,
}

impl Drop for WatchEntry {
    fn drop(&mut self) {
        self.stop.cancel();
    }
}

#[derive(Default)]
struct WatchInner {
    disposed: bool,
    /// Map of `(client_id, sender_key)` -> `requested_dir_path` -> active watch entry.
    owners: HashMap<(u64, String), HashMap<String, WatchEntry>>,
}

#[derive(Default)]
pub(crate) struct DirWatchManager {
    inner: Arc<Mutex<WatchInner>>,
}

impl DirWatchManager {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// Replace the watched directory set for `(client_id, sender_key)`.
    /// Each item in `desired` is `(requested_dir_path, canonical_dir_path)`.
    pub(crate) fn set_watches(
        &self,
        client_id: u64,
        sender_id: Option<Value>,
        desired: Vec<(String, PathBuf)>,
        peer: RpcPeer,
    ) -> Vec<String> {
        let sender_key = sender_id_key(sender_id.as_ref());
        let owner_key = (client_id, sender_key);

        let mut desired_map: HashMap<String, PathBuf> = HashMap::new();
        let mut desired_order: Vec<String> = Vec::new();
        for (requested, canonical) in desired {
            if desired_map.len() >= MAX_WATCHED_DIRS_PER_OWNER {
                break;
            }
            desired_map.entry(requested.clone()).or_insert_with(|| {
                desired_order.push(requested);
                canonical
            });
        }

        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if guard.disposed {
            return Vec::new();
        }

        if desired_map.is_empty() {
            guard.owners.remove(&owner_key);
            return Vec::new();
        }

        let entries = guard.owners.entry(owner_key).or_default();
        entries.retain(|existing_path, _| desired_map.contains_key(existing_path));

        for requested in &desired_order {
            if entries.contains_key(requested) {
                continue;
            }
            let Some(canonical) = desired_map.get(requested) else {
                continue;
            };
            if let Some(entry) = spawn_dir_watch(
                requested.clone(),
                canonical.clone(),
                sender_id.clone(),
                peer.clone(),
            ) {
                entries.insert(requested.clone(), entry);
            }
        }

        let mut watching: Vec<String> = desired_order
            .into_iter()
            .filter(|p| entries.contains_key(p))
            .collect();
        if watching.is_empty() {
            watching.extend(entries.keys().cloned());
        }
        watching
    }

    pub(crate) fn remove_client(&self, client_id: u64) {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        guard.owners.retain(|(cid, _), _| *cid != client_id);
    }

    pub(crate) fn shutdown(&self) {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        guard.disposed = true;
        guard.owners.clear();
    }
}

fn sender_id_key(sender_id: Option<&Value>) -> String {
    match sender_id {
        Some(Value::String(s)) if !s.is_empty() => s.clone(),
        Some(Value::Number(n)) => n.to_string(),
        _ => "default".to_owned(),
    }
}

fn spawn_dir_watch(
    requested_dir: String,
    canonical_dir: PathBuf,
    sender_id: Option<Value>,
    peer: RpcPeer,
) -> Option<WatchEntry> {
    let runtime = tokio::runtime::Handle::try_current().ok()?;
    let (tx, mut rx) = mpsc::unbounded_channel::<()>();
    let stop = CancellationToken::new();
    let task_stop = stop.clone();

    let mut watcher = notify::recommended_watcher(move |event: notify::Result<Event>| {
        if let Ok(ev) = event
            && matches!(ev.kind, EventKind::Access(_))
        {
            return;
        }
        let _ = tx.send(());
    })
    .ok()?;

    if watcher
        .watch(&canonical_dir, RecursiveMode::NonRecursive)
        .is_err()
    {
        return None;
    }

    runtime.spawn(async move {
        let emit = |peer: &RpcPeer, dir: &str, sender: &Option<Value>| {
            let payload = peer_contract::events::DirectoryChanged {
                dir_path: dir.into(),
                sender_id: sender.clone().and_then(crate::server::event_record),
                workspace_id: None,
            };
            let peer = peer.clone();
            async move {
                let _ = peer
                    .emit::<peer_contract::registry::FsDirChanged>(payload)
                    .await;
            }
        };

        loop {
            tokio::select! {
                biased;
                _ = task_stop.cancelled() => break,
                msg = rx.recv() => {
                    if msg.is_none() {
                        break;
                    }
                    // Leading-edge delivery immediately on first burst event.
                    emit(&peer, &requested_dir, &sender_id).await;

                    // Trailing-edge coalescing over a 100ms window to prevent event storms.
                    let mut saw_burst = false;
                    let sleep = tokio::time::sleep(DEBOUNCE_WINDOW);
                    tokio::pin!(sleep);
                    loop {
                        tokio::select! {
                            biased;
                            _ = task_stop.cancelled() => return,
                            _ = &mut sleep => break,
                            more = rx.recv() => {
                                if more.is_none() {
                                    return;
                                }
                                saw_burst = true;
                            }
                        }
                    }
                    if saw_burst && !task_stop.is_cancelled() {
                        emit(&peer, &requested_dir, &sender_id).await;
                    }
                }
            }
        }
    });

    Some(WatchEntry {
        _watcher: watcher,
        stop,
    })
}

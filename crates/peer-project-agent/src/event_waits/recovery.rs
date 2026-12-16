//! A notification only invalidates the in-memory schedule. Durable rows remain
//! authoritative after restart, lost notifications or a change of writer.
use super::*;
use std::{
    collections::{HashMap, HashSet},
    path::PathBuf,
    sync::{Arc, LazyLock, Mutex, Weak},
};
use tokio::sync::broadcast;

#[derive(Clone)]
pub struct Change {
    pub restore: bool,
    pub home: PathBuf,
    pub workspace: String,
    pub revision: Option<(String, u64)>,
    pub wake: bool,
}
static CHANGES: LazyLock<broadcast::Sender<Change>> = LazyLock::new(|| broadcast::channel(256).0);
pub fn ready(home: &Path, ws: &str) {
    let _ = CHANGES.send(Change {
        restore: true,
        home: home.into(),
        workspace: ws.into(),
        revision: None,
        wake: false,
    });
}
pub fn subscribe() -> broadcast::Receiver<Change> {
    CHANGES.subscribe()
}
pub(super) fn changed(home: &Path, ws: &str, receipt: &Value) {
    let w = &receipt["wait"];
    let _ = CHANGES.send(Change {
        restore: false,
        home: home.into(),
        workspace: ws.into(),
        revision: w["matterId"]
            .as_str()
            .zip(receipt["matterRevision"].as_u64())
            .map(|(s, r)| (s.into(), r)),
        wake: w["matterId"].is_null() && matches!(w["status"].as_str(), Some("expired" | "fired")),
    });
}
type Locks = HashMap<(PathBuf, String), Weak<Mutex<()>>>;
/// Close the snapshot-to-insert gap for push sources without holding a DB lock.
pub(super) fn sequence(home: &Path, ws: &str) -> Arc<Mutex<()>> {
    static LOCKS: LazyLock<Mutex<Locks>> = LazyLock::new(Default::default);
    let mut locks = LOCKS.lock().unwrap_or_else(|e| e.into_inner());
    locks.retain(|_, weak| weak.strong_count() > 0);
    let key = (home.to_owned(), ws.to_owned());
    if let Some(lock) = locks.get(&key).and_then(Weak::upgrade) {
        return lock;
    }
    let lock = Arc::new(Mutex::new(()));
    locks.insert(key, Arc::downgrade(&lock));
    lock
}

pub(super) fn process_exit(home: PathBuf, ws: String, generation: String, confirmed: bool) {
    let commit = move || {
        let lock = sequence(&home, &ws);
        let Ok(_guard) = lock.lock() else { return };
        let result = store(&home).write(
            &ws,
            registration(&home, &ws).as_deref(),
            |tx| -> StoreResult<Vec<_>> {
                let mut changes = vec![];
                for w in tx.waits(None, Some("armed"), Some(&generation), 0, -1)? {
                    if w.kind == "process_exit" && tx.can_process(&w) {
                        let end = if confirmed {
                            End::Fire(json!({"reason":"process_exit"}))
                        } else {
                            End::Fail
                        };
                        changes.push(finish(tx, w, end, HostClock.now_ms())?);
                    }
                }
                Ok(changes)
            },
        );
        match result {
            Ok(changes) => publish(&home, &ws, changes),
            Err(_) => ready(&home, &ws),
        }
    };
    if let Ok(handle) = tokio::runtime::Handle::try_current() {
        handle.spawn_blocking(commit);
    } else {
        commit()
    }
}
pub(super) fn publish(home: &Path, ws: &str, changes: Vec<(EventWait, Option<u64>)>) {
    for (w, revision) in changes {
        changed(home, ws, &json!({"wait":w,"matterRevision":revision}));
    }
}

pub fn reconcile(
    home: &Path,
    ws: &str,
    restore: bool,
    clock: &dyn Clock,
) -> StoreResult<Option<i64>> {
    let db = store(home);
    let armed = db.armed(ws, None)?;
    let mut next = None;
    let now = clock.now_ms();
    let mut pending = vec![];
    for wait in armed {
        if wait.deadline_ms.is_some_and(|d| d <= now) {
            complete(home, &wait, End::Deadline, clock)?;
        } else {
            pending.push(wait)
        }
    }
    let mut restored = HashMap::new();
    for wait in pending {
        if restore && wait.kind != "timer_once" {
            let available = if wait.kind == "process_exit" {
                process::live(home, &wait)
            } else {
                *restored
                    .entry(wait.source_id.clone())
                    .or_insert_with(|| webhook::restore(home, &wait))
            };
            if !available {
                complete(home, &wait, End::Fail, clock)?;
                continue;
            }
        }
        if let Some(d) = wait.deadline_ms {
            next = Some(next.map_or(d, |n: i64| n.min(d)))
        }
    }
    Ok(next)
}
fn complete(home: &Path, w: &EventWait, end: End, clock: &dyn Clock) -> StoreResult<()> {
    let ws = &w.bot_id;
    let change = store(home).write(
        ws,
        registration(home, ws).as_deref(),
        |tx| -> StoreResult<_> {
            let actual = tx.wait(&w.wait_id)?;
            if actual.status != "armed" || actual.version != w.version {
                return Ok(None);
            }
            finish(tx, actual, end, clock.now_ms()).map(Some)
        },
    )?;
    if let Some(c) = change {
        publish(home, ws, vec![c]);
    }
    Ok(())
}

fn observed(home: &Path, target: &str, events: &[Value]) -> StoreResult<HashSet<String>> {
    let (seen, _) = peer_store::ConversationStore::new(home)
        .fold_committed(target, HashSet::new, |seen, row, _| {
            // Older external turns also stamped wake IDs on failed attempts.
            let meta = &row["meta"];
            let committed = row["kind"] == "agent_reply"
                || (row["kind"] == "agent_turn"
                    && meta["errorCode"].is_null()
                    && !matches!(
                        meta["diagnosticTiming"]["outcome"].as_str(),
                        Some("error" | "stopped")
                    ));
            if !committed {
                return Ok(());
            }
            for id in meta["wakeEventIds"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
            {
                if events.iter().any(|e| e["eventId"] == id) {
                    seen.insert(id.to_owned());
                }
            }
            Ok(())
        })
        .map_err(|_| Error::Unavailable)?;
    Ok(seen)
}
pub fn dispatch(host: &crate::NativeProjectHost, ws: &str) -> StoreResult<bool> {
    let home = host.data_home();
    let db = store(home);
    let events = db.read(ws, |tx| tx.map_or(Ok(vec![]), MatterRead::bot_wakes))?;
    if events.is_empty() {
        return Ok(false);
    }
    let Some(target) = host
        .profiles()
        .read(ws)
        .filter(|p| p.is_active())
        .and_then(|p| p.agent_conversation_id)
    else {
        return Ok(false);
    };
    let seen = observed(home, &target, &events)?;
    let mut wake = false;
    for event in &events {
        let id = event["eventId"].as_str().ok_or(Error::Invalid)?;
        if !host.holds_lease(ws) {
            return Err(Error::Unavailable);
        }
        let state = if event["targetConversationId"] != target {
            "suppressed"
        } else if seen.contains(id) {
            "settled"
        } else {
            host.inbox()
                .append(ws, std::slice::from_ref(event))
                .map_err(|_| Error::Unavailable)?;
            wake = true;
            "dispatched"
        };
        db.write(ws, registration(home, ws).as_deref(), |tx| {
            tx.mark_bot_wake(id, state)
        })?;
    }
    Ok(wake)
}
pub(crate) fn recheck(
    home: &Path,
    ws: &str,
    target: &str,
    events: &mut Vec<Value>,
) -> Result<(), crate::ProjectError> {
    if !events
        .iter()
        .any(|e| e["botWaitId"].is_string() || e["payload"]["waitId"].is_string())
    {
        return Ok(());
    }
    let mut check = || -> StoreResult<()> {
        // Only the main inbox uses wakeEventIds. A cancelled Matter can have
        // no conversation at all if it was closed before its first wake.
        let seen = if events.iter().any(|e| e["botWaitId"].is_string()) {
            observed(home, target, events)?
        } else {
            HashSet::new()
        };
        store(home).write(
            ws,
            registration(home, ws).as_deref(),
            |tx| -> StoreResult<()> {
                let pending = tx.bot_wakes()?;
                for id in &seen {
                    tx.mark_bot_wake(id, "settled")?;
                }
                events.retain(|e| {
                    if e["botWaitId"].is_string() {
                        return e["targetConversationId"] == target
                            && pending.iter().any(|v| {
                                v["eventId"] == e["eventId"]
                                    && v["payload"] == e["payload"]
                                    && v["targetConversationId"] == target
                            })
                            && !seen.contains(e["eventId"].as_str().unwrap_or_default());
                    }
                    if e["matterOutboxId"].is_number() && e["payload"]["waitId"].is_string() {
                        return false;
                    }
                    true
                });
                Ok(())
            },
        )
    };
    check().map_err(|_| crate::ProjectError::code("WAIT_RECEIPT_UNAVAILABLE"))
}

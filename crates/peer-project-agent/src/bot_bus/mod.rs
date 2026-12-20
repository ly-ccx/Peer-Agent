//! ADR 151 host coordination. Every state-changing admission shares the outbox writer.
use crate::ProjectError;
use peer_protocol::bot_bus as wire;
use peer_store::bot_bus_store::{
    self as store, BotBusStore, BusTransaction, StoredLease, WorkerRegistration,
};
use serde_json::{Value, json};
use std::{
    path::{Path, PathBuf},
    sync::{Arc, Mutex, RwLock},
    time::Instant,
};
use tokio::sync::{Notify, broadcast};
mod control;
mod index;
pub use control::host_control;
pub use index::{ActiveLeaseTable, ActiveRuntimeIndex, BotRuntime};
use index::{ProfileScan, RoutingCache, RoutingSnapshot, worker_snapshot};
mod mail;
mod resource;
pub(crate) mod tools;
pub(crate) use mail::MailRequest;
pub use mail::{BotMailHub, HostBroadcastBus};
pub use resource::{HostResourceLease, worker};
pub(crate) use resource::{declared_tags, validate_tags};
pub type Result<T> = std::result::Result<T, ProjectError>;
impl From<store::BusError> for ProjectError {
    fn from(e: store::BusError) -> Self {
        Self::new(e.code(), e.to_string())
    }
}
pub fn now() -> i64 {
    static BASE: std::sync::LazyLock<(Instant, i64)> =
        std::sync::LazyLock::new(|| (Instant::now(), chrono::Utc::now().timestamp_millis()));
    BASE.1
        .saturating_add(i64::try_from(BASE.0.elapsed().as_millis()).unwrap_or(i64::MAX))
}
fn reject(code: &'static str) -> ProjectError {
    ProjectError::code(code)
}
pub struct BotBus {
    pub store: BotBusStore,
    home: PathBuf,
    index: Mutex<(Arc<ActiveRuntimeIndex>, Option<ProfileScan>)>,
    routing: Mutex<RoutingCache>,
    pub leases: ActiveLeaseTable,
    lease_version: Mutex<Option<(u64, i64)>>,
    pub wake: Arc<Notify>,
    #[cfg(test)]
    last_commit: Arc<Mutex<Option<store::CommitTiming>>>,
    targets: Arc<Mutex<std::collections::HashMap<String, i64>>>,
    changes: broadcast::Sender<store::AuditEvent>,
    instance: tempfile::NamedTempFile,
    window_ms: u16,
    max_hops: u8,
}
impl BotBus {
    pub fn open(home: &Path) -> Result<Self> {
        let mut store = BotBusStore::open(home)?;
        let wake = Arc::new(Notify::new());
        let targets = Arc::new(Mutex::new(std::collections::HashMap::<String, i64>::new()));
        let (changes, _) = broadcast::channel(1024);
        let signal = wake.clone();
        let due = targets.clone();
        let events = changes.clone();
        #[cfg(test)]
        let last_commit = Arc::new(Mutex::new(None));
        #[cfg(test)]
        let observed_commit = last_commit.clone();
        store.on_commit(move |batch, _timing| {
            #[cfg(test)]
            {
                *observed_commit.lock().unwrap() = Some(_timing);
            }
            if !batch.wakes.is_empty() {
                let mut targets = due.lock().unwrap_or_else(|e| e.into_inner());
                for (bot, at) in batch.wakes {
                    targets
                        .entry(bot)
                        .and_modify(|old| *old = (*old).min(at))
                        .or_insert(at);
                }
                signal.notify_one();
            }
            for event in batch.events {
                let _ = events.send(event);
            }
        });
        let instance = tempfile::Builder::new()
            .prefix("bus-host-")
            .tempfile_in(home.join("coordination"))
            .map_err(|_| reject("BUS_STORAGE_UNAVAILABLE"))?;
        fs2::FileExt::lock_exclusive(instance.as_file())
            .map_err(|_| reject("BUS_STORAGE_UNAVAILABLE"))?;
        Ok(Self {
            store,
            home: home.into(),
            index: Mutex::default(),
            routing: Mutex::default(),
            leases: ActiveLeaseTable::default(),
            lease_version: Default::default(),
            wake,
            #[cfg(test)]
            last_commit,
            targets,
            changes,
            instance,
            window_ms: 500,
            max_hops: 3,
        })
    }
    pub fn subscribe(&self) -> broadcast::Receiver<store::AuditEvent> {
        self.changes.subscribe()
    }
    fn committed(&self) {
        self.wake.notify_one();
    }
    pub fn take_wake_targets(&self, at: i64) -> Vec<String> {
        let mut targets = self.targets.lock().unwrap_or_else(|e| e.into_inner());
        let mut ready = Vec::new();
        targets.retain(|bot, due| {
            if *due > at {
                true
            } else {
                ready.push(bot.clone());
                false
            }
        });
        ready
    }
    pub fn turn_finished(&self, bot: &str) {
        self.targets
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(bot.into(), now());
        self.wake.notify_one();
    }
    fn index(
        &self,
    ) -> Result<std::sync::MutexGuard<'_, (Arc<ActiveRuntimeIndex>, Option<ProfileScan>)>> {
        let mut guard = self
            .index
            .lock()
            .map_err(|_| reject("BUS_INDEX_UNAVAILABLE"))?;
        let (index, scan) = &mut *guard;
        let changed = scan.is_none()
            || index.changed()
            || scan
                .as_mut()
                .is_some_and(|scan| index.profiles_changed(scan));
        if changed {
            let mut fresh = ActiveRuntimeIndex::default();
            fresh.refresh(&self.home)?;
            *index = Arc::new(fresh);
            *scan = Some(ProfileScan::new(Instant::now()));
        }
        Ok(guard)
    }
    fn routing(&self, tx: &BusTransaction<'_>) -> store::Result<Arc<RoutingSnapshot>> {
        self.routing
            .lock()
            .map_err(|_| "BUS_INDEX_UNAVAILABLE")?
            .read(tx)
    }
    fn instance_id(&self) -> &str {
        self.instance
            .path()
            .file_name()
            .and_then(|s| s.to_str())
            .expect("ASCII tempfile name")
    }
    fn dead_instance(&self, name: &str) -> bool {
        if name == self.instance_id()
            || !name.starts_with("bus-host-")
            || !name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        {
            return false;
        }
        match std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(self.home.join("coordination").join(name))
        {
            Ok(f) => fs2::FileExt::try_lock_exclusive(&f).is_ok(),
            Err(e) => e.kind() == std::io::ErrorKind::NotFound,
        }
    }
    fn remove_dead_workers(&self, tx: &BusTransaction<'_>) -> store::Result<()> {
        for w in tx.workers()? {
            if self.dead_instance(&w.host) {
                tx.finish_worker(&w.id)?;
            }
        }
        Ok(())
    }
    /// Project only public peer identity and activity. No worker titles, team
    /// metadata, filesystem paths or inbox reads are needed for discovery.
    pub(crate) fn peers(&self, sender: &str, status: Option<&str>) -> Result<Vec<Value>> {
        let catalog = Arc::clone(&self.index()?.0);
        let routing = self.store.transaction(|tx| self.routing(tx))?;
        let mut peers = Vec::new();
        for bot in catalog.bots.values() {
            let id = &bot.sender.bot_id;
            let activity = if routing.workers.get(id).is_empty() {
                "idle"
            } else {
                "busy"
            };
            if id == sender || status.is_some_and(|s| s != activity) {
                continue;
            }
            let global = bot.sender.bot_kind == wire::SenderBotKind::Global;
            let name = &bot.sender.display_name;
            let safe_name = if crate::memory_secret_reason(name).is_some() {
                "Bot".to_owned()
            } else {
                crate::redact_shell_output(name)
            };
            peers.push(json!({
                "botId":id,"name":safe_name,"role":if global{"global"}else{"project"},
                "status":activity,"isGlobal":global,
                "workspaceSummary":if global{"Global Bot"}else{"Local project"}
            }));
        }
        peers.sort_by(|a, b| a["botId"].as_str().cmp(&b["botId"].as_str()));
        Ok(peers)
    }
    pub fn list(&self) -> Result<Value> {
        let catalog = Arc::clone(&self.index()?.0);
        let routing = self.store.transaction(|tx| self.routing(tx))?;
        let at = now();
        let mut bots:Vec<_>=catalog.bots.values().map(|b|json!({"botId":b.sender.bot_id,"displayName":b.sender.display_name,"teamId":b.team,"activeWorkers":worker_snapshot(routing.workers.get(&b.sender.bot_id), at).active_workers})).collect();
        bots.sort_by(|a, b| a["botId"].as_str().cmp(&b["botId"].as_str()));
        Ok(json!({"bots":bots}))
    }
    pub fn set_max_hops(&mut self, max: u8) -> Result<()> {
        wire::validate_hops(0, max).map_err(reject)?;
        self.max_hops = max;
        Ok(())
    }
    fn audit_rejection(&self, issuer: &str, err: store::BusError) -> ProjectError {
        if matches!(err.code(), wire::LOOP | "BUS_RATE_LIMITED") {
            if let Err(audit) = self
                .store
                .transaction(|tx| tx.audit(now(), err.code(), issuer, issuer))
            {
                return audit.into();
            }
            self.committed();
        }
        err.into()
    }
    pub fn set_coalescing_window(&mut self, ms: u16) -> Result<()> {
        if !(250..=1000).contains(&ms) {
            return Err(reject(wire::INVALID));
        }
        self.window_ms = ms;
        Ok(())
    }
}

#[cfg(test)]
mod tests;

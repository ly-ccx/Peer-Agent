//! A process belongs to exactly one lease or one idle slot. The reaper runs
//! only while there is an idle deadline and uses the same close path as RPC.
use super::{CodexAppServerHarness, GenericAcpClientDriver};
use crate::manifest::FrozenRuntimeInstance;
use peer_protocol::runtime_manifest::{
    RuntimePoolReleaseResult, RuntimePoolSlot, RuntimePoolState, RuntimePoolStatus,
};
use std::{
    collections::{BTreeMap, HashMap},
    path::{Path, PathBuf},
    sync::{Arc, LazyLock, Mutex, MutexGuard},
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tokio::{sync::Notify, time::Instant};

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct LaunchKey {
    home: PathBuf,
    instance_id: String,
    manifest_id: String,
    cwd: PathBuf,
    fingerprint: String,
}

impl LaunchKey {
    pub(super) fn new(
        home: &Path,
        instance: &FrozenRuntimeInstance,
        cwd: &Path,
        fingerprint: String,
    ) -> Self {
        let settings = &instance.instance.settings;
        Self {
            home: scope(home),
            instance_id: settings.instance_id.clone(),
            manifest_id: settings.manifest_id.clone(),
            cwd: cwd.to_owned(),
            fingerprint,
        }
    }
}

fn scope(home: &Path) -> PathBuf {
    home.canonicalize().unwrap_or_else(|_| home.to_owned())
}

pub(super) enum Process {
    Acp(Box<GenericAcpClientDriver>),
    Codex(Box<CodexAppServerHarness>),
}

impl Process {
    fn pid(&self) -> u32 {
        match self {
            Self::Acp(driver) => driver.pid(),
            Self::Codex(driver) => driver.pid(),
        }
    }

    async fn stop(mut self) -> Result<(), &'static str> {
        match &mut self {
            Self::Acp(driver) => driver.stop().await,
            Self::Codex(driver) => driver.stop_process().await,
        }
    }
}

struct Idle {
    process: Process,
    since_ms: u64,
    deadline: Instant,
    expires_ms: u64,
}

struct Slot {
    key: LaunchKey,
    revision: u64,
    pid: u32,
    idle: Option<Idle>,
}

/// Default aggregate RSS ceiling for idle external engine slots before LRU eviction (ADR 171 §3).
pub const IDLE_RSS_PRESSURE_LIMIT_BYTES: u64 = 256 * 1024 * 1024;
/// Maximum response window to reclaim idle slots under memory pressure (ADR 171 §3).
#[allow(dead_code)]
pub const IDLE_PRESSURE_WINDOW: Duration = Duration::from_secs(30);
const PRESSURE_CHECK_INTERVAL: Duration = Duration::from_secs(15);

#[derive(Default)]
struct State {
    slots: BTreeMap<uuid::Uuid, Slot>,
    retired_before: HashMap<(PathBuf, String), u64>,
    reaping: bool,
    pressure_active: bool,
}

impl State {
    fn retired(&self, slot: &Slot) -> bool {
        self.retired_before
            .get(&(slot.key.home.clone(), slot.key.instance_id.clone()))
            .is_some_and(|revision| slot.revision < *revision)
    }

    fn remove_idle(&mut self, matches: impl Fn(&Slot, &Idle) -> bool) -> Vec<Process> {
        let ids: Vec<_> = self
            .slots
            .iter()
            .filter_map(|(id, slot)| {
                slot.idle
                    .as_ref()
                    .filter(|idle| matches(slot, idle))
                    .map(|_| *id)
            })
            .collect();
        ids.into_iter()
            .filter_map(|id| self.slots.remove(&id)?.idle.map(|idle| idle.process))
            .collect()
    }
}

#[derive(Default)]
struct Pool {
    state: Mutex<State>,
    changed: Notify,
}

/// Pure LRU eviction selector over strictly `idle` slots.
///
/// `candidates` entries are `(slot_id, idle_since_ms, estimated_rss_bytes)`.
/// Under explicit OS memory pressure, all idle slots are reclaimed; otherwise
/// the oldest idle slots are evicted until aggregate RSS fits within `limit_bytes`.
fn select_idle_lru_evictions(
    candidates: &[(uuid::Uuid, u64, u64)],
    limit_bytes: u64,
    pressure_active: bool,
) -> Vec<uuid::Uuid> {
    if candidates.is_empty() {
        return Vec::new();
    }
    let mut ordered: Vec<(uuid::Uuid, u64, u64)> = candidates.to_vec();
    ordered.sort_by_key(|(id, since_ms, _)| (*since_ms, *id));
    if pressure_active {
        return ordered.into_iter().map(|(id, _, _)| id).collect();
    }
    let mut total: u64 = ordered
        .iter()
        .fold(0u64, |acc, (_, _, rss)| acc.saturating_add(*rss));
    let mut evict = Vec::new();
    for (id, _, rss) in ordered {
        if total <= limit_bytes {
            break;
        }
        evict.push(id);
        total = total.saturating_sub(rss);
    }
    evict
}

fn sample_idle_pid_rss(pids: &[u32]) -> HashMap<u32, u64> {
    let mut map = HashMap::with_capacity(pids.len());
    if pids.is_empty() {
        return map;
    }
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    {
        use sysinfo::{Pid as SystemPid, ProcessRefreshKind, ProcessesToUpdate, System};
        let sys_pids: Vec<SystemPid> = pids.iter().map(|&p| SystemPid::from_u32(p)).collect();
        let mut sys = System::new();
        sys.refresh_processes_specifics(
            ProcessesToUpdate::Some(&sys_pids),
            true,
            ProcessRefreshKind::nothing().with_memory(),
        );
        for &pid in pids {
            if let Some(proc_info) = sys.process(SystemPid::from_u32(pid)) {
                map.insert(pid, proc_info.memory());
            }
        }
    }
    #[cfg(target_os = "linux")]
    {
        for &pid in pids {
            if let Ok(statm) = std::fs::read_to_string(format!("/proc/{pid}/statm"))
                && let Some(pages) = statm
                    .split_ascii_whitespace()
                    .nth(1)
                    .and_then(|s| s.parse::<u64>().ok())
            {
                map.insert(pid, pages.saturating_mul(4096));
            }
        }
    }
    map
}

impl Pool {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|error| error.into_inner())
    }

    fn drain_over_budget(&self, limit_bytes: u64, force_pressure: bool) -> Vec<Process> {
        let idle_snapshot: Vec<(uuid::Uuid, u64, u32)> = {
            let state = self.state();
            state
                .slots
                .iter()
                .filter_map(|(&id, slot)| {
                    slot.idle.as_ref().map(|idle| (id, idle.since_ms, slot.pid))
                })
                .collect()
        };
        if idle_snapshot.is_empty() {
            if force_pressure {
                self.state().pressure_active = false;
            }
            return Vec::new();
        }
        let pids: Vec<u32> = idle_snapshot.iter().map(|(_, _, pid)| *pid).collect();
        let rss_map = if force_pressure {
            HashMap::new()
        } else {
            sample_idle_pid_rss(&pids)
        };
        let candidates: Vec<(uuid::Uuid, u64, u64)> = idle_snapshot
            .into_iter()
            .map(|(id, since_ms, pid)| (id, since_ms, rss_map.get(&pid).copied().unwrap_or(0)))
            .collect();
        let mut state = self.state();
        let pressure = force_pressure || state.pressure_active;
        let evict_ids = select_idle_lru_evictions(&candidates, limit_bytes, pressure);
        state.pressure_active = false;
        let evict_set: std::collections::HashSet<uuid::Uuid> = evict_ids.into_iter().collect();
        // Re-check `slot.idle.is_some()` under lock so a slot that became busy
        // during RSS sampling is NEVER evicted or interrupted.
        let ids_to_remove: Vec<uuid::Uuid> = state
            .slots
            .iter()
            .filter_map(|(id, slot)| (evict_set.contains(id) && slot.idle.is_some()).then_some(*id))
            .collect();
        ids_to_remove
            .into_iter()
            .filter_map(|id| state.slots.remove(&id)?.idle.map(|idle| idle.process))
            .collect()
    }

    async fn reap(self: Arc<Self>) {
        loop {
            let (next, mut expired, has_remaining_idle, pressure_active) = {
                let mut state = self.state();
                let now = Instant::now();
                let expired = state.remove_idle(|_, idle| idle.deadline <= now);
                let next = state
                    .slots
                    .values()
                    .filter_map(|slot| Some(slot.idle.as_ref()?.deadline))
                    .min();
                let pressure_active = state.pressure_active;
                if next.is_none() {
                    state.reaping = false;
                    state.pressure_active = false;
                }
                (next, expired, next.is_some(), pressure_active)
            };
            if has_remaining_idle {
                let evicted =
                    self.drain_over_budget(IDLE_RSS_PRESSURE_LIMIT_BYTES, pressure_active);
                expired.extend(evicted);
            }
            let _ = stop_all(expired).await;
            let wake_at = {
                let mut state = self.state();
                let next_deadline = state
                    .slots
                    .values()
                    .filter_map(|slot| Some(slot.idle.as_ref()?.deadline))
                    .min();
                if next_deadline.is_none() {
                    state.reaping = false;
                    return;
                }
                next_deadline.map(|d| d.min(Instant::now() + PRESSURE_CHECK_INTERVAL))
            };
            let Some(wake) = wake_at.or(next) else {
                return;
            };
            tokio::select! {
                _ = tokio::time::sleep_until(wake) => {}
                _ = self.changed.notified() => {}
            }
        }
    }
}

async fn stop_all(processes: Vec<Process>) -> Result<usize, &'static str> {
    let count = processes.len();
    let mut set = tokio::task::JoinSet::new();
    for process in processes {
        set.spawn(process.stop());
    }
    let mut failed = false;
    while let Some(result) = set.join_next().await {
        failed |= !matches!(result, Ok(Ok(())));
    }
    if failed {
        Err("runtime_stop_unconfirmed")
    } else {
        Ok(count)
    }
}

/// The daemon and stdio host share the same pool. Data roots partition
/// independent hosts within one process, including isolated test hosts.
#[derive(Clone, Default)]
pub struct RuntimePool(Arc<Pool>);

impl RuntimePool {
    pub fn global() -> &'static Self {
        static POOL: LazyLock<RuntimePool> = LazyLock::new(RuntimePool::default);
        &POOL
    }

    pub(super) async fn acquire<E>(
        &self,
        key: LaunchKey,
        revision: u64,
        ttl: Duration,
        connect: impl AsyncFnOnce() -> Result<Process, E>,
    ) -> Result<Lease, E> {
        self.acquire_with_reuse(key, revision, ttl, true, connect)
            .await
    }

    pub(super) async fn acquire_with_reuse<E>(
        &self,
        key: LaunchKey,
        revision: u64,
        ttl: Duration,
        reuse: bool,
        connect: impl AsyncFnOnce() -> Result<Process, E>,
    ) -> Result<Lease, E> {
        let hit = if !reuse {
            None
        } else {
            let mut state = self.0.state();
            let now = Instant::now();
            let id = state.slots.iter().find_map(|(id, slot)| {
                (slot.key == key
                    && !state.retired(slot)
                    && slot.idle.as_ref().is_some_and(|idle| idle.deadline > now))
                .then_some(*id)
            });
            id.and_then(|id| Some((id, state.slots.get_mut(&id)?.idle.take()?.process)))
        };
        let (id, process) = if let Some(hit) = hit {
            self.0.changed.notify_one();
            hit
        } else {
            let process = connect().await?;
            let id = uuid::Uuid::new_v4();
            self.0.state().slots.insert(
                id,
                Slot {
                    key,
                    revision,
                    pid: process.pid(),
                    idle: None,
                },
            );
            (id, process)
        };
        Ok(Lease {
            pool: Arc::clone(&self.0),
            id,
            process: Some(process),
            ttl,
        })
    }

    /// Committed configuration changes retire old leases without interrupting
    /// their turns. Monotonic revisions also cover a connection still starting.
    pub async fn retire(&self, home: &Path, instance: String, revision: u64) {
        let home = scope(home);
        let idle = {
            let mut state = self.0.state();
            let previous = state
                .retired_before
                .entry((home.clone(), instance.clone()))
                .or_default();
            *previous = (*previous).max(revision);
            state.remove_idle(|slot, _| {
                slot.key.home == home
                    && slot.key.instance_id == instance
                    && slot.revision < revision
            })
        };
        self.0.changed.notify_one();
        let _ = stop_all(idle).await;
    }

    pub fn status(&self, home: &Path) -> RuntimePoolStatus {
        let home = scope(home);
        let slots = self
            .0
            .state()
            .slots
            .values()
            .filter(|slot| slot.key.home == home)
            .map(|slot| {
                let idle = slot.idle.as_ref();
                let active_turns = u8::from(idle.is_none());
                RuntimePoolSlot {
                    instance_id: slot.key.instance_id.clone(),
                    manifest_id: slot.key.manifest_id.clone(),
                    pid: slot.pid,
                    state: if idle.is_some() {
                        RuntimePoolState::Idle
                    } else {
                        RuntimePoolState::Busy
                    },
                    idle_since_ms: idle.map(|idle| idle.since_ms),
                    expires_at_ms: idle.map(|idle| idle.expires_ms),
                    active_turns,
                }
            })
            .collect();
        RuntimePoolStatus { slots }
    }

    /// Signals an OS low-memory event so idle external engines are reclaimed
    /// in LRU order without ever interrupting busy or approval-waiting slots.
    pub fn notify_memory_pressure(&self) {
        {
            let mut state = self.0.state();
            if state.slots.values().any(|s| s.idle.is_some()) {
                state.pressure_active = true;
            }
        }
        self.0.changed.notify_one();
    }

    /// Evaluates aggregate idle RSS against `IDLE_RSS_PRESSURE_LIMIT_BYTES`
    /// and gracefully stops evicted strictly-idle processes in LRU order.
    pub async fn check_idle_memory_pressure(&self) -> Result<usize, &'static str> {
        let evicted = self
            .0
            .drain_over_budget(IDLE_RSS_PRESSURE_LIMIT_BYTES, false);
        if evicted.is_empty() {
            return Ok(0);
        }
        stop_all(evicted).await
    }

    pub async fn release(
        &self,
        home: &Path,
        instance: Option<&str>,
    ) -> Result<RuntimePoolReleaseResult, &'static str> {
        let home = scope(home);
        let (busy, idle) = {
            let mut state = self.0.state();
            let matches = |slot: &Slot| {
                slot.key.home == home && instance.is_none_or(|id| id == slot.key.instance_id)
            };
            let busy = state
                .slots
                .values()
                .filter(|slot| matches(slot) && slot.idle.is_none())
                .count();
            (busy, state.remove_idle(|slot, _| matches(slot)))
        };
        self.0.changed.notify_one();
        Ok(RuntimePoolReleaseResult {
            released_count: stop_all(idle).await?,
            skipped_busy_count: busy,
        })
    }
}

fn millis(duration: Duration) -> u64 {
    duration.as_millis().try_into().unwrap_or(u64::MAX)
}

pub(super) struct Lease {
    pool: Arc<Pool>,
    id: uuid::Uuid,
    process: Option<Process>,
    ttl: Duration,
}

impl Lease {
    pub(super) fn process(&mut self) -> &mut Process {
        self.process.as_mut().expect("live runtime lease")
    }

    pub(super) async fn finish(mut self, reusable: bool) -> Result<(), &'static str> {
        let process = self.process.take().expect("live runtime lease");
        let process = {
            let mut state = self.pool.state();
            let slot = state.slots.get(&self.id).expect("registered runtime lease");
            if reusable && !state.retired(slot) {
                let since_ms = millis(
                    SystemTime::now()
                        .duration_since(UNIX_EPOCH)
                        .unwrap_or_default(),
                );
                state
                    .slots
                    .get_mut(&self.id)
                    .expect("registered runtime lease")
                    .idle = Some(Idle {
                    process,
                    since_ms,
                    deadline: Instant::now() + self.ttl,
                    expires_ms: since_ms.saturating_add(millis(self.ttl)),
                });
                if !state.reaping {
                    state.reaping = true;
                    tokio::spawn(Arc::clone(&self.pool).reap());
                }
                None
            } else {
                state.slots.remove(&self.id);
                Some(process)
            }
        };
        self.pool.changed.notify_one();
        if let Some(process) = process {
            process.stop().await?;
        }
        Ok(())
    }
}

impl Drop for Lease {
    fn drop(&mut self) {
        if let Some(process) = self.process.take() {
            self.pool.state().slots.remove(&self.id);
            if let Ok(handle) = tokio::runtime::Handle::try_current() {
                handle.spawn(process.stop());
            }
        }
    }
}

/// A parked Codex connection retains only transport state. Each lease still
/// verifies a thread's model, workspace, sandbox and approval contract.
pub struct CodexLease(Lease);

impl CodexLease {
    pub async fn acquire(
        home: &Path,
        cwd: &Path,
        instance: &FrozenRuntimeInstance,
        binding: &peer_protocol::runtime_harness::RuntimeBinding,
        access: peer_protocol::LocalAccessLevel,
    ) -> Result<Self, super::RuntimeDenied> {
        use super::instance::{launch_fingerprint, resolve_instance};
        let denied = |code| super::RuntimeDenied {
            code,
            kind: instance.kind(),
            role: super::HarnessRole::Direct,
            version: None,
            blockers: vec![],
        };
        let resolution_denied = |code| denied(code).with_probe_failure(Some(code), false);
        let launch = resolve_instance(instance)
            .await
            .map_err(resolution_denied)?;
        let variant = serde_json::json!([
            access,
            binding.model,
            binding.effort,
            binding.fast_mode.unwrap_or_default(),
            super::launch_resources::managed_launch_id()
        ]);
        let fingerprint =
            launch_fingerprint(instance, &launch, variant.clone()).map_err(resolution_denied)?;
        let key = LaunchKey::new(home, instance, cwd, fingerprint.clone());
        let ttl =
            Duration::from_secs(u64::from(instance.instance.settings.idle_release_minutes) * 60);
        let lease = RuntimePool::global()
            .acquire(key, instance.revision, ttl, async move || {
                let (admission, catalog_timeout) = super::process::observe_catalog_timeout(
                    Box::pin(super::admit_codex_instance(instance, binding)),
                )
                .await;
                let admitted =
                    admission.map_err(|error| error.with_configured_diagnostic(catalog_timeout))?;
                if launch_fingerprint(instance, &admitted.0, variant).map_err(resolution_denied)?
                    != fingerprint
                {
                    return Err(resolution_denied("runtime_launch_changed"));
                }
                let driver =
                    CodexAppServerHarness::connect_production(cwd, access, binding, admitted)
                        .await
                        .map_err(denied)?;
                Ok(Process::Codex(Box::new(driver)))
            })
            .await?;
        Ok(Self(lease))
    }

    pub fn driver(&mut self) -> &mut CodexAppServerHarness {
        match self.0.process() {
            Process::Codex(driver) => driver,
            _ => unreachable!("Codex pool key returned another transport"),
        }
    }

    pub async fn finish(mut self, reusable: bool) -> Result<(), &'static str> {
        let reusable = reusable
            && super::launch_resources::managed_launch_id().is_none()
            && self.driver().reset_for_reuse();
        self.0.finish(reusable).await
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use peer_protocol::runtime_manifest::RuntimePoolState::{Busy, Idle};

    fn key(home: &Path, fingerprint: &str) -> LaunchKey {
        LaunchKey {
            home: home.into(),
            cwd: home.into(),
            instance_id: "fixture".into(),
            manifest_id: "opencode".into(),
            fingerprint: fingerprint.into(),
        }
    }

    async fn spawn(home: &Path) -> Result<Process, &'static str> {
        Ok(Process::Acp(Box::new(
            super::super::acp::tests::connect(home).await,
        )))
    }

    #[tokio::test]
    async fn cold_lease_preserves_observed_diagnostics_and_does_not_park_failures() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().canonicalize().unwrap();
        let pool = RuntimePool::default();
        let ttl = Duration::from_secs(60);
        for (code, stage) in [
            ("runtime_stop_unconfirmed", "version_cleanup"),
            ("runtime_probe_timeout", "version"),
            ("runtime_spawn_failed", "version"),
        ] {
            let error = super::super::RuntimeDenied {
                code,
                role: super::super::HarnessRole::Direct,
                kind: peer_protocol::runtime_harness::RuntimeKind::Codex,
                version: None,
                blockers: vec![peer_protocol::runtime_harness::RuntimeAdmissionDiagnostic {
                    code: "runtime_cancel_unavailable".into(),
                    missing_capability: "cancel".into(),
                    reason: "Cancellation must be supported.".into(),
                }],
            }
            .with_configured_diagnostic(false);
            let denied = pool
                .acquire(key(&home, "cold"), 1, ttl, async move || Err(error))
                .await
                .err()
                .expect("cold admission failure");
            assert_eq!(denied.code, code);
            assert_eq!(denied.blockers[0].missing_capability, "cancel");
            let diagnostic = denied.diagnostic().unwrap();
            assert_eq!(
                (diagnostic.stage, diagnostic.diagnostic_code),
                (stage, code)
            );
            assert!(pool.status(&home).slots.is_empty());
        }
        let recovered = pool
            .acquire(key(&home, "cold"), 1, ttl, async || spawn(&home).await)
            .await
            .unwrap();
        recovered.finish(false).await.unwrap();
    }

    #[tokio::test]
    async fn leases_reuse_isolate_retire_and_release_only_idle() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().canonicalize().unwrap();
        let pool = RuntimePool::default();
        let ttl = Duration::from_secs(60);
        let old = pool
            .acquire(key(&home, "old"), 1, ttl, async || spawn(&home).await)
            .await
            .unwrap();
        assert!(!pool.0.state().reaping);
        let old_pid = pool.status(&home).slots[0].pid;
        old.finish(true).await.unwrap();
        let mut old = pool
            .acquire(
                key(&home, "old"),
                1,
                ttl,
                async || -> Result<Process, &'static str> { panic!("expected warm lease") },
            )
            .await
            .unwrap();
        assert_eq!(old.process().pid(), old_pid);
        pool.retire(&home, "fixture".into(), 2).await;
        let mut new = pool
            .acquire(key(&home, "new"), 2, ttl, async || spawn(&home).await)
            .await
            .unwrap();
        let new_pid = new.process().pid();
        assert_ne!(new_pid, old_pid);
        assert!(
            pool.status(&home)
                .slots
                .iter()
                .all(|slot| slot.state == Busy)
        );
        new.finish(true).await.unwrap();
        assert!(
            pool.status(&home)
                .slots
                .iter()
                .any(|slot| slot.state == Idle)
        );
        let receipt = pool.release(&home, Some("fixture")).await.unwrap();
        assert_eq!((receipt.released_count, receipt.skipped_busy_count), (1, 1));
        assert!(crate::recorder::group_absent(new_pid));
        assert!(!crate::recorder::group_absent(old_pid));
        old.finish(true).await.unwrap();
        assert!(pool.status(&home).slots.is_empty());
        assert!(crate::recorder::group_absent(old_pid));
    }

    #[tokio::test]
    async fn single_idle_deadline_reaps_process_then_stops_reaper() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().canonicalize().unwrap();
        let pool = RuntimePool::default();
        assert!(!pool.0.state().reaping);
        let mut lease = pool
            .acquire(
                key(&home, "deadline"),
                1,
                Duration::from_millis(50),
                async || spawn(&home).await,
            )
            .await
            .unwrap();
        let pid = lease.process().pid();
        lease.finish(true).await.unwrap();
        tokio::time::timeout(Duration::from_secs(2), async {
            while !crate::recorder::group_absent(pid) {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        assert!(pool.status(&home).slots.is_empty());
        assert!(!pool.0.state().reaping);
    }

    #[test]
    fn select_idle_lru_evictions_respects_budget_and_pressure() {
        let a = uuid::Uuid::from_u128(1);
        let b = uuid::Uuid::from_u128(2);
        let c = uuid::Uuid::from_u128(3);
        let mib = 1024 * 1024;
        let candidates = vec![
            (b, 200, 150 * mib),
            (a, 100, 150 * mib),
            (c, 300, 100 * mib),
        ];

        // Under budget and no pressure: evict nothing.
        assert!(select_idle_lru_evictions(&candidates, 512 * mib, false).is_empty());

        // Over 256 MiB budget (400 MiB total): evict oldest `a` (150 MiB) -> 250 MiB left.
        let evicted = select_idle_lru_evictions(&candidates, IDLE_RSS_PRESSURE_LIMIT_BYTES, false);
        assert_eq!(evicted, vec![a]);

        // Under OS memory pressure: evict all idle slots in LRU order.
        let all = select_idle_lru_evictions(&candidates, IDLE_RSS_PRESSURE_LIMIT_BYTES, true);
        assert_eq!(all, vec![a, b, c]);
    }

    #[tokio::test]
    async fn memory_pressure_evicts_idle_without_touching_busy_slot() {
        assert_eq!(peer_protocol::runtime_manifest::IDLE_RELEASE_MINUTES, 5);
        assert_eq!(IDLE_PRESSURE_WINDOW, Duration::from_secs(30));
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().canonicalize().unwrap();
        let pool = RuntimePool::default();
        let mut busy = pool
            .acquire(
                key(&home, "busy"),
                1,
                Duration::from_secs(300),
                async || spawn(&home).await,
            )
            .await
            .unwrap();
        let mut idle = pool
            .acquire(
                key(&home, "idle"),
                1,
                Duration::from_secs(300),
                async || spawn(&home).await,
            )
            .await
            .unwrap();
        let busy_pid = busy.process().pid();
        let idle_pid = idle.process().pid();
        idle.finish(true).await.unwrap();

        pool.notify_memory_pressure();
        tokio::time::timeout(Duration::from_secs(2), async {
            while !crate::recorder::group_absent(idle_pid) {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();

        let status = pool.status(&home);
        assert_eq!(status.slots.len(), 1);
        assert_eq!(status.slots[0].pid, busy_pid);
        assert_eq!(status.slots[0].state, Busy);
        assert!(!crate::recorder::group_absent(busy_pid));
        busy.finish(false).await.unwrap();
        assert!(crate::recorder::group_absent(busy_pid));
    }
}

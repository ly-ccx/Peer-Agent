//! Reuse only connections, prepared statements and byte-verified profile parses.
//! The profile brackets the SQLite snapshot. A changed source cannot authorize.
use super::*;
use crate::sqlite_file::{
    database_identity, main_file_stamp,
    read_pool::{Failure, Pool, Slot, remaining},
};
use std::{
    collections::{HashMap, VecDeque},
    sync::{Arc, Condvar, LazyLock, Mutex},
    time::Instant,
};

type Key = (u64, u64);
const MAX_POLICY_ROOTS: usize = 64;
const POLICY_POOL_SLOTS: usize = 4;

struct Reader {
    db: Connection,
    id: Key,
    home_root_id: Key,
    home_is_symlink: bool,
    stamp: (u64, u128),
    schema: Option<i64>,
    profiles: HashMap<String, ProfileSource>,
    #[cfg(test)]
    drop_hook: Option<Box<dyn FnOnce() + Send>>,
}

#[cfg(test)]
impl Drop for Reader {
    fn drop(&mut self) {
        if let Some(hook) = self.drop_hook.take() {
            hook();
        }
    }
}

type Readers = Arc<Pool<Reader>>;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Phase {
    Reserving,
    Active(Key),
    Retiring(Option<Key>),
}

#[derive(Default)]
struct TokenSet {
    inline: [u64; 8],
    inline_len: usize,
    overflow: Vec<u64>,
}

impl TokenSet {
    fn is_empty(&self) -> bool {
        self.inline_len == 0 && self.overflow.is_empty()
    }

    fn insert(&mut self, id: u64) {
        debug_assert!(
            !self.inline[..self.inline_len].contains(&id) && !self.overflow.contains(&id)
        );
        if self.inline_len < self.inline.len() {
            self.inline[self.inline_len] = id;
            self.inline_len += 1;
        } else {
            self.overflow.push(id);
        }
    }

    fn remove(&mut self, id: u64) -> bool {
        let removed =
            if let Some(pos) = self.inline[..self.inline_len].iter().position(|&x| x == id) {
                self.inline_len -= 1;
                self.inline[pos] = self.inline[self.inline_len];
                if let Some(moved) = self.overflow.pop() {
                    self.inline[self.inline_len] = moved;
                    self.inline_len += 1;
                }
                true
            } else if let Some(pos) = self.overflow.iter().position(|&x| x == id) {
                self.overflow.swap_remove(pos);
                true
            } else {
                false
            };
        if removed && self.overflow.is_empty() && self.overflow.capacity() > 16 {
            self.overflow.shrink_to_fit();
        }
        removed
    }
}

struct Entry {
    logical: PathBuf,
    pool: Readers,
    phase: Phase,
    reserved_physical: Option<Key>,
    pending_routes: TokenSet,
    active_callers: TokenSet,
    active_workers: TokenSet,
    long_lived_holders: TokenSet,
    checking_receipt: Arc<AtomicBool>,
    last_used: u64,
    replaced: bool,
}

impl Entry {
    fn physical_key(&self) -> Option<Key> {
        match self.phase {
            Phase::Reserving => self.reserved_physical,
            Phase::Active(k) => Some(k),
            Phase::Retiring(k) => k,
        }
    }

    fn has_no_owners(&self) -> bool {
        self.pending_routes.is_empty()
            && self.active_callers.is_empty()
            && self.long_lived_holders.is_empty()
    }

    fn is_evictable_idle(&self) -> bool {
        !matches!(self.phase, Phase::Retiring(_))
            && self.has_no_owners()
            && self.active_workers.is_empty()
            && self.pool.is_idle()
    }
}

struct PolicyPoolRegistry {
    next_id: u64,
    next_token_id: u64,
    clock: u64,
    entries: HashMap<u64, Entry>,
    by_logical: HashMap<PathBuf, u64>,
    by_physical: HashMap<Key, u64>,
    recent_replaced: VecDeque<u64>,
}

struct PolicyRegistry {
    state: Mutex<PolicyPoolRegistry>,
    reaped: Condvar,
}

static READERS: LazyLock<PolicyRegistry> = LazyLock::new(|| PolicyRegistry {
    state: Mutex::new(PolicyPoolRegistry {
        next_id: 1,
        next_token_id: 1,
        clock: 0,
        entries: HashMap::new(),
        by_logical: HashMap::new(),
        by_physical: HashMap::new(),
        recent_replaced: VecDeque::with_capacity(16),
    }),
    reaped: Condvar::new(),
});

enum BindOutcome {
    BoundActive,
    BoundReserving,
    SourceMismatch(Key),
    AliasConflict,
    Busy,
}

enum PromoteOutcome {
    Promoted,
    Replaced,
    Busy,
}

enum EnterError {
    Busy,
    Replaced,
}

/// Linear non-cloneable route ticket; consumed by value on attempt entry or
/// returned exactly once on drop.
#[must_use]
struct PolicyRoute {
    state: Option<(u64, u64, Readers)>,
}

impl PolicyRoute {
    fn enter_attempt(
        mut self,
        deadline: Instant,
    ) -> Result<(u64, Readers, PolicyCallerToken, PolicyWorkerToken), EnterError> {
        let (pool_id, route_id, pool) = self.state.take().expect("policy route consumed once");
        let (caller, worker) = READERS.enter_attempt(pool_id, route_id, deadline)?;
        Ok((pool_id, pool, caller, worker))
    }
}

impl Drop for PolicyRoute {
    fn drop(&mut self) {
        if let Some((pool_id, route_id, _pool)) = self.state.take() {
            READERS.return_route(pool_id, route_id);
        }
    }
}

/// Linear non-cloneable caller attempt token; consumed by value at commit or
/// returned exactly once on drop.
#[must_use]
struct PolicyCallerToken {
    state: Option<(u64, u64)>,
}

impl PolicyCallerToken {
    fn tracked(pool_id: u64, token_id: u64) -> Self {
        Self {
            state: Some((pool_id, token_id)),
        }
    }
}

impl Drop for PolicyCallerToken {
    fn drop(&mut self) {
        if let Some((pool_id, token_id)) = self.state.take() {
            READERS.return_caller(pool_id, token_id);
        }
    }
}

/// Linear non-cloneable worker job token; protects Active entries from LRU
/// eviction while a worker job is in flight using explicit token ownership.
struct PolicyWorkerToken {
    state: Option<(u64, u64)>,
}

impl PolicyWorkerToken {
    fn tracked(pool_id: u64, token_id: u64) -> Self {
        Self {
            state: Some((pool_id, token_id)),
        }
    }
}

impl Drop for PolicyWorkerToken {
    fn drop(&mut self) {
        if let Some((pool_id, token_id)) = self.state.take() {
            READERS.return_worker(pool_id, token_id);
        }
    }
}

struct PolicyHolderToken {
    state: Option<(u64, u64)>,
}

impl Drop for PolicyHolderToken {
    fn drop(&mut self) {
        if let Some((pool_id, token_id)) = self.state.take() {
            READERS.return_holder(pool_id, token_id);
        }
    }
}

enum ObserveError {
    Store(StoreError),
    AliasConflict,
    ReplacedSamePath,
}

impl From<StoreError> for ObserveError {
    fn from(err: StoreError) -> Self {
        Self::Store(err)
    }
}

impl PolicyRegistry {
    fn alloc_token(reg: &mut PolicyPoolRegistry) -> u64 {
        let id = reg.next_token_id;
        reg.next_token_id = reg.next_token_id.wrapping_add(1);
        if reg.next_token_id == 0 {
            reg.next_token_id = 1;
        }
        id
    }

    fn retire_if_unowned_locked(reg: &mut PolicyPoolRegistry, id: u64) -> Option<Readers> {
        let entry = reg.entries.get_mut(&id)?;
        if !entry.has_no_owners() {
            return None;
        }
        match entry.phase {
            Phase::Reserving => {
                let phys = entry.reserved_physical.take();
                let logical = entry.logical.clone();
                let pool = entry.pool.clone();
                entry.phase = Phase::Retiring(phys);
                if reg.by_logical.get(&logical) == Some(&id) {
                    reg.by_logical.remove(&logical);
                }
                Some(pool)
            }
            Phase::Retiring(_) => Some(entry.pool.clone()),
            Phase::Active(_) => None,
        }
    }

    fn mark_reaped(&self, id: u64) {
        let removed = {
            let mut reg = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(entry) = reg.entries.remove(&id) {
                if reg.by_logical.get(&entry.logical) == Some(&id) {
                    reg.by_logical.remove(&entry.logical);
                }
                if let Some(k) = entry.physical_key()
                    && reg.by_physical.get(&k) == Some(&id)
                {
                    reg.by_physical.remove(&k);
                }
                Some(entry)
            } else {
                None
            }
        };
        if removed.is_some() {
            self.reaped.notify_all();
        }
        drop(removed);
    }

    fn enter_attempt(
        &self,
        id: u64,
        route_id: u64,
        deadline: Instant,
    ) -> Result<(PolicyCallerToken, PolicyWorkerToken), EnterError> {
        #[cfg(test)]
        {
            let hook = BEFORE_ENTER_ATTEMPT_LOCK_HOOK
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone();
            if let Some(f) = hook {
                f(id, deadline);
            }
        }
        let outcome = {
            let mut reg = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let Some(entry) = reg.entries.get_mut(&id) else {
                let err = if reg.recent_replaced.contains(&id) {
                    EnterError::Replaced
                } else {
                    EnterError::Busy
                };
                return Err(err);
            };
            let removed = entry.pending_routes.remove(route_id);
            debug_assert!(removed);
            if remaining(deadline, Instant::now()).is_none() {
                let to_close = Self::retire_if_unowned_locked(&mut reg, id);
                Err((EnterError::Busy, to_close))
            } else if matches!(entry.phase, Phase::Retiring(_)) {
                let err = if entry.replaced {
                    EnterError::Replaced
                } else {
                    EnterError::Busy
                };
                let to_close = Self::retire_if_unowned_locked(&mut reg, id);
                Err((err, to_close))
            } else {
                let caller_id = Self::alloc_token(&mut reg);
                let worker_id = Self::alloc_token(&mut reg);
                let entry = reg.entries.get_mut(&id).expect("entry checked above");
                entry.active_callers.insert(caller_id);
                entry.active_workers.insert(worker_id);
                Ok((
                    PolicyCallerToken::tracked(id, caller_id),
                    PolicyWorkerToken::tracked(id, worker_id),
                ))
            }
        };
        match outcome {
            Ok(tokens) => Ok(tokens),
            Err((err, to_close)) => {
                if let Some(pool) = to_close {
                    pool.close();
                    drop(pool);
                }
                Err(err)
            }
        }
    }

    fn return_route(&self, id: u64, route_id: u64) {
        let to_close = {
            let mut reg = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let Some(entry) = reg.entries.get_mut(&id) else {
                return;
            };
            let removed = entry.pending_routes.remove(route_id);
            debug_assert!(removed);
            Self::retire_if_unowned_locked(&mut reg, id)
        };
        if let Some(pool) = to_close {
            pool.close();
            drop(pool);
        }
    }

    fn return_caller(&self, id: u64, caller_id: u64) {
        let to_close = {
            let mut reg = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let Some(entry) = reg.entries.get_mut(&id) else {
                return;
            };
            let removed = entry.active_callers.remove(caller_id);
            debug_assert!(removed);
            Self::retire_if_unowned_locked(&mut reg, id)
        };
        if let Some(pool) = to_close {
            pool.close();
            drop(pool);
        }
    }

    fn return_worker(&self, id: u64, worker_id: u64) {
        let mut reg = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(entry) = reg.entries.get_mut(&id) {
            let removed = entry.active_workers.remove(worker_id);
            debug_assert!(removed);
        }
    }

    fn return_holder(&self, id: u64, holder_id: u64) {
        let to_close = {
            let mut reg = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let Some(entry) = reg.entries.get_mut(&id) else {
                return;
            };
            let removed = entry.long_lived_holders.remove(holder_id);
            debug_assert!(removed);
            Self::retire_if_unowned_locked(&mut reg, id)
        };
        if let Some(pool) = to_close {
            pool.close();
            drop(pool);
        }
    }

    fn close_if_retiring(&self, id: u64) {
        let to_close = {
            let reg = self.state.lock().unwrap_or_else(|e| e.into_inner());
            reg.entries
                .get(&id)
                .filter(|e| matches!(e.phase, Phase::Retiring(_)))
                .map(|e| e.pool.clone())
        };
        if let Some(pool) = to_close {
            pool.close();
            drop(pool);
        }
    }

    #[cfg(test)]
    fn run_after_promote_pool_check_hook(phys: Key, deadline: Instant) {
        let hook = AFTER_PROMOTE_POOL_CHECK_HOOK
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        if let Some(f) = hook {
            f(phys, deadline);
        }
    }

    fn commit_attempt(
        &self,
        mut caller: PolicyCallerToken,
        phys: Key,
        deadline: Instant,
    ) -> PromoteOutcome {
        let Some((pool_id, caller_id)) = caller.state.take() else {
            return PromoteOutcome::Busy;
        };
        let (outcome, to_close) = {
            let mut reg = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let Some(entry) = reg.entries.get_mut(&pool_id) else {
                return if reg.recent_replaced.contains(&pool_id) {
                    PromoteOutcome::Replaced
                } else {
                    PromoteOutcome::Busy
                };
            };
            let removed = entry.active_callers.remove(caller_id);
            debug_assert!(removed);
            let outcome = if remaining(deadline, Instant::now()).is_none() {
                PromoteOutcome::Busy
            } else {
                match entry.phase {
                    Phase::Active(k) if k == phys => {
                        if entry.pool.check().is_err() {
                            PromoteOutcome::Busy
                        } else {
                            #[cfg(test)]
                            Self::run_after_promote_pool_check_hook(phys, deadline);
                            match remaining(deadline, Instant::now()) {
                                None => PromoteOutcome::Busy,
                                Some(_) => PromoteOutcome::Promoted,
                            }
                        }
                    }
                    Phase::Reserving if entry.reserved_physical == Some(phys) => {
                        if entry.pool.check().is_err() {
                            PromoteOutcome::Busy
                        } else {
                            #[cfg(test)]
                            Self::run_after_promote_pool_check_hook(phys, deadline);
                            match remaining(deadline, Instant::now()) {
                                None => PromoteOutcome::Busy,
                                Some(_) => {
                                    entry.phase = Phase::Active(phys);
                                    entry.reserved_physical = None;
                                    PromoteOutcome::Promoted
                                }
                            }
                        }
                    }
                    Phase::Retiring(_) if entry.replaced => PromoteOutcome::Replaced,
                    _ => PromoteOutcome::Busy,
                }
            };
            let to_close = Self::retire_if_unowned_locked(&mut reg, pool_id);
            (outcome, to_close)
        };
        if let Some(pool) = to_close {
            pool.close();
            drop(pool);
        }
        outcome
    }

    fn retire_if_bound(&self, pool_id: u64, expected_bound: Key) -> bool {
        let mut reg = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let Some(entry) = reg.entries.get(&pool_id) else {
            return reg.recent_replaced.contains(&pool_id);
        };
        let matches_bound = match entry.phase {
            Phase::Active(k) => k == expected_bound,
            Phase::Reserving => entry.reserved_physical == Some(expected_bound),
            Phase::Retiring(_) => return entry.replaced,
        };
        if !matches_bound {
            return false;
        }
        let logical = entry.logical.clone();
        if let Some(e) = reg.entries.get_mut(&pool_id) {
            e.phase = Phase::Retiring(Some(expected_bound));
            e.reserved_physical = None;
            e.replaced = true;
        }
        if reg.by_logical.get(&logical) == Some(&pool_id) {
            reg.by_logical.remove(&logical);
        }
        Self::record_replaced(&mut reg, pool_id);
        true
    }

    fn record_replaced(reg: &mut PolicyPoolRegistry, id: u64) {
        if reg.recent_replaced.len() >= 16 {
            reg.recent_replaced.pop_front();
        }
        reg.recent_replaced.push_back(id);
    }

    fn was_replaced(&self, id: u64) -> bool {
        let reg = self.state.lock().unwrap_or_else(|e| e.into_inner());
        reg.entries.get(&id).is_some_and(|e| e.replaced) || reg.recent_replaced.contains(&id)
    }

    fn is_retiring(&self, id: u64) -> bool {
        let reg = self.state.lock().unwrap_or_else(|e| e.into_inner());
        reg.entries
            .get(&id)
            .is_some_and(|e| matches!(e.phase, Phase::Retiring(_)))
    }

    fn route_as_holder(
        &self,
        path: &Path,
        deadline: Instant,
    ) -> Result<HeldPolicyPool, StoreError> {
        self.route_until_inner(path, deadline, true)
            .map(|(pool_id, token_id, pool)| HeldPolicyPool {
                pool,
                _holder: PolicyHolderToken {
                    state: Some((pool_id, token_id)),
                },
            })
    }

    fn route_until_observe(
        &self,
        path: &Path,
        deadline: Instant,
    ) -> Result<PolicyRoute, StoreError> {
        self.route_until_inner(path, deadline, false)
            .map(|(pool_id, route_id, pool)| PolicyRoute {
                state: Some((pool_id, route_id, pool)),
            })
    }

    fn route_until_inner(
        &self,
        path: &Path,
        deadline: Instant,
        as_holder: bool,
    ) -> Result<(u64, u64, Readers), StoreError> {
        let key = path.to_owned();
        let mut waited_retiring = false;
        let mut evicted_victim = false;
        loop {
            if remaining(deadline, Instant::now()).is_none() {
                return Err(StoreError::LockBusy);
            }
            #[cfg(test)]
            {
                let hook = BEFORE_ROUTE_LOCK_HOOK
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .clone();
                if let Some(f) = hook {
                    f(&key);
                }
            }
            let mut victim_to_close: Option<Readers> = None;
            {
                let mut reg = self
                    .state
                    .lock()
                    .map_err(|_| StoreError::PolicyUnavailable)?;
                let Some(left) = remaining(deadline, Instant::now()) else {
                    return Err(StoreError::LockBusy);
                };
                if let Some(&id) = reg.by_logical.get(&key)
                    && reg
                        .entries
                        .get(&id)
                        .is_some_and(|entry| !matches!(entry.phase, Phase::Retiring(_)))
                {
                    // Nested lock check (Level 1 -> Level 2 DAG): retire a pool closed by
                    // worker unwind instead of handing out a dead pool, and re-check the
                    // deadline after the nested lock without mutating registry metadata.
                    let pool_closed = reg
                        .entries
                        .get(&id)
                        .expect("entry checked above")
                        .pool
                        .check()
                        .is_err();
                    if pool_closed {
                        if let Some(entry) = reg.entries.get_mut(&id) {
                            let phys = entry.physical_key();
                            entry.phase = Phase::Retiring(phys);
                            entry.reserved_physical = None;
                            victim_to_close = Some(entry.pool.clone());
                        }
                        if reg.by_logical.get(&key) == Some(&id) {
                            reg.by_logical.remove(&key);
                        }
                    } else {
                        #[cfg(test)]
                        {
                            let hook = AFTER_ROUTE_POOL_CHECK_HOOK
                                .lock()
                                .unwrap_or_else(|e| e.into_inner())
                                .clone();
                            if let Some(f) = hook {
                                f(&key, deadline);
                            }
                        }
                        if remaining(deadline, Instant::now()).is_none() {
                            return Err(StoreError::LockBusy);
                        }
                        let next_clock = reg.clock.wrapping_add(1);
                        reg.clock = next_clock;
                        let token_id = Self::alloc_token(&mut reg);
                        let entry = reg.entries.get_mut(&id).expect("entry checked above");
                        entry.last_used = next_clock;
                        if as_holder {
                            entry.long_lived_holders.insert(token_id);
                        } else {
                            entry.pending_routes.insert(token_id);
                        }
                        return Ok((id, token_id, entry.pool.clone()));
                    }
                }
                if victim_to_close.is_none() {
                    if reg.entries.len() < MAX_POLICY_ROOTS {
                        let id = reg.next_id;
                        reg.next_id = reg.next_id.wrapping_add(1);
                        reg.clock = reg.clock.wrapping_add(1);
                        let last_used = reg.clock;
                        let token_id = Self::alloc_token(&mut reg);
                        let pool = Pool::with_hooks(
                            POLICY_POOL_SLOTS,
                            Some(|r: &Reader| {
                                let _ = r.db.execute_batch("PRAGMA shrink_memory;");
                            }),
                            Some(Box::new(move || {
                                READERS.mark_reaped(id);
                            })),
                        );
                        let mut pending_routes = TokenSet::default();
                        let mut long_lived_holders = TokenSet::default();
                        if as_holder {
                            long_lived_holders.insert(token_id);
                        } else {
                            pending_routes.insert(token_id);
                        }
                        reg.entries.insert(
                            id,
                            Entry {
                                logical: key.clone(),
                                pool: pool.clone(),
                                phase: Phase::Reserving,
                                reserved_physical: None,
                                pending_routes,
                                active_callers: TokenSet::default(),
                                active_workers: TokenSet::default(),
                                long_lived_holders,
                                checking_receipt: Arc::new(AtomicBool::new(false)),
                                last_used,
                                replaced: false,
                            },
                        );
                        reg.by_logical.insert(key, id);
                        return Ok((id, token_id, pool));
                    }
                    // Table is at capacity (64). Briefly await an in-flight retirement first
                    // so fast retirements avoid evicting an extra sibling; if a slow retirement
                    // is stalled and an idle sibling is evictable, retire at most ONE idle
                    // sibling per call so healthy/replacement roots can still advance within
                    // `D` without cascading evictions across healthy siblings.
                    let has_retiring = reg
                        .entries
                        .values()
                        .any(|e| matches!(e.phase, Phase::Retiring(_)));
                    if evicted_victim {
                        if has_retiring {
                            let _guard = self
                                .reaped
                                .wait_timeout(reg, left)
                                .unwrap_or_else(|e| e.into_inner())
                                .0;
                            continue;
                        }
                        return Err(StoreError::LockBusy);
                    }
                    if has_retiring && !waited_retiring {
                        waited_retiring = true;
                        let brief = left.min(Duration::from_millis(5));
                        let _guard = self
                            .reaped
                            .wait_timeout(reg, brief)
                            .unwrap_or_else(|e| e.into_inner())
                            .0;
                        continue;
                    }
                    let victim_id = reg
                        .entries
                        .iter()
                        .filter(|(_, e)| e.is_evictable_idle())
                        .min_by_key(|(_, e)| e.last_used)
                        .map(|(&id, _)| id);
                    let Some(left_after_scan) = remaining(deadline, Instant::now()) else {
                        return Err(StoreError::LockBusy);
                    };
                    let Some(victim_id) = victim_id else {
                        if has_retiring {
                            let _guard = self
                                .reaped
                                .wait_timeout(reg, left_after_scan)
                                .unwrap_or_else(|e| e.into_inner())
                                .0;
                            continue;
                        }
                        return Err(StoreError::LockBusy);
                    };
                    if let Some(entry) = reg.entries.get_mut(&victim_id) {
                        let phys = entry.physical_key();
                        entry.phase = Phase::Retiring(phys);
                        entry.reserved_physical = None;
                        let victim_logical = entry.logical.clone();
                        victim_to_close = Some(entry.pool.clone());
                        if reg.by_logical.get(&victim_logical) == Some(&victim_id) {
                            reg.by_logical.remove(&victim_logical);
                        }
                    }
                    evicted_victim = true;
                }
            }
            if let Some(pool) = victim_to_close {
                pool.close();
                drop(pool);
            }
        }
    }

    fn bind_physical(&self, pool_id: u64, phys: Key, deadline: Instant) -> BindOutcome {
        loop {
            if remaining(deadline, Instant::now()).is_none() {
                return BindOutcome::Busy;
            }
            #[cfg(test)]
            {
                let hook = BEFORE_BIND_LOCK_HOOK
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .clone();
                if let Some(f) = hook {
                    f(phys);
                }
            }
            let mut reg = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let Some(left) = remaining(deadline, Instant::now()) else {
                return BindOutcome::Busy;
            };
            let Some(entry) = reg.entries.get(&pool_id) else {
                return BindOutcome::Busy;
            };
            match entry.phase {
                Phase::Retiring(_) => return BindOutcome::Busy,
                Phase::Active(bound) => {
                    if bound == phys {
                        return BindOutcome::BoundActive;
                    }
                    return BindOutcome::SourceMismatch(bound);
                }
                Phase::Reserving => {
                    if let Some(bound) = entry.reserved_physical {
                        if bound == phys {
                            return BindOutcome::BoundReserving;
                        }
                        return BindOutcome::SourceMismatch(bound);
                    }
                    if let Some(&owner_id) = reg.by_physical.get(&phys) {
                        if owner_id == pool_id {
                            if let Some(e) = reg.entries.get_mut(&pool_id) {
                                e.reserved_physical = Some(phys);
                            }
                            return BindOutcome::BoundReserving;
                        }
                        let owner_retiring = reg
                            .entries
                            .get(&owner_id)
                            .is_some_and(|e| matches!(e.phase, Phase::Retiring(_)));
                        if owner_retiring {
                            #[cfg(test)]
                            {
                                let hook = ON_BIND_WAIT_RETIRING_HOOK
                                    .lock()
                                    .unwrap_or_else(|e| e.into_inner())
                                    .clone();
                                if let Some(f) = hook {
                                    f();
                                }
                            }
                            let _guard = self
                                .reaped
                                .wait_timeout(reg, left)
                                .unwrap_or_else(|e| e.into_inner())
                                .0;
                            continue;
                        }
                        let logical = entry.logical.clone();
                        if let Some(e) = reg.entries.get_mut(&pool_id) {
                            e.phase = Phase::Retiring(None);
                            e.reserved_physical = None;
                        }
                        if reg.by_logical.get(&logical) == Some(&pool_id) {
                            reg.by_logical.remove(&logical);
                        }
                        return BindOutcome::AliasConflict;
                    }
                    reg.by_physical.insert(phys, pool_id);
                    if let Some(e) = reg.entries.get_mut(&pool_id) {
                        e.reserved_physical = Some(phys);
                    }
                    return BindOutcome::BoundReserving;
                }
            }
        }
    }

    #[cfg(test)]
    fn stats(&self) -> (usize, usize, usize, usize, u64) {
        let reg = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let retiring = reg
            .entries
            .values()
            .filter(|e| matches!(e.phase, Phase::Retiring(_)))
            .count();
        (
            reg.entries.len(),
            reg.by_logical.len(),
            reg.by_physical.len(),
            retiring,
            reg.clock,
        )
    }

    #[cfg(test)]
    fn await_no_retiring(&self) {
        let (reg, _) = self
            .reaped
            .wait_timeout_while(
                self.state.lock().unwrap_or_else(|e| e.into_inner()),
                Duration::from_secs(3),
                |r| {
                    r.entries
                        .values()
                        .any(|e| matches!(e.phase, Phase::Retiring(_)))
                },
            )
            .unwrap();
        assert!(
            !reg.entries
                .values()
                .any(|e| matches!(e.phase, Phase::Retiring(_)))
        );
    }
}

struct HeldPolicyPool {
    pool: Readers,
    _holder: PolicyHolderToken,
}

#[cfg(test)]
impl std::ops::Deref for HeldPolicyPool {
    type Target = Readers;

    fn deref(&self) -> &Self::Target {
        &self.pool
    }
}

#[cfg(test)]
fn readers(path: &Path) -> Result<HeldPolicyPool, StoreError> {
    let deadline = crate::ReadDeadline::after(Duration::from_secs(5));
    READERS.route_as_holder(path, deadline)
}

pub(super) fn shrink() {
    let pools: Vec<_> = READERS
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .entries
        .values()
        .filter(|e| matches!(e.phase, Phase::Active(_)))
        .map(|e| e.pool.clone())
        .collect();
    for pool in pools {
        pool.request_shrink();
    }
}

/// One slot covers a joint observation, including retries and disposal. Drop
/// the idle handle before using the slot for a different connection.
pub(super) struct Reservation {
    _slot: Slot<Reader>,
    _holder: PolicyHolderToken,
}

pub(super) fn reserve(home: &Path, deadline: Instant) -> Result<Reservation, StoreError> {
    let path = home.join("project-runtime/bot-access.sqlite");
    let HeldPolicyPool { pool, _holder } = READERS.route_as_holder(&path, deadline)?;
    let mut slot = pool
        .request(deadline)
        .and_then(|ticket| ticket.wait())
        .map_err(|_| StoreError::LockBusy)?;
    if let Some(old) = slot.reader.take() {
        let pinned = progress::PinnedPolicyHome::resolve_existing(home)?;
        if (old.home_is_symlink || pinned.home_is_symlink)
            && (old.home_root_id != pinned.home_id || old.home_is_symlink != pinned.home_is_symlink)
        {
            return Err(StoreError::VersionChanged);
        }
    }
    if let Some(id) = database_identity(&path) {
        let (owner, _) = _holder.state.ok_or(StoreError::LockBusy)?;
        match READERS.bind_physical(owner, id, deadline) {
            BindOutcome::BoundActive | BindOutcome::BoundReserving => {}
            BindOutcome::SourceMismatch(bound) => {
                if database_identity(&path) != Some(bound) {
                    READERS.retire_if_bound(owner, bound);
                }
                return Err(StoreError::VersionChanged);
            }
            _ => return Err(StoreError::LockBusy),
        }
    }
    Ok(Reservation {
        _slot: slot,
        _holder,
    })
}

/// Independent receipt reads retain their original registry generation even
/// if all ordinary slots are borrowed. The same holder also pins the permit.
pub(super) struct ReceiptPermit {
    checking: Arc<AtomicBool>,
    _holder: PolicyHolderToken,
}
pub(super) fn reserve_receipt(home: &Path) -> Result<ReceiptPermit, StoreError> {
    let deadline = crate::ReadDeadline::after(super::vault_store::VAULT_READ_TIMEOUT);
    let HeldPolicyPool { _holder, .. } =
        READERS.route_as_holder(&home.join("project-runtime/bot-access.sqlite"), deadline)?;
    let (id, _) = _holder.state.ok_or(StoreError::LockBusy)?;
    let checking = {
        let reg = READERS
            .state
            .lock()
            .map_err(|_| StoreError::PolicyUnavailable)?;
        let entry = reg
            .entries
            .get(&id)
            .filter(|e| !matches!(e.phase, Phase::Retiring(_)))
            .ok_or(StoreError::LockBusy)?;
        entry.checking_receipt.clone()
    };
    checking
        .compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed)
        .map_err(|_| StoreError::LockBusy)?;
    Ok(ReceiptPermit { checking, _holder })
}
impl Drop for ReceiptPermit {
    fn drop(&mut self) {
        self.checking.store(false, Ordering::Release);
    }
}

impl Reader {
    fn current(
        &mut self,
        workspace: &str,
        expected: Option<&BotAccessPolicy>,
        deadline_hit: &AtomicBool,
    ) -> Result<(Option<BotAccessPolicy>, Option<String>), StoreError> {
        let sql_err = |err| policy_read_sql_error(err, deadline_hit.load(Ordering::Acquire));
        let tx = self.db.transaction().map_err(sql_err)?;
        let schema = tx
            .prepare_cached("PRAGMA main.schema_version")
            .map_err(sql_err)?
            .query_row([], |r| r.get::<_, i64>(0))
            .map_err(sql_err)?;
        let db_epoch = if self.schema != Some(schema) {
            let epoch = initialize::require_initialized_with_deadline(&tx, Some(deadline_hit))?;
            self.schema = Some(schema);
            epoch
        } else {
            // Neither the user version nor the migration row is a schema cookie.
            let version = tx
                .prepare_cached("PRAGMA main.user_version")
                .map_err(sql_err)?
                .query_row([], |r| r.get::<_, i64>(0))
                .map_err(sql_err)?;
            if version != 1 {
                return Err(StoreError::PolicyUnavailable);
            }
            // Read both `migrated` and `authority_epoch` in one prepared SQL.
            let mut stmt = tx
                .prepare_cached(
                    "SELECT key, value FROM main.access_meta WHERE key IN ('migrated', ?1)",
                )
                .map_err(sql_err)?;
            let mut rows = stmt
                .query([progress::AUTHORITY_EPOCH_META_KEY])
                .map_err(sql_err)?;
            let mut migrated: Option<String> = None;
            let mut epoch: Option<String> = None;
            while let Some(row) = rows.next().map_err(sql_err)? {
                let key: String = row.get(0).map_err(sql_err)?;
                let value: String = row.get(1).map_err(sql_err)?;
                if key == "migrated" {
                    migrated = Some(value);
                } else if key == progress::AUTHORITY_EPOCH_META_KEY {
                    epoch = Some(value);
                }
            }
            if migrated.as_deref() != Some("1") {
                return Err(StoreError::PolicyUnavailable);
            }
            if epoch
                .as_deref()
                .is_some_and(|e| !progress::is_uuid_v4_canonical(e))
            {
                return Err(StoreError::PolicyUnavailable);
            }
            epoch
        };
        let mut policy = current_optional_with_deadline(&tx, workspace, Some(deadline_hit))?;
        if let Some(expected) = expected {
            let current = policy.as_ref().ok_or(StoreError::OutOfScope)?;
            if current.workspace_id != expected.workspace_id
                || current.conversation_id != expected.conversation_id
                || current.revision < expected.revision
                || expected.revision == 0
            {
                return Err(StoreError::OutOfScope);
            }
            if current != expected {
                // The capture must exactly match a real row of this owner in
                // the same transaction as the current revision and epoch.
                if current.revision==expected.revision ||
                    !tx.prepare_cached("SELECT 1 FROM main.access_policy WHERE workspaceId=?1 AND conversationId=?2 AND revision=?3 AND accessLevel=?4 AND updatedAt=?5 AND source=?6")
                        .map_err(sql_err)?.exists(rusqlite::params![workspace,expected.conversation_id,expected.revision,expected.access_level.as_str(),expected.updated_at,expected.source]).map_err(sql_err)? {
                    return Err(StoreError::OutOfScope);
                }
                policy = Some(expected.clone());
            }
        }
        tx.commit().map_err(sql_err)?;
        Ok((policy, db_epoch))
    }
}

#[cfg(test)]
type ReadQueryHook = Box<dyn FnOnce() + Send>;

#[cfg(test)]
static BEFORE_READ_QUERY_HOOK: LazyLock<Mutex<Option<ReadQueryHook>>> =
    LazyLock::new(|| Mutex::new(None));

#[cfg(test)]
type DropHookFactory = Box<dyn Fn(&Path) -> Option<Box<dyn FnOnce() + Send>> + Send + Sync>;

#[cfg(test)]
static DROP_HOOK_FACTORY: Mutex<Option<DropHookFactory>> = Mutex::new(None);

#[cfg(test)]
type BeforeBindHook = Arc<dyn Fn(&Path) + Send + Sync>;

#[cfg(test)]
static BEFORE_BIND_HOOK: Mutex<Option<BeforeBindHook>> = Mutex::new(None);

#[cfg(test)]
static AFTER_BIND_HOOK: Mutex<Option<BeforeBindHook>> = Mutex::new(None);

#[cfg(test)]
static BEFORE_RECYCLE_HOOK: Mutex<Option<BeforeBindHook>> = Mutex::new(None);

#[cfg(test)]
static AFTER_RECYCLE_HOOK: Mutex<Option<BeforeBindHook>> = Mutex::new(None);

#[cfg(test)]
static BEFORE_PROMOTE_HOOK: Mutex<Option<BeforeBindHook>> = Mutex::new(None);

#[cfg(test)]
type KeyHook = Arc<dyn Fn(Key) + Send + Sync>;

#[cfg(test)]
type PromoteKeyDeadlineHook = Arc<dyn Fn(Key, Instant) + Send + Sync>;

#[cfg(test)]
type PoolDeadlineHook = Arc<dyn Fn(u64, Instant) + Send + Sync>;

#[cfg(test)]
type PathDeadlineHook = Arc<dyn Fn(&Path, Instant) + Send + Sync>;

#[cfg(test)]
static BEFORE_ROUTE_LOCK_HOOK: Mutex<Option<BeforeBindHook>> = Mutex::new(None);

#[cfg(test)]
static AFTER_ROUTE_POOL_CHECK_HOOK: Mutex<Option<PathDeadlineHook>> = Mutex::new(None);

#[cfg(test)]
static BEFORE_ENTER_ATTEMPT_LOCK_HOOK: Mutex<Option<PoolDeadlineHook>> = Mutex::new(None);

#[cfg(test)]
static BEFORE_BIND_LOCK_HOOK: Mutex<Option<KeyHook>> = Mutex::new(None);

#[cfg(test)]
static AFTER_PROMOTE_POOL_CHECK_HOOK: Mutex<Option<PromoteKeyDeadlineHook>> = Mutex::new(None);

#[cfg(test)]
static ON_BIND_WAIT_RETIRING_HOOK: Mutex<Option<Arc<dyn Fn() + Send + Sync>>> = Mutex::new(None);

struct ObservedPolicy {
    policy: peer_protocol::TaskPolicyRevision,
    phys: Key,
    #[cfg(test)]
    needs_promote: bool,
}

impl PolicyStore {
    pub(super) fn observe(&self, workspace: &str) -> Result<BotAccessPolicy, StoreError> {
        self.observe_task(workspace, None).map(|s| s.policy)
    }

    pub(super) fn observe_task(
        &self,
        workspace: &str,
        expected: Option<peer_protocol::TaskPolicyRevision>,
    ) -> Result<peer_protocol::TaskPolicyRevision, StoreError> {
        let deadline = crate::ReadDeadline::after(Duration::from_millis(50));
        if remaining(deadline, Instant::now()).is_none() {
            return Err(StoreError::LockBusy);
        }
        let path = self.home.join("project-runtime/bot-access.sqlite");
        for attempt in 0..2 {
            if remaining(deadline, Instant::now()).is_none() {
                return Err(StoreError::LockBusy);
            }
            let route = READERS.route_until_observe(&path, deadline)?;
            let (pool_id, pool, caller_guard, worker_guard) = match route.enter_attempt(deadline) {
                Ok(entered) => entered,
                Err(EnterError::Replaced) => {
                    if attempt == 0 {
                        continue;
                    }
                    return Err(StoreError::VersionChanged);
                }
                Err(EnterError::Busy) => return Err(StoreError::LockBusy),
            };
            let owned = Self::new(&self.home);
            let workspace_owned = workspace.to_owned();
            let pinned = expected.clone();
            let path_clone = path.clone();
            let exec = pool.execute(deadline, deadline, move |slot| {
                let _worker_guard = worker_guard;
                let out = owned.observe_slot(
                    pool_id,
                    slot,
                    &workspace_owned,
                    path_clone,
                    deadline,
                    pinned.as_ref(),
                );
                if matches!(
                    out,
                    Err(ObserveError::AliasConflict | ObserveError::ReplacedSamePath)
                ) && remaining(deadline, Instant::now()).is_none()
                {
                    READERS.close_if_retiring(pool_id);
                }
                out
            });
            match exec {
                Ok(Ok(observed)) => {
                    #[cfg(test)]
                    if observed.needs_promote {
                        let hook = BEFORE_PROMOTE_HOOK.lock().unwrap().clone();
                        if let Some(f) = hook {
                            f(&path);
                        }
                    }
                    match READERS.commit_attempt(caller_guard, observed.phys, deadline) {
                        PromoteOutcome::Promoted => {
                            drop(pool);
                            return Ok(observed.policy);
                        }
                        PromoteOutcome::Replaced => {
                            drop(pool);
                            if attempt == 0 {
                                continue;
                            }
                            return Err(StoreError::VersionChanged);
                        }
                        PromoteOutcome::Busy => {
                            drop(pool);
                            return Err(StoreError::LockBusy);
                        }
                    }
                }
                Ok(Err(ObserveError::Store(err))) => {
                    drop(pool);
                    drop(caller_guard);
                    return Err(err);
                }
                Ok(Err(ObserveError::AliasConflict)) => {
                    pool.close();
                    drop(pool);
                    drop(caller_guard);
                    return Err(StoreError::VersionChanged);
                }
                Ok(Err(ObserveError::ReplacedSamePath)) => {
                    pool.close();
                    drop(pool);
                    drop(caller_guard);
                    if attempt == 0 {
                        continue;
                    }
                    return Err(StoreError::VersionChanged);
                }
                Err(Failure::Closed) => {
                    drop(pool);
                    drop(caller_guard);
                    if attempt == 0 && READERS.was_replaced(pool_id) {
                        continue;
                    }
                    return Err(StoreError::LockBusy);
                }
                Err(Failure::Busy | Failure::Cancelled) => {
                    if READERS.is_retiring(pool_id) {
                        pool.close();
                    }
                    drop(pool);
                    drop(caller_guard);
                    return Err(StoreError::LockBusy);
                }
            }
        }
        Err(StoreError::LockBusy)
    }

    fn observe_slot(
        &self,
        pool_id: u64,
        slot: &mut Slot<Reader>,
        workspace: &str,
        path: PathBuf,
        deadline: Instant,
        expected: Option<&peer_protocol::TaskPolicyRevision>,
    ) -> Result<ObservedPolicy, ObserveError> {
        let pinned = progress::PinnedPolicyHome::resolve_existing(&self.home)?;
        // Reject cross-call retargeting/replacement when a symlinked `data_home`
        // alias changes target or swaps between real dir and symlink, while
        // preserving real-directory replacement semantics.
        if slot.reader.as_ref().is_some_and(|old| {
            (old.home_is_symlink || pinned.home_is_symlink)
                && (old.home_root_id != pinned.home_id
                    || old.home_is_symlink != pinned.home_is_symlink)
        }) {
            drop(slot.reader.take());
            return Err(StoreError::VersionChanged.into());
        }
        let Some((runtime_dir, runtime_dir_id)) =
            pinned.verified_subdir(progress::RUNTIME_DIR_NAME)?
        else {
            self.profile_source_pinned(&pinned, workspace)?;
            pinned.check_current()?;
            return Err(StoreError::PolicyUnavailable.into());
        };
        let physical_db = runtime_dir.join(progress::POLICY_DB_NAME);
        let Some(id) = database_identity(&physical_db) else {
            self.profile_source_pinned(&pinned, workspace)?;
            pinned.check_subdir_identity(progress::RUNTIME_DIR_NAME, runtime_dir_id)?;
            pinned.check_current()?;
            return Err(StoreError::PolicyUnavailable.into());
        };
        #[cfg(test)]
        {
            let hook = BEFORE_BIND_HOOK.lock().unwrap().clone();
            if let Some(f) = hook {
                f(&path);
            }
        }
        let bound_reserving = match READERS.bind_physical(pool_id, id, deadline) {
            BindOutcome::BoundActive => false,
            BindOutcome::BoundReserving => true,
            BindOutcome::SourceMismatch(bound) => {
                // Distinguish a stale pre-bind capture from an actual on-disk
                // source change strictly outside the registry lock, then retire
                // only the generation bound to `bound`. A single path re-check
                // cannot detect an external A -> B -> A swap-back.
                if remaining(deadline, Instant::now()).is_none() {
                    return Err(ObserveError::Store(StoreError::LockBusy));
                }
                if database_identity(&path) == Some(bound) {
                    return Err(ObserveError::Store(StoreError::VersionChanged));
                }
                if READERS.retire_if_bound(pool_id, bound) {
                    return Err(ObserveError::ReplacedSamePath);
                }
                return Err(ObserveError::Store(StoreError::LockBusy));
            }
            BindOutcome::AliasConflict => return Err(ObserveError::AliasConflict),
            BindOutcome::Busy => return Err(ObserveError::Store(StoreError::LockBusy)),
        };
        #[cfg(test)]
        {
            let hook = AFTER_BIND_HOOK.lock().unwrap().clone();
            if let Some(f) = hook {
                f(&path);
            }
        }
        if slot
            .reader
            .as_ref()
            .is_some_and(|old| old.id != id || old.home_root_id != pinned.home_id)
        {
            drop(slot.reader.take());
        }
        let profile = self.profile_document_pinned(
            &pinned,
            workspace,
            slot.reader.as_ref().and_then(|r| r.profiles.get(workspace)),
        )?;
        let progress = progress::ProgressWitness::capture(&pinned)?;
        let stamp = main_file_stamp(&physical_db).ok_or(StoreError::PolicyUnavailable)?;
        if slot.reader.as_ref().is_none_or(|r| r.stamp != stamp) {
            drop(slot.reader.take());
            let file =
                crate::sqlite_file::SqliteFile::existing(&physical_db).map_err(sqlite_error)?;
            let db = file
                .open_policy_read(deadline.saturating_duration_since(Instant::now()))
                .map_err(sqlite_error)?;
            pinned.check_subdir_identity(progress::RUNTIME_DIR_NAME, runtime_dir_id)?;
            if database_identity(&physical_db) != Some(id) {
                return Err(StoreError::VersionChanged.into());
            }
            #[cfg(test)]
            let drop_hook = DROP_HOOK_FACTORY
                .lock()
                .unwrap()
                .as_ref()
                .and_then(|f| f(&path));
            slot.reader = Some(Reader {
                #[cfg(test)]
                drop_hook,
                db,
                id,
                home_root_id: pinned.home_id,
                home_is_symlink: pinned.home_is_symlink,
                stamp,
                schema: None,
                profiles: HashMap::new(),
            });
        }
        if Instant::now() >= deadline {
            return Err(StoreError::LockBusy.into());
        }
        let reader = slot.reader.as_mut().ok_or(StoreError::PolicyUnavailable)?;
        reader
            .db
            .busy_timeout(deadline.saturating_duration_since(Instant::now()))
            .map_err(policy_sql_error)?;
        let deadline_hit = Arc::new(AtomicBool::new(false));
        let hit_flag = Arc::clone(&deadline_hit);
        reader.db.progress_handler(
            256,
            Some(move || {
                if Instant::now() >= deadline {
                    hit_flag.store(true, Ordering::Release);
                    true
                } else {
                    false
                }
            }),
        );
        let result = {
            struct Armed<'a>(&'a mut Reader);
            impl Drop for Armed<'_> {
                fn drop(&mut self) {
                    self.0.db.progress_handler(0, None::<fn() -> bool>);
                }
            }
            let armed = Armed(reader);
            #[cfg(test)]
            {
                let hook = BEFORE_READ_QUERY_HOOK
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .take();
                if let Some(hook) = hook {
                    hook();
                }
            }
            armed
                .0
                .current(workspace, expected.map(|s| &s.policy), &deadline_hit)
        };
        let (policy_opt, db_epoch) = match result {
            Ok(pair) => pair,
            Err(error) => {
                // Only true DB/SQL corruption or unproven interrupt invalidates
                // quick_check_cache; proven busy/deadline LockBusy never pollutes it.
                if error == StoreError::PolicyUnavailable
                    && database_identity(&physical_db) == Some(id)
                {
                    crate::sqlite_file::invalidate_quick_check(&physical_db);
                }
                return Err(error.into());
            }
        };
        // Check authority, revocation, and physical identity BEFORE the final
        // deadline gate so a late clock can never rewrite real mismatch/revocation.
        progress::verify_progress_for_db(&pinned, db_epoch.as_deref())?;
        progress.check(&pinned)?;
        let policy = policy_opt.ok_or(StoreError::PolicyUnavailable)?;
        if policy.conversation_id != profile.conversation {
            return Err(StoreError::OutOfScope.into());
        }
        profile.check()?;
        pinned.check_subdir_identity(progress::RUNTIME_DIR_NAME, runtime_dir_id)?;
        if database_identity(&physical_db) != Some(id) {
            return Err(StoreError::VersionChanged.into());
        }
        pinned.check_current()?;
        if Instant::now() >= deadline {
            return Err(StoreError::LockBusy.into());
        }
        let policy = peer_protocol::TaskPolicyRevision {
            policy,
            registration_id: profile.registration_id.clone(),
            authority_epoch: db_epoch,
        };
        if profile.bytes.len() <= 4096 {
            if reader.profiles.len() >= 32 && !reader.profiles.contains_key(workspace) {
                reader.profiles.clear();
            }
            reader.profiles.insert(workspace.to_owned(), profile);
        }
        #[cfg(test)]
        {
            let hook = BEFORE_RECYCLE_HOOK.lock().unwrap().clone();
            if let Some(f) = hook {
                f(&path);
            }
        }
        slot.recycle_until(Some(deadline))
            .map_err(|_| StoreError::LockBusy)?;
        #[cfg(test)]
        {
            let hook = AFTER_RECYCLE_HOOK.lock().unwrap().clone();
            if let Some(f) = hook {
                f(&path);
            }
        }
        #[cfg(not(test))]
        let _ = bound_reserving;
        Ok(ObservedPolicy {
            policy,
            phys: id,
            #[cfg(test)]
            needs_promote: bound_reserving,
        })
    }
}

// Serialize tests that touch global policy registry capacity or test hooks.
#[cfg(test)]
pub(super) static REGISTRY_TEST_LOCK: LazyLock<Mutex<()>> = LazyLock::new(Default::default);

#[cfg(test)]
pub(super) fn occupied_for_test(home: &Path) -> usize {
    readers(&home.join("project-runtime/bot-access.sqlite"))
        .unwrap()
        .occupied()
}

#[cfg(test)]
pub(super) struct HeldSlots {
    _slots: Vec<Slot<Reader>>,
    _holder: PolicyHolderToken,
}

#[cfg(test)]
pub(super) fn hold_all_slots(path: &Path) -> HeldSlots {
    let HeldPolicyPool { pool, _holder } = readers(path).unwrap();
    let slots = (0..POLICY_POOL_SLOTS)
        .map(|_| {
            pool.request(Instant::now() + Duration::from_secs(1))
                .unwrap()
                .wait()
                .unwrap()
        })
        .collect();
    HeldSlots {
        _slots: slots,
        _holder,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::sync::{
        atomic::{AtomicUsize, Ordering},
        mpsc,
    };

    fn seed(home: &Path, level: LocalAccessLevel) {
        let dir = home.join("projects/ws");
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            dir.join("profile.json"),
            br#"{"workspaceId":"ws","displayName":"Test","agentConversationId":"conv","avatar":{}}"#,
        )
        .unwrap();
        PolicyStore::new(home)
            .initialize(level, "2026-12-25T00:00:00Z", None)
            .unwrap();
    }

    #[test]
    fn task_policy_tracks_owner_and_proves_dispatch_row_across_tier_changes() {
        let _guard = REGISTRY_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let home = tempfile::tempdir().unwrap();
        seed(home.path(), LocalAccessLevel::FullLocal);
        let store = PolicyStore::new(home.path());
        let first = store.capture_task_policy("ws").unwrap();
        store
            .update_existing(
                "ws",
                first.policy.revision,
                LocalAccessLevel::RestrictedLocal,
                "2026-12-31T00:01:00Z",
            )
            .unwrap();
        let second = store.capture_task_policy("ws").unwrap();
        assert_eq!(
            second.policy.access_level,
            LocalAccessLevel::RestrictedLocal
        );
        assert_eq!(first.policy.access_level, LocalAccessLevel::FullLocal);
        store
            .update_existing(
                "ws",
                second.policy.revision,
                LocalAccessLevel::FullLocal,
                "2026-12-31T00:02:00Z",
            )
            .unwrap();
        for source in [&first, &second] {
            store.validate_task_policy(source).unwrap();
            let mut forged = source.clone();
            forged.policy.updated_at.push('0');
            assert_eq!(
                store.validate_task_policy(&forged),
                Err(StoreError::OutOfScope)
            );
            let mut wrong_epoch = source.clone();
            wrong_epoch.authority_epoch = Some("different".into());
            assert_eq!(
                store.validate_task_policy(&wrong_epoch),
                Err(StoreError::OutOfScope)
            );
        }
        let file = home.path().join("projects/ws/profile.json");
        fs::write(file,br#"{"workspaceId":"ws","registrationId":"another","displayName":"Test","agentConversationId":"conv","avatar":{}}"#).unwrap();
        assert_eq!(
            store.validate_task_policy(&first),
            Err(StoreError::OutOfScope)
        );
        assert_eq!(
            store.read_existing("ws").unwrap().access_level,
            LocalAccessLevel::FullLocal
        );
    }

    #[test]
    fn profile_bytes_metadata_and_database_epoch_are_all_checked() {
        let _guard = REGISTRY_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let root = tempfile::tempdir().unwrap();
        let home = root.path().join("live");
        let next = root.path().join("next");
        seed(&home, LocalAccessLevel::FullLocal);
        seed(&next, LocalAccessLevel::RestrictedLocal);
        let store = PolicyStore::new(&home);
        assert_eq!(
            store.read_existing("ws").unwrap().access_level,
            LocalAccessLevel::FullLocal
        );
        let profile = home.join("projects/ws/profile.json");
        let bytes = fs::read_to_string(&profile).unwrap();
        fs::write(&profile, bytes.replace("conv", "next")).unwrap();
        assert_eq!(store.read_existing("ws"), Err(StoreError::OutOfScope));
        fs::write(&profile, bytes).unwrap();
        assert_eq!(store.read_existing("ws").unwrap().revision, 1);
        fs::rename(&home, root.path().join("old")).unwrap();
        fs::rename(next, &home).unwrap();
        let policy = store.read_existing("ws").unwrap();
        assert_eq!(
            (policy.access_level, policy.revision),
            (LocalAccessLevel::RestrictedLocal, 1)
        );
        let c = Connection::open(home.join("project-runtime/bot-access.sqlite")).unwrap();
        c.execute("UPDATE access_meta SET value='0' WHERE key='migrated'", [])
            .unwrap();
        assert_eq!(
            store.read_existing("ws"),
            Err(StoreError::PolicyUnavailable)
        );
        READERS.await_no_retiring();
    }

    #[test]
    fn exclusive_source_lock_is_bounded_and_cannot_seed_a_result() {
        let _guard = REGISTRY_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let root = tempfile::tempdir().unwrap();
        seed(root.path(), LocalAccessLevel::FullLocal);
        let store = PolicyStore::new(root.path());
        let writer =
            Connection::open(root.path().join("project-runtime/bot-access.sqlite")).unwrap();
        writer
            .execute_batch("PRAGMA locking_mode=EXCLUSIVE; BEGIN EXCLUSIVE;")
            .unwrap();
        let start = Instant::now();
        let error = store.read_existing("ws").unwrap_err();
        assert_eq!(error, StoreError::LockBusy);
        assert!(start.elapsed() < Duration::from_secs(1));
        writer.execute_batch("ROLLBACK").unwrap();
        drop(writer);
        assert_eq!(store.read_existing("ws").unwrap().revision, 1);
    }

    #[test]
    fn write_receipts_do_not_require_an_available_policy_reader() {
        let _guard = REGISTRY_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        use LocalAccessLevel::{AskBeforeLocal as Ask, RestrictedLocal as Restricted};
        for occupied in [4, 3] {
            let root = tempfile::tempdir().unwrap();
            let home = root.path();
            let store = PolicyStore::new(home);
            store.initialize(Ask, "migrate", None).unwrap();
            seed(home, Ask);
            let watch = crate::subscribe_auth_epoch(home, "ws");
            let pool = readers(&home.join("project-runtime/bot-access.sqlite")).unwrap();
            let loans: Vec<_> = (0..occupied)
                .map(|_| {
                    pool.request(Instant::now() + Duration::from_secs(1))
                        .unwrap()
                        .wait()
                        .unwrap()
                })
                .collect();
            let original = store.read_or_register("ws", "new").unwrap();
            assert_eq!(original.source, "new_bot");
            assert_eq!(store.read_or_register("ws", "existing").unwrap(), original);
            assert_eq!(
                store.update_existing("ws", 1, Ask, "same").unwrap(),
                original
            );
            assert_eq!(watch.borrow().revision, 0);
            let actual = store
                .update_existing("ws", 1, Restricted, "changed")
                .unwrap();
            assert_eq!(actual.revision, 2);
            assert_eq!(
                store.update_existing("ws", 1, Restricted, "stale"),
                Err(PolicyUpdateError::Conflict(actual.clone()))
            );
            assert_eq!(watch.borrow().revision, 1);
            assert_eq!(pool.occupied(), occupied);
            if occupied == 4 {
                assert_eq!(store.read_existing("ws"), Err(StoreError::LockBusy));
            }
            drop(loans);
            assert_eq!(store.read_existing("ws").unwrap(), actual);
            eprintln!(
                "occupied={occupied} response={actual:?} watch={:?}",
                watch.borrow()
            );
        }
    }

    #[test]
    fn zero_and_expired_deadlines_never_mutate_or_evict_policy_registry() {
        let _guard = REGISTRY_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        READERS.await_no_retiring();
        let root = tempfile::tempdir().unwrap();
        seed(root.path(), LocalAccessLevel::FullLocal);
        let store = PolicyStore::new(root.path());
        let before = READERS.stats();
        let now = Instant::now();
        for dead in [now, now - Duration::from_millis(1)] {
            let _limit = crate::ReadDeadline::enter(dead);
            assert_eq!(store.read_existing("ws"), Err(StoreError::LockBusy));
            assert_eq!(READERS.stats(), before);
        }
    }

    #[test]
    fn policy_try_enqueue_failure_never_drops_connection_on_caller_thread() {
        let _guard = REGISTRY_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        READERS.await_no_retiring();
        let root = tempfile::tempdir().unwrap();
        seed(root.path(), LocalAccessLevel::FullLocal);
        let caller = std::thread::current().id();
        let caller_drops = Arc::new(AtomicUsize::new(0));
        let worker_drops = Arc::new(AtomicUsize::new(0));
        let target = root.path().join("project-runtime/bot-access.sqlite");
        {
            let cd = caller_drops.clone();
            let wd = worker_drops.clone();
            let t = target.clone();
            *DROP_HOOK_FACTORY.lock().unwrap() = Some(Box::new(move |p| {
                if p == t {
                    let cd = cd.clone();
                    let wd = wd.clone();
                    Some(Box::new(move || {
                        if std::thread::current().id() == caller {
                            cd.fetch_add(1, Ordering::SeqCst);
                        } else {
                            wd.fetch_add(1, Ordering::SeqCst);
                        }
                    }))
                } else {
                    None
                }
            }));
        }
        let store = PolicyStore::new(root.path());
        assert_eq!(store.read_existing("ws").unwrap().revision, 1);
        crate::sqlite_file::read_pool::fail_next_enqueue_for_test();
        assert_eq!(store.read_existing("ws"), Err(StoreError::LockBusy));
        assert_eq!(caller_drops.load(Ordering::SeqCst), 0);
        assert_eq!(worker_drops.load(Ordering::SeqCst), 0);
        assert_eq!(store.read_existing("ws").unwrap().revision, 1);
        *DROP_HOOK_FACTORY.lock().unwrap() = None;
    }

    #[test]
    fn policy_63_64_65_active_idle_retiring_reopen_and_no_caller_drops() {
        let _guard = REGISTRY_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        READERS.await_no_retiring();
        let caller = std::thread::current().id();
        let caller_drops = Arc::new(AtomicUsize::new(0));
        let worker_drops = Arc::new(AtomicUsize::new(0));
        let (drop2_entered_tx, drop2_entered_rx) = mpsc::sync_channel(1);
        let (drop2_gate_tx, drop2_gate_rx) = mpsc::sync_channel(1);

        let base = tempfile::tempdir().unwrap();
        let mut homes = Vec::with_capacity(66);
        for i in 0..66 {
            let h = base.path().join(format!("r{i:02}"));
            seed(&h, LocalAccessLevel::FullLocal);
            homes.push(h);
        }
        let path_r0 = homes[0].join("project-runtime/bot-access.sqlite");
        let path_r1 = homes[1].join("project-runtime/bot-access.sqlite");
        let drop2_entered = Arc::new(Mutex::new(Some(drop2_entered_tx)));
        let drop2_gate = Arc::new(Mutex::new(Some(drop2_gate_rx)));
        {
            let cd = caller_drops.clone();
            let wd = worker_drops.clone();
            let p0 = path_r0.clone();
            let p1 = path_r1.clone();
            let d2e = drop2_entered.clone();
            let d2g = drop2_gate.clone();
            *DROP_HOOK_FACTORY.lock().unwrap() = Some(Box::new(move |p| {
                if p == p0 {
                    let cd = cd.clone();
                    let wd = wd.clone();
                    Some(Box::new(move || {
                        if std::thread::current().id() == caller {
                            cd.fetch_add(1, Ordering::SeqCst);
                        } else {
                            wd.fetch_add(1, Ordering::SeqCst);
                        }
                    }))
                } else if p == p1 {
                    let cd = cd.clone();
                    let wd = wd.clone();
                    let tx = d2e.lock().unwrap().take();
                    let rx = d2g.lock().unwrap().take();
                    Some(Box::new(move || {
                        if std::thread::current().id() == caller {
                            cd.fetch_add(1, Ordering::SeqCst);
                        } else {
                            wd.fetch_add(1, Ordering::SeqCst);
                        }
                        if let Some(tx) = tx {
                            let _ = tx.send(());
                        }
                        if let Some(rx) = rx {
                            let _ = rx.recv_timeout(Duration::from_secs(3));
                        }
                    }))
                } else {
                    None
                }
            }));
        }

        // Fill all 64 slots with our own roots (63 then 64) via production LRU.
        let mut active_loans = Vec::new();
        for (idx, h) in homes.iter().enumerate().take(64) {
            let store = PolicyStore::new(h);
            assert_eq!(store.read_existing("ws").unwrap().revision, 1);
            let pool = readers(&h.join("project-runtime/bot-access.sqlite")).unwrap();
            let loan = pool
                .request(Instant::now() + Duration::from_secs(1))
                .unwrap()
                .wait()
                .unwrap();
            active_loans.push((pool, loan));
            if idx == 62 {
                let (entries, _, phys, retiring, _) = READERS.stats();
                assert!(entries <= MAX_POLICY_ROOTS && phys <= MAX_POLICY_ROOTS);
                assert_eq!(retiring, 0);
            }
        }
        READERS.await_no_retiring();
        let (entries, logical, phys, retiring, _) = READERS.stats();
        assert_eq!((entries, logical, phys, retiring), (64, 64, 64, 0));

        // State (1): All 64 active -> 65th root returns LockBusy immediately; healthy old roots work.
        let store64 = PolicyStore::new(&homes[64]);
        assert_eq!(store64.read_existing("ws"), Err(StoreError::LockBusy));
        assert_eq!(READERS.stats().0, 64);
        assert_eq!(
            PolicyStore::new(&homes[63])
                .read_existing("ws")
                .unwrap()
                .revision,
            1
        );

        // State (2): Make r00 evictable idle (recycle loan back to backend & drop external Arc)
        // while r01..r63 remain active. 65th root must succeed on its VERY FIRST request
        // (no second retry), retiring r00's Reader on r00's worker thread (0 caller drops)!
        let (pool0, mut loan0) = active_loans.remove(0);
        loan0.recycle().unwrap();
        drop(loan0);
        drop(pool0);
        let first_try = store64.read_existing("ws").unwrap();
        assert_eq!(first_try.revision, 1);
        READERS.await_no_retiring();
        assert_eq!(READERS.stats().0, 64);
        assert_eq!(caller_drops.load(Ordering::SeqCst), 0);
        assert_eq!(worker_drops.load(Ordering::SeqCst), 1);

        // Hold r64 active so r01 becomes the only idle victim once released.
        let pool64 = readers(&homes[64].join("project-runtime/bot-access.sqlite")).unwrap();
        let loan64 = pool64
            .request(Instant::now() + Duration::from_secs(1))
            .unwrap()
            .wait()
            .unwrap();
        active_loans.push((pool64, loan64));

        // State (3): Make r01 idle (with slow Drop barrier) and request r65 with short 25ms deadline.
        let (pool1, mut loan1) = active_loans.remove(0);
        loan1.recycle().unwrap();
        drop(loan1);
        drop(pool1);
        let store65 = PolicyStore::new(&homes[65]);
        {
            let _limit = crate::ReadDeadline::enter(Instant::now() + Duration::from_millis(25));
            let t0 = Instant::now();
            assert_eq!(store65.read_existing("ws"), Err(StoreError::LockBusy));
            assert!(t0.elapsed() < Duration::from_millis(120));
        }
        drop2_entered_rx
            .recv_timeout(Duration::from_secs(1))
            .unwrap();
        // While r01 is retiring and blocked in Drop, total entries stay capped at 64,
        // physical ownership of r01 stays held, and reopening r01 is rejected (no dual gen).
        let (e_ret, l_ret, p_ret, r_ret, _) = READERS.stats();
        assert_eq!((e_ret, l_ret, p_ret, r_ret), (64, 63, 64, 1));
        {
            let _limit = crate::ReadDeadline::enter(Instant::now() + Duration::from_millis(15));
            assert_eq!(
                PolicyStore::new(&homes[1]).read_existing("ws"),
                Err(StoreError::LockBusy)
            );
        }
        // Healthy active root r63 continues advancing while r01 is stuck in Drop.
        assert_eq!(
            PolicyStore::new(&homes[63])
                .read_existing("ws")
                .unwrap()
                .revision,
            1
        );

        // Release r01 Drop barrier -> r01 finishes reaping on worker -> r65 succeeds on first request!
        drop2_gate_tx.send(()).unwrap();
        READERS.await_no_retiring();
        assert_eq!(READERS.stats().0, 63);
        assert_eq!(store65.read_existing("ws").unwrap().revision, 1);
        assert_eq!(caller_drops.load(Ordering::SeqCst), 0);
        assert_eq!(worker_drops.load(Ordering::SeqCst), 2);

        *DROP_HOOK_FACTORY.lock().unwrap() = None;
        for (pool, mut loan) in active_loans {
            let _ = loan.recycle();
            drop(loan);
            drop(pool);
        }
    }

    #[test]
    #[cfg(unix)]
    fn policy_symlink_aliases_sequential_and_concurrent_reject_without_dual_pool() {
        let _guard = REGISTRY_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        READERS.await_no_retiring();
        let root = tempfile::tempdir().unwrap();

        // 1. Sequential alias: real path active, then symlink alias rejected with VersionChanged.
        let real1 = root.path().join("real1");
        let sym1 = root.path().join("sym1");
        seed(&real1, LocalAccessLevel::FullLocal);
        std::os::unix::fs::symlink(&real1, &sym1).unwrap();
        assert_eq!(
            PolicyStore::new(&real1)
                .read_existing("ws")
                .unwrap()
                .revision,
            1
        );
        let p_real1 = real1.join("project-runtime/bot-access.sqlite");
        let p_sym1 = sym1.join("project-runtime/bot-access.sqlite");
        let phys1 = database_identity(&p_real1).unwrap();
        let (_, _, phys_before, _, _) = READERS.stats();
        assert_eq!(
            PolicyStore::new(&sym1).read_existing("ws"),
            Err(StoreError::VersionChanged)
        );
        READERS.await_no_retiring();
        let (_, _, phys_after, retiring_after, _) = READERS.stats();
        assert!(phys_after <= phys_before);
        assert_eq!(retiring_after, 0);
        {
            let reg = READERS.state.lock().unwrap();
            assert!(reg.by_logical.contains_key(&p_real1));
            assert!(!reg.by_logical.contains_key(&p_sym1));
            let owner1 = *reg.by_physical.get(&phys1).unwrap();
            assert_eq!(reg.entries.get(&owner1).unwrap().logical, p_real1);
        }
        assert_eq!(
            PolicyStore::new(&real1)
                .read_existing("ws")
                .unwrap()
                .revision,
            1
        );

        // 2. Concurrent pre-bind alias race: both hold logical reservations before bind,
        //    then exactly one claims physical ownership and the other rejects with VersionChanged.
        let real2 = root.path().join("real2");
        let sym2 = root.path().join("sym2");
        seed(&real2, LocalAccessLevel::FullLocal);
        std::os::unix::fs::symlink(&real2, &sym2).unwrap();
        let barrier = Arc::new(std::sync::Barrier::new(2));
        let p_real2 = real2.join("project-runtime/bot-access.sqlite");
        let p_sym2 = sym2.join("project-runtime/bot-access.sqlite");
        {
            let b = barrier.clone();
            let pr = p_real2.clone();
            let ps = p_sym2.clone();
            *BEFORE_BIND_HOOK.lock().unwrap() = Some(Arc::new(move |p| {
                if p == pr || p == ps {
                    b.wait();
                }
            }));
        }
        let (r_res, s_res) = std::thread::scope(|scope| {
            let t1 = scope.spawn(|| PolicyStore::new(&real2).read_existing("ws"));
            let t2 = scope.spawn(|| PolicyStore::new(&sym2).read_existing("ws"));
            (t1.join().unwrap(), t2.join().unwrap())
        });
        *BEFORE_BIND_HOOK.lock().unwrap() = None;
        READERS.await_no_retiring();
        let ok_count = usize::from(r_res.is_ok()) + usize::from(s_res.is_ok());
        let conflict_count = usize::from(r_res == Err(StoreError::VersionChanged))
            + usize::from(s_res == Err(StoreError::VersionChanged));
        assert_eq!((ok_count, conflict_count), (1, 1));
        let phys2 = database_identity(&p_real2).unwrap();
        let reg = READERS.state.lock().unwrap();
        assert_eq!(
            usize::from(reg.by_logical.contains_key(&p_real2))
                + usize::from(reg.by_logical.contains_key(&p_sym2)),
            1
        );
        let owner_id = *reg.by_physical.get(&phys2).unwrap();
        assert!(
            matches!(reg.entries.get(&owner_id).unwrap().phase, Phase::Active(k) if k == phys2)
        );
        assert_eq!(
            reg.entries
                .values()
                .filter(|e| matches!(e.phase, Phase::Active(k) if k == phys2))
                .count(),
            1
        );
        drop(reg);
    }

    #[test]
    fn policy_same_path_replacement_retires_old_gen_without_closing_new_gen() {
        let _guard = REGISTRY_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        READERS.await_no_retiring();
        let root = tempfile::tempdir().unwrap();
        let live = root.path().join("live");
        let next = root.path().join("next");
        seed(&live, LocalAccessLevel::FullLocal);
        seed(&next, LocalAccessLevel::RestrictedLocal);

        let caller = std::thread::current().id();
        let caller_drops = Arc::new(AtomicUsize::new(0));
        let (entered_tx, entered_rx) = mpsc::sync_channel(1);
        let (gate_tx, gate_rx) = mpsc::sync_channel(1);
        let target = live.join("project-runtime/bot-access.sqlite");
        let entered = Arc::new(Mutex::new(Some(entered_tx)));
        let gate = Arc::new(Mutex::new(Some(gate_rx)));
        {
            let cd = caller_drops.clone();
            let t = target.clone();
            let e = entered.clone();
            let g = gate.clone();
            *DROP_HOOK_FACTORY.lock().unwrap() = Some(Box::new(move |p| {
                if p == t {
                    let tx = e.lock().unwrap().take()?;
                    let rx = g.lock().unwrap().take()?;
                    let cd = cd.clone();
                    Some(Box::new(move || {
                        if std::thread::current().id() == caller {
                            cd.fetch_add(1, Ordering::SeqCst);
                        }
                        let _ = tx.send(());
                        let _ = rx.recv_timeout(Duration::from_secs(3));
                    }))
                } else {
                    None
                }
            }));
        }

        let store = PolicyStore::new(&live);
        assert_eq!(
            store.read_existing("ws").unwrap().access_level,
            LocalAccessLevel::FullLocal
        );

        // Replace live directory in place with next directory.
        fs::rename(&live, root.path().join("old")).unwrap();
        fs::rename(&next, &live).unwrap();

        // First read after replacement must retire Gen 1 asynchronously and serve Gen 2 immediately!
        let got = store.read_existing("ws").unwrap();
        assert_eq!(got.access_level, LocalAccessLevel::RestrictedLocal);
        entered_rx.recv_timeout(Duration::from_secs(1)).unwrap();

        // Release Gen 1 Drop -> old Gen 1 reaps without closing or removing Gen 2!
        gate_tx.send(()).unwrap();
        READERS.await_no_retiring();
        assert_eq!(caller_drops.load(Ordering::SeqCst), 0);
        assert_eq!(
            store.read_existing("ws").unwrap().access_level,
            LocalAccessLevel::RestrictedLocal
        );
        *DROP_HOOK_FACTORY.lock().unwrap() = None;
    }

    fn reset_test_hooks() {
        *DROP_HOOK_FACTORY.lock().unwrap() = None;
        *BEFORE_BIND_HOOK.lock().unwrap() = None;
        *AFTER_BIND_HOOK.lock().unwrap() = None;
        *BEFORE_RECYCLE_HOOK.lock().unwrap() = None;
        *AFTER_RECYCLE_HOOK.lock().unwrap() = None;
        *BEFORE_PROMOTE_HOOK.lock().unwrap() = None;
        *crate::sqlite_file::read_pool::BEFORE_DELIVER_HOOK
            .lock()
            .unwrap() = None;
        *crate::sqlite_file::read_pool::BEFORE_ADOPT_HOOK
            .lock()
            .unwrap() = None;
    }

    fn clear_registry_for_isolated_check() {
        let pools: Vec<_> = {
            let mut reg = READERS.state.lock().unwrap_or_else(|e| e.into_inner());
            let mut out = Vec::new();
            for entry in reg.entries.values_mut() {
                if !matches!(entry.phase, Phase::Retiring(_))
                    && entry.has_no_owners()
                    && entry.active_workers.is_empty()
                {
                    let phys = entry.physical_key();
                    entry.phase = Phase::Retiring(phys);
                    entry.reserved_physical = None;
                    out.push(entry.pool.clone());
                }
            }
            reg.by_logical.clear();
            out
        };
        for pool in pools {
            pool.close();
        }
        READERS.await_no_retiring();
    }

    fn total_workers_in_registry() -> usize {
        READERS
            .state
            .lock()
            .unwrap()
            .entries
            .values()
            .map(|e| e.pool.counts().3)
            .sum()
    }

    #[test]
    #[cfg(unix)]
    fn policy_first_read_failures_auto_retire_without_poisoning_or_lru_displacement() {
        let _guard = REGISTRY_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        clear_registry_for_isolated_check();
        reset_test_hooks();

        let root = tempfile::tempdir().unwrap();

        // 1. p02 + p05a + p12b (correct acceptance): failed alias / subdir-symlink first read
        //    never poisons by_physical; canonical real recovers on retry 1 with ZERO 64-LRU fillers!
        let real1 = root.path().join("real1");
        let bad1 = root.path().join("bad1");
        let sym1 = root.path().join("sym1");
        seed(&real1, LocalAccessLevel::FullLocal);
        fs::create_dir_all(&bad1).unwrap();
        std::os::unix::fs::symlink(real1.join("project-runtime"), bad1.join("project-runtime"))
            .unwrap();
        std::os::unix::fs::symlink(&real1, &sym1).unwrap();
        let p_real1 = real1.join("project-runtime/bot-access.sqlite");
        let p_bad1 = bad1.join("project-runtime/bot-access.sqlite");
        let p_sym1 = sym1.join("project-runtime/bot-access.sqlite");
        let phys1 = database_identity(&p_real1).unwrap();

        assert_eq!(
            // A linked project-runtime is rejected before any profile lookup.
            PolicyStore::new(&bad1).read_existing("ws"),
            Err(StoreError::PolicyUnavailable)
        );
        READERS.await_no_retiring();
        assert_eq!(READERS.stats().0, 0);
        assert_eq!(total_workers_in_registry(), 0);
        assert!(
            !READERS
                .state
                .lock()
                .unwrap()
                .by_logical
                .contains_key(&p_bad1)
        );
        assert!(
            !READERS
                .state
                .lock()
                .unwrap()
                .by_physical
                .contains_key(&phys1)
        );

        assert_eq!(
            PolicyStore::new(&sym1).read_existing("ws-missing"),
            Err(StoreError::NotFound)
        );
        READERS.await_no_retiring();
        assert_eq!(READERS.stats().0, 0);
        assert_eq!(total_workers_in_registry(), 0);

        // Canonical real recovers on VERY FIRST try (no 64-LRU displacement needed).
        assert_eq!(
            PolicyStore::new(&real1)
                .read_existing("ws")
                .unwrap()
                .access_level,
            LocalAccessLevel::FullLocal
        );
        // Once canonical real validly owns phys1, sym1 sees VersionChanged (physical exclusivity).
        assert_eq!(
            PolicyStore::new(&sym1).read_existing("ws"),
            Err(StoreError::VersionChanged)
        );
        READERS.await_no_retiring();
        assert!(
            !READERS
                .state
                .lock()
                .unwrap()
                .by_logical
                .contains_key(&p_sym1)
        );

        // 2. p04 residual eliminated: leaf DB symlink & leaf profile symlink leave zero Reserving.
        let real2 = root.path().join("real2");
        let bad_db = root.path().join("bad_db");
        seed(&real2, LocalAccessLevel::RestrictedLocal);
        fs::create_dir_all(bad_db.join("project-runtime")).unwrap();
        let bad_db_ws = bad_db.join("projects/ws");
        fs::create_dir_all(&bad_db_ws).unwrap();
        fs::write(
            bad_db_ws.join("profile.json"),
            br#"{"workspaceId":"ws","displayName":"Test","agentConversationId":"conv","avatar":{}}"#,
        )
        .unwrap();
        let p_real2 = real2.join("project-runtime/bot-access.sqlite");
        let p_bad_db = bad_db.join("project-runtime/bot-access.sqlite");
        std::os::unix::fs::symlink(&p_real2, &p_bad_db).unwrap();
        assert_eq!(
            PolicyStore::new(&bad_db).read_existing("ws"),
            Err(StoreError::PolicyUnavailable)
        );
        READERS.await_no_retiring();
        assert!(
            !READERS
                .state
                .lock()
                .unwrap()
                .by_logical
                .contains_key(&p_bad_db)
        );
        assert_eq!(
            PolicyStore::new(&real2)
                .read_existing("ws")
                .unwrap()
                .access_level,
            LocalAccessLevel::RestrictedLocal
        );

        let real3 = root.path().join("real3");
        seed(&real3, LocalAccessLevel::SessionLocal);
        let p_real3 = real3.join("project-runtime/bot-access.sqlite");
        let prof3 = real3.join("projects/ws/profile.json");
        let saved3 = root.path().join("saved3.json");
        fs::rename(&prof3, &saved3).unwrap();
        std::os::unix::fs::symlink(&saved3, &prof3).unwrap();
        assert_eq!(
            PolicyStore::new(&real3).read_existing("ws"),
            Err(StoreError::ReadFailed)
        );
        READERS.await_no_retiring();
        assert!(
            !READERS
                .state
                .lock()
                .unwrap()
                .by_logical
                .contains_key(&p_real3)
        );
        fs::remove_file(&prof3).unwrap();
        fs::rename(&saved3, &prof3).unwrap();
        assert_eq!(
            PolicyStore::new(&real3)
                .read_existing("ws")
                .unwrap()
                .access_level,
            LocalAccessLevel::SessionLocal
        );

        // 3. p06a (natural EXCLUSIVE lock contention on alias -> immediate recovery on real)
        let real4 = root.path().join("real4");
        let sym4 = root.path().join("sym4");
        seed(&real4, LocalAccessLevel::FullLocal);
        std::os::unix::fs::symlink(&real4, &sym4).unwrap();
        let p_real4 = real4.join("project-runtime/bot-access.sqlite");
        let lock_conn = Connection::open(&p_real4).unwrap();
        lock_conn
            .execute_batch("PRAGMA locking_mode=EXCLUSIVE; BEGIN EXCLUSIVE;")
            .unwrap();
        let sym4_busy = {
            let _limit = crate::ReadDeadline::enter(Instant::now() + Duration::from_millis(25));
            PolicyStore::new(&sym4).read_existing("ws")
        };
        assert_eq!(sym4_busy, Err(StoreError::LockBusy));
        lock_conn.execute_batch("ROLLBACK;").unwrap();
        drop(lock_conn);
        // Immediate recovery on first retry without extra sleep or cleanup call.
        assert_eq!(
            PolicyStore::new(&real4)
                .read_existing("ws")
                .unwrap()
                .access_level,
            LocalAccessLevel::FullLocal
        );
        READERS.await_no_retiring();

        // 4. p05b (concurrent alias race during Reserving: sym holds reserved_physical while
        //    in-flight, real gets VersionChanged instead of dual-opening; sym then fails NotFound
        //    and auto-retires with zero follow-up; real immediately recovers on retry 1)
        clear_registry_for_isolated_check();
        let real5 = root.path().join("real5");
        let sym5 = root.path().join("sym5");
        seed(&real5, LocalAccessLevel::RestrictedLocal);
        std::os::unix::fs::symlink(&real5, &sym5).unwrap();
        let p_sym5 = sym5.join("project-runtime/bot-access.sqlite");
        let (p5b_in_tx, p5b_in_rx) = mpsc::sync_channel::<()>(1);
        let (p5b_go_tx, p5b_go_rx) = mpsc::sync_channel::<()>(1);
        {
            let ps = p_sym5.clone();
            let itx = Arc::new(Mutex::new(Some(p5b_in_tx)));
            let grx = Arc::new(Mutex::new(Some(p5b_go_rx)));
            *AFTER_BIND_HOOK.lock().unwrap() = Some(Arc::new(move |p| {
                if p == ps {
                    if let Some(tx) = itx.lock().unwrap().take() {
                        let _ = tx.send(());
                    }
                    let rx = grx.lock().unwrap().take();
                    if let Some(rx) = rx {
                        let _ = rx.recv_timeout(Duration::from_secs(2));
                    }
                }
            }));
        }
        let (sym5_res, real5_race) = std::thread::scope(|scope| {
            let t_sym = scope.spawn(|| {
                let _limit = crate::ReadDeadline::enter(Instant::now() + Duration::from_secs(2));
                PolicyStore::new(&sym5).read_existing("ws-missing")
            });
            p5b_in_rx.recv_timeout(Duration::from_secs(1)).unwrap();
            let r_race = PolicyStore::new(&real5).read_existing("ws");
            p5b_go_tx.send(()).unwrap();
            (t_sym.join().unwrap(), r_race)
        });
        reset_test_hooks();
        assert_eq!(sym5_res, Err(StoreError::NotFound));
        assert_eq!(real5_race, Err(StoreError::VersionChanged));
        READERS.await_no_retiring();
        assert_eq!(READERS.stats().0, 0);
        assert_eq!(total_workers_in_registry(), 0);
        assert_eq!(
            PolicyStore::new(&real5)
                .read_existing("ws")
                .unwrap()
                .access_level,
            LocalAccessLevel::RestrictedLocal
        );

        // 5. p07a (after-success failure preserves Active generation; no demotion or close)
        let p_real5 = real5.join("project-runtime/bot-access.sqlite");
        let phys5 = database_identity(&p_real5).unwrap();
        let gen_before = *READERS
            .state
            .lock()
            .unwrap()
            .by_logical
            .get(&p_real5)
            .unwrap();
        assert_eq!(
            PolicyStore::new(&real5).read_existing("ws-missing"),
            Err(StoreError::NotFound)
        );
        {
            let reg = READERS.state.lock().unwrap();
            assert_eq!(reg.by_logical.get(&p_real5), Some(&gen_before));
            assert_eq!(
                reg.entries.get(&gen_before).unwrap().phase,
                Phase::Active(phys5)
            );
        }

        // 6. p10d (pre-bind timeout leaves zero Reserving residual once worker exits)
        clear_registry_for_isolated_check();
        let real6 = root.path().join("real6");
        let sym6 = root.path().join("sym6");
        seed(&real6, LocalAccessLevel::AskBeforeLocal);
        std::os::unix::fs::symlink(&real6, &sym6).unwrap();
        let p_sym6 = sym6.join("project-runtime/bot-access.sqlite");
        let (p10d_in_tx, p10d_in_rx) = mpsc::sync_channel::<()>(1);
        let (p10d_go_tx, p10d_go_rx) = mpsc::sync_channel::<()>(1);
        {
            let ps = p_sym6.clone();
            let itx = Arc::new(Mutex::new(Some(p10d_in_tx)));
            let grx = Arc::new(Mutex::new(Some(p10d_go_rx)));
            *BEFORE_BIND_HOOK.lock().unwrap() = Some(Arc::new(move |p| {
                if p == ps {
                    if let Some(tx) = itx.lock().unwrap().take() {
                        let _ = tx.send(());
                    }
                    let rx = grx.lock().unwrap().take();
                    if let Some(rx) = rx {
                        let _ = rx.recv_timeout(Duration::from_secs(2));
                    }
                }
            }));
        }
        let sym6_res = {
            let _limit = crate::ReadDeadline::enter(Instant::now() + Duration::from_millis(20));
            PolicyStore::new(&sym6).read_existing("ws")
        };
        p10d_in_rx.recv_timeout(Duration::from_secs(1)).unwrap();
        assert_eq!(sym6_res, Err(StoreError::LockBusy));
        p10d_go_tx.send(()).unwrap();
        reset_test_hooks();
        READERS.await_no_retiring();
        assert_eq!(READERS.stats().0, 0);
        assert_eq!(total_workers_in_registry(), 0);
        assert!(
            !READERS
                .state
                .lock()
                .unwrap()
                .by_logical
                .contains_key(&p_sym6)
        );
        assert_eq!(
            PolicyStore::new(&real6)
                .read_existing("ws")
                .unwrap()
                .access_level,
            LocalAccessLevel::AskBeforeLocal
        );

        // 7. p11b separation: preserve original SQLITE_INTERRUPT error classification
        //    (do not blindly map every interrupt to LockBusy).
        assert_eq!(
            policy_sql_error(rusqlite::Error::SqliteFailure(
                rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_INTERRUPT),
                None,
            )),
            StoreError::PolicyUnavailable
        );
        reset_test_hooks();
    }

    #[test]
    #[cfg(unix)]
    fn policy_concurrent_double_fail_interleaved_success_fail_and_same_gen_cancel() {
        let _guard = REGISTRY_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        clear_registry_for_isolated_check();
        reset_test_hooks();
        let root = tempfile::tempdir().unwrap();

        // (A) Concurrent double failure on same cold Reserving pool:
        //     both bind the same generation, first failure preserves in-flight second,
        //     both get their exact original errors, last exit auto-retires with zero follow-up.
        let real_df = root.path().join("real_df");
        let sym_df = root.path().join("sym_df");
        seed(&real_df, LocalAccessLevel::FullLocal);
        std::os::unix::fs::symlink(&real_df, &sym_df).unwrap();
        let p_sym_df = sym_df.join("project-runtime/bot-access.sqlite");
        let phys_df =
            database_identity(&real_df.join("project-runtime/bot-access.sqlite")).unwrap();

        let (t2_in_tx, t2_in_rx) = mpsc::sync_channel::<()>(1);
        let (t2_go_tx, t2_go_rx) = mpsc::sync_channel::<()>(1);
        let df_calls = Arc::new(AtomicUsize::new(0));
        {
            let ps = p_sym_df.clone();
            let calls = df_calls.clone();
            let itx = Arc::new(Mutex::new(Some(t2_in_tx)));
            let grx = Arc::new(Mutex::new(Some(t2_go_rx)));
            *AFTER_BIND_HOOK.lock().unwrap() = Some(Arc::new(move |p| {
                if p == ps && calls.fetch_add(1, Ordering::SeqCst) == 0 {
                    if let Some(tx) = itx.lock().unwrap().take() {
                        let _ = tx.send(());
                    }
                    let rx = grx.lock().unwrap().take();
                    if let Some(rx) = rx {
                        let _ = rx.recv_timeout(Duration::from_secs(2));
                    }
                }
            }));
        }
        let (r_t1, r_t2) = std::thread::scope(|scope| {
            let t2 = scope.spawn(|| {
                let _limit = crate::ReadDeadline::enter(Instant::now() + Duration::from_secs(2));
                PolicyStore::new(&sym_df).read_existing("../bad")
            });
            t2_in_rx.recv_timeout(Duration::from_secs(1)).unwrap();
            let r1 = PolicyStore::new(&sym_df).read_existing("ws-missing");
            // After T1 failed while T2 is still in-flight, generation stays Reserving with phys_df.
            {
                let reg = READERS.state.lock().unwrap();
                let id = *reg.by_logical.get(&p_sym_df).expect("still live for T2");
                assert_eq!(reg.entries.get(&id).unwrap().phase, Phase::Reserving);
                assert_eq!(reg.by_physical.get(&phys_df), Some(&id));
            }
            t2_go_tx.send(()).unwrap();
            (r1, t2.join().unwrap())
        });
        reset_test_hooks();
        assert_eq!(r_t1, Err(StoreError::NotFound));
        assert_eq!(r_t2, Err(StoreError::InvalidInput));
        // Auto-release without any subsequent request!
        READERS.await_no_retiring();
        assert_eq!(READERS.stats().0, 0);
        assert_eq!(total_workers_in_registry(), 0);
        assert_eq!(
            PolicyStore::new(&real_df)
                .read_existing("ws")
                .unwrap()
                .access_level,
            LocalAccessLevel::FullLocal
        );

        // (B) Fail-then-succeed on same cold Reserving generation:
        //     T1 fails NotFound while T2 is in-flight; T2 succeeds and promotes Active(phys).
        let real_fs = root.path().join("real_fs");
        let sym_fs = root.path().join("sym_fs");
        seed(&real_fs, LocalAccessLevel::RestrictedLocal);
        std::os::unix::fs::symlink(&real_fs, &sym_fs).unwrap();
        let p_sym_fs = sym_fs.join("project-runtime/bot-access.sqlite");
        let phys_fs = database_identity(&p_sym_fs).unwrap();
        let (fs_in_tx, fs_in_rx) = mpsc::sync_channel::<()>(1);
        let (fs_go_tx, fs_go_rx) = mpsc::sync_channel::<()>(1);
        let fs_calls = Arc::new(AtomicUsize::new(0));
        {
            let ps = p_sym_fs.clone();
            let calls = fs_calls.clone();
            let itx = Arc::new(Mutex::new(Some(fs_in_tx)));
            let grx = Arc::new(Mutex::new(Some(fs_go_rx)));
            *AFTER_BIND_HOOK.lock().unwrap() = Some(Arc::new(move |p| {
                if p == ps && calls.fetch_add(1, Ordering::SeqCst) == 0 {
                    if let Some(tx) = itx.lock().unwrap().take() {
                        let _ = tx.send(());
                    }
                    let rx = grx.lock().unwrap().take();
                    if let Some(rx) = rx {
                        let _ = rx.recv_timeout(Duration::from_secs(2));
                    }
                }
            }));
        }
        let (fs_fail, fs_ok) = std::thread::scope(|scope| {
            let t_ok = scope.spawn(|| {
                let _limit = crate::ReadDeadline::enter(Instant::now() + Duration::from_secs(2));
                PolicyStore::new(&sym_fs).read_existing("ws")
            });
            fs_in_rx.recv_timeout(Duration::from_secs(1)).unwrap();
            let t_fail = PolicyStore::new(&sym_fs).read_existing("ws-missing");
            fs_go_tx.send(()).unwrap();
            (t_fail, t_ok.join().unwrap())
        });
        reset_test_hooks();
        assert_eq!(fs_fail, Err(StoreError::NotFound));
        assert_eq!(
            fs_ok.unwrap().access_level,
            LocalAccessLevel::RestrictedLocal
        );
        {
            let reg = READERS.state.lock().unwrap();
            let id = *reg.by_logical.get(&p_sym_fs).unwrap();
            assert_eq!(reg.entries.get(&id).unwrap().phase, Phase::Active(phys_fs));
        }
        assert_eq!(
            PolicyStore::new(&real_fs).read_existing("ws"),
            Err(StoreError::VersionChanged)
        );
        READERS.await_no_retiring();

        // (C) Reverse order (succeed-then-fail) on same cold Reserving generation:
        //     T1 succeeds and promotes Active(phys) while T2 is in-flight; T2 then fails NotFound
        //     last — MUST NOT retire or invalidate the already-Active pool!
        let real_sf = root.path().join("real_sf");
        let sym_sf = root.path().join("sym_sf");
        seed(&real_sf, LocalAccessLevel::SessionLocal);
        std::os::unix::fs::symlink(&real_sf, &sym_sf).unwrap();
        let p_sym_sf = sym_sf.join("project-runtime/bot-access.sqlite");
        let phys_sf = database_identity(&p_sym_sf).unwrap();
        let (sf_in_tx, sf_in_rx) = mpsc::sync_channel::<()>(1);
        let (sf_go_tx, sf_go_rx) = mpsc::sync_channel::<()>(1);
        let sf_calls = Arc::new(AtomicUsize::new(0));
        {
            let ps = p_sym_sf.clone();
            let calls = sf_calls.clone();
            let itx = Arc::new(Mutex::new(Some(sf_in_tx)));
            let grx = Arc::new(Mutex::new(Some(sf_go_rx)));
            *AFTER_BIND_HOOK.lock().unwrap() = Some(Arc::new(move |p| {
                if p == ps && calls.fetch_add(1, Ordering::SeqCst) == 0 {
                    if let Some(tx) = itx.lock().unwrap().take() {
                        let _ = tx.send(());
                    }
                    let rx = grx.lock().unwrap().take();
                    if let Some(rx) = rx {
                        let _ = rx.recv_timeout(Duration::from_secs(2));
                    }
                }
            }));
        }
        let (sf_ok, sf_fail) = std::thread::scope(|scope| {
            let t_fail = scope.spawn(|| {
                let _limit = crate::ReadDeadline::enter(Instant::now() + Duration::from_secs(2));
                PolicyStore::new(&sym_sf).read_existing("ws-missing")
            });
            sf_in_rx.recv_timeout(Duration::from_secs(1)).unwrap();
            let t_ok = PolicyStore::new(&sym_sf).read_existing("ws");
            sf_go_tx.send(()).unwrap();
            (t_ok, t_fail.join().unwrap())
        });
        reset_test_hooks();
        assert_eq!(sf_ok.unwrap().access_level, LocalAccessLevel::SessionLocal);
        assert_eq!(sf_fail, Err(StoreError::NotFound));
        READERS.await_no_retiring();
        {
            let reg = READERS.state.lock().unwrap();
            let id = *reg.by_logical.get(&p_sym_sf).unwrap();
            assert_eq!(reg.entries.get(&id).unwrap().phase, Phase::Active(phys_sf));
        }
        assert_eq!(
            PolicyStore::new(&sym_sf)
                .read_existing("ws")
                .unwrap()
                .access_level,
            LocalAccessLevel::SessionLocal
        );

        // (D) Same-generation queued cancellation on a saturated cold Reserving pool:
        //     4 threads hold all 4 slots in Reserving; 5th queues and expires/cancels LockBusy;
        //     the 4 in-flight threads must NOT be closed and all 4 succeed & promote Active.
        let real_q = root.path().join("real_q");
        seed(&real_q, LocalAccessLevel::AskBeforeLocal);
        let p_q = real_q.join("project-runtime/bot-access.sqlite");
        let phys_q = database_identity(&p_q).unwrap();
        let (q_in_tx, q_in_rx) = mpsc::sync_channel::<()>(POLICY_POOL_SLOTS);
        let q_gates: Vec<_> = (0..POLICY_POOL_SLOTS)
            .map(|_| mpsc::sync_channel::<()>(1))
            .collect();
        let (q_txs, q_rxs): (Vec<_>, Vec<_>) = q_gates.into_iter().unzip();
        let q_rxs = Arc::new(Mutex::new(q_rxs));
        {
            let pq = p_q.clone();
            let itx = q_in_tx.clone();
            let rxs = q_rxs.clone();
            *AFTER_BIND_HOOK.lock().unwrap() = Some(Arc::new(move |p| {
                if p == pq {
                    let rx = rxs.lock().unwrap().pop();
                    if let Some(rx) = rx {
                        let _ = itx.send(());
                        let _ = rx.recv_timeout(Duration::from_secs(3));
                    }
                }
            }));
        }
        let (queued_res, results) = std::thread::scope(|scope| {
            let handles: Vec<_> = (0..POLICY_POOL_SLOTS)
                .map(|_| {
                    scope.spawn(|| {
                        let _limit =
                            crate::ReadDeadline::enter(Instant::now() + Duration::from_secs(2));
                        PolicyStore::new(&real_q).read_existing("ws")
                    })
                })
                .collect();
            for _ in 0..POLICY_POOL_SLOTS {
                q_in_rx.recv_timeout(Duration::from_secs(1)).unwrap();
            }
            // 5th waiter queues behind all 4 occupied slots and times out on its 15ms deadline.
            let q5 = {
                let _limit = crate::ReadDeadline::enter(Instant::now() + Duration::from_millis(15));
                PolicyStore::new(&real_q).read_existing("ws")
            };
            for tx in q_txs {
                tx.send(()).unwrap();
            }
            let res: Vec<_> = handles.into_iter().map(|h| h.join().unwrap()).collect();
            (q5, res)
        });
        reset_test_hooks();
        assert_eq!(queued_res, Err(StoreError::LockBusy));
        for r in results {
            assert_eq!(r.unwrap().access_level, LocalAccessLevel::AskBeforeLocal);
        }
        let reg = READERS.state.lock().unwrap();
        let q_id = *reg.by_logical.get(&p_q).unwrap();
        assert_eq!(reg.entries.get(&q_id).unwrap().phase, Phase::Active(phys_q));
    }

    #[test]
    #[cfg(unix)]
    fn policy_deadline_returned_while_backend_runs_late_success_and_old_gen_colliding_new_gen() {
        let _guard = REGISTRY_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        clear_registry_for_isolated_check();
        reset_test_hooks();
        let root = tempfile::tempdir().unwrap();
        let caller = std::thread::current().id();

        // (A) Deadline already returned while backend worker is still paused after bind:
        //     - unique physical ownership stays held in Retiring(Some(phys)) while worker runs
        //       (another alias with short deadline gets LockBusy, zero dual open);
        //     - once worker exits with ZERO subsequent requests, entry & workers reap to 0;
        //     - then real root succeeds on first try.
        let real1 = root.path().join("real1");
        let sym1 = root.path().join("sym1");
        seed(&real1, LocalAccessLevel::FullLocal);
        std::os::unix::fs::symlink(&real1, &sym1).unwrap();
        let p_sym1 = sym1.join("project-runtime/bot-access.sqlite");
        let phys1 = database_identity(&real1.join("project-runtime/bot-access.sqlite")).unwrap();

        let (in_tx, in_rx) = mpsc::sync_channel::<()>(1);
        let (go_tx, go_rx) = mpsc::sync_channel::<()>(1);
        {
            let ps = p_sym1.clone();
            let itx = Arc::new(Mutex::new(Some(in_tx)));
            let grx = Arc::new(Mutex::new(Some(go_rx)));
            *AFTER_BIND_HOOK.lock().unwrap() = Some(Arc::new(move |p| {
                if p == ps {
                    if let Some(tx) = itx.lock().unwrap().take() {
                        let _ = tx.send(());
                    }
                    let rx = grx.lock().unwrap().take();
                    if let Some(rx) = rx {
                        let _ = rx.recv_timeout(Duration::from_secs(3));
                    }
                }
            }));
        }
        let sym_res = {
            let _limit = crate::ReadDeadline::enter(Instant::now() + Duration::from_millis(20));
            PolicyStore::new(&sym1).read_existing("ws")
        };
        in_rx.recv_timeout(Duration::from_secs(1)).unwrap();
        assert_eq!(sym_res, Err(StoreError::LockBusy));
        // Caller has returned, backend worker is STILL running: unique physical ownership held!
        {
            let reg = READERS.state.lock().unwrap();
            assert!(!reg.by_logical.contains_key(&p_sym1));
            let owner = *reg.by_physical.get(&phys1).expect("physical lock held");
            assert_eq!(
                reg.entries.get(&owner).unwrap().phase,
                Phase::Retiring(Some(phys1))
            );
        }
        // While backend worker is slow to exit, real1 with 15ms deadline gets LockBusy (no dual pool).
        {
            let _limit = crate::ReadDeadline::enter(Instant::now() + Duration::from_millis(15));
            assert_eq!(
                PolicyStore::new(&real1).read_existing("ws"),
                Err(StoreError::LockBusy)
            );
        }
        // Release slow worker with ZERO subsequent requests -> auto-reaps to 0 entries & 0 workers!
        go_tx.send(()).unwrap();
        reset_test_hooks();
        READERS.await_no_retiring();
        assert_eq!(READERS.stats().0, 0);
        assert_eq!(total_workers_in_registry(), 0);
        assert_eq!(
            PolicyStore::new(&real1)
                .read_existing("ws")
                .unwrap()
                .access_level,
            LocalAccessLevel::FullLocal
        );

        // (B) Late success past deadline on a cold Reserving pool (worker completes SQLite query
        //     but reaches BEFORE_RECYCLE_HOOK past deadline): MUST NOT promote Active, drops Reader
        //     on worker (0 caller drops), auto-retires with zero follow-up, real2 recovers first try.
        clear_registry_for_isolated_check();
        let real2 = root.path().join("real2");
        let sym2 = root.path().join("sym2");
        seed(&real2, LocalAccessLevel::RestrictedLocal);
        std::os::unix::fs::symlink(&real2, &sym2).unwrap();
        let p_sym2 = sym2.join("project-runtime/bot-access.sqlite");
        let caller_drops = Arc::new(AtomicUsize::new(0));
        let worker_drops = Arc::new(AtomicUsize::new(0));
        {
            let cd = caller_drops.clone();
            let wd = worker_drops.clone();
            let ps = p_sym2.clone();
            *DROP_HOOK_FACTORY.lock().unwrap() = Some(Box::new(move |p| {
                if p == ps {
                    let cd = cd.clone();
                    let wd = wd.clone();
                    Some(Box::new(move || {
                        if std::thread::current().id() == caller {
                            cd.fetch_add(1, Ordering::SeqCst);
                        } else {
                            wd.fetch_add(1, Ordering::SeqCst);
                        }
                    }))
                } else {
                    None
                }
            }));
        }
        let (r_in_tx, r_in_rx) = mpsc::sync_channel::<()>(1);
        let (r_go_tx, r_go_rx) = mpsc::sync_channel::<()>(1);
        {
            let ps = p_sym2.clone();
            let itx = Arc::new(Mutex::new(Some(r_in_tx)));
            let grx = Arc::new(Mutex::new(Some(r_go_rx)));
            *BEFORE_RECYCLE_HOOK.lock().unwrap() = Some(Arc::new(move |p| {
                if p == ps {
                    if let Some(tx) = itx.lock().unwrap().take() {
                        let _ = tx.send(());
                    }
                    let rx = grx.lock().unwrap().take();
                    if let Some(rx) = rx {
                        let _ = rx.recv_timeout(Duration::from_secs(3));
                    }
                }
            }));
        }
        let late_res = {
            let _limit = crate::ReadDeadline::enter(Instant::now() + Duration::from_millis(20));
            PolicyStore::new(&sym2).read_existing("ws")
        };
        r_in_rx.recv_timeout(Duration::from_secs(1)).unwrap();
        assert_eq!(late_res, Err(StoreError::LockBusy));
        r_go_tx.send(()).unwrap();
        reset_test_hooks();
        READERS.await_no_retiring();
        assert_eq!(READERS.stats().0, 0);
        assert_eq!(total_workers_in_registry(), 0);
        assert_eq!(caller_drops.load(Ordering::SeqCst), 0);
        assert_eq!(worker_drops.load(Ordering::SeqCst), 1);
        assert_eq!(
            PolicyStore::new(&real2)
                .read_existing("ws")
                .unwrap()
                .access_level,
            LocalAccessLevel::RestrictedLocal
        );

        // (C) Old-generation Reserving exit colliding with new generation at the EXACT same logical
        //     path (both pre-bind Retiring(None) and post-bind Retiring(Some(phys))):
        //     old mark_reaped MUST NOT clobber Gen 2's by_logical or by_physical!
        clear_registry_for_isolated_check();
        let live = root.path().join("live_collide");
        seed(&live, LocalAccessLevel::SessionLocal);
        let p_live = live.join("project-runtime/bot-access.sqlite");
        let phys_live = database_identity(&p_live).unwrap();

        // C1: Gen 1 pauses BEFORE bind_physical -> caller times out -> Gen 1 Retiring(None).
        //     Gen 2 immediately opens & activates same logical path -> then Gen 1 exits late.
        let (c1_in_tx, c1_in_rx) = mpsc::sync_channel::<()>(1);
        let (c1_go_tx, c1_go_rx) = mpsc::sync_channel::<()>(1);
        let c1_once = Arc::new(AtomicUsize::new(0));
        {
            let pl = p_live.clone();
            let once = c1_once.clone();
            let itx = Arc::new(Mutex::new(Some(c1_in_tx)));
            let grx = Arc::new(Mutex::new(Some(c1_go_rx)));
            *BEFORE_BIND_HOOK.lock().unwrap() = Some(Arc::new(move |p| {
                if p == pl && once.fetch_add(1, Ordering::SeqCst) == 0 {
                    if let Some(tx) = itx.lock().unwrap().take() {
                        let _ = tx.send(());
                    }
                    let rx = grx.lock().unwrap().take();
                    if let Some(rx) = rx {
                        let _ = rx.recv_timeout(Duration::from_secs(3));
                    }
                }
            }));
        }
        let gen1_res = {
            let _limit = crate::ReadDeadline::enter(Instant::now() + Duration::from_millis(15));
            PolicyStore::new(&live).read_existing("ws")
        };
        c1_in_rx.recv_timeout(Duration::from_secs(1)).unwrap();
        assert_eq!(gen1_res, Err(StoreError::LockBusy));
        // Gen 2 runs and becomes Active while Gen 1 is still blocked pre-bind!
        assert_eq!(
            PolicyStore::new(&live)
                .read_existing("ws")
                .unwrap()
                .access_level,
            LocalAccessLevel::SessionLocal
        );
        let gen2_id = *READERS
            .state
            .lock()
            .unwrap()
            .by_logical
            .get(&p_live)
            .unwrap();
        // Now release Gen 1 -> Gen 1 reaps without touching Gen 2!
        c1_go_tx.send(()).unwrap();
        reset_test_hooks();
        READERS.await_no_retiring();
        {
            let reg = READERS.state.lock().unwrap();
            assert_eq!(reg.by_logical.get(&p_live), Some(&gen2_id));
            assert_eq!(reg.by_physical.get(&phys_live), Some(&gen2_id));
            assert_eq!(
                reg.entries.get(&gen2_id).unwrap().phase,
                Phase::Active(phys_live)
            );
        }

        // C2: Gen 1 pauses AFTER bind_physical (holding phys) -> caller times out -> Retiring(Some(phys)).
        //     Gen 2 starts concurrently on same path and waits on `reaped` -> Gen 1 exits ->
        //     Gen 2 takes over cleanly on its FIRST call!
        clear_registry_for_isolated_check();
        let (c2_in_tx, c2_in_rx) = mpsc::sync_channel::<()>(1);
        let (c2_go_tx, c2_go_rx) = mpsc::sync_channel::<()>(1);
        let c2_once = Arc::new(AtomicUsize::new(0));
        {
            let pl = p_live.clone();
            let once = c2_once.clone();
            let itx = Arc::new(Mutex::new(Some(c2_in_tx)));
            let grx = Arc::new(Mutex::new(Some(c2_go_rx)));
            *AFTER_BIND_HOOK.lock().unwrap() = Some(Arc::new(move |p| {
                if p == pl && once.fetch_add(1, Ordering::SeqCst) == 0 {
                    if let Some(tx) = itx.lock().unwrap().take() {
                        let _ = tx.send(());
                    }
                    let rx = grx.lock().unwrap().take();
                    if let Some(rx) = rx {
                        let _ = rx.recv_timeout(Duration::from_secs(3));
                    }
                }
            }));
        }
        let gen1_b_res = {
            let _limit = crate::ReadDeadline::enter(Instant::now() + Duration::from_millis(15));
            PolicyStore::new(&live).read_existing("ws")
        };
        c2_in_rx.recv_timeout(Duration::from_secs(1)).unwrap();
        assert_eq!(gen1_b_res, Err(StoreError::LockBusy));
        let gen2_b_res = std::thread::scope(|scope| {
            let t2 = scope.spawn(|| {
                let _limit = crate::ReadDeadline::enter(Instant::now() + Duration::from_secs(2));
                PolicyStore::new(&live).read_existing("ws")
            });
            std::thread::sleep(Duration::from_millis(10));
            c2_go_tx.send(()).unwrap();
            t2.join().unwrap()
        });
        reset_test_hooks();
        assert_eq!(
            gen2_b_res.unwrap().access_level,
            LocalAccessLevel::SessionLocal
        );
        READERS.await_no_retiring();
        let reg = READERS.state.lock().unwrap();
        assert_eq!(reg.entries.len(), 1);
        assert_eq!(reg.by_physical.len(), 1);
    }

    #[test]
    fn policy_64_65_empty_roots_leave_zero_residual_and_true_active_in_flight_cap_holds() {
        let _guard = REGISTRY_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        clear_registry_for_isolated_check();
        reset_test_hooks();
        let root = tempfile::tempdir().unwrap();

        // 1. 64 empty/missing-DB roots auto-retire with ZERO subsequent cleanup requests.
        for i in 0..64 {
            let empty = root.path().join(format!("empty_{i:02}"));
            let dir = empty.join("projects/ws");
            fs::create_dir_all(&dir).unwrap();
            fs::write(
                dir.join("profile.json"),
                br#"{"workspaceId":"ws","displayName":"Test","agentConversationId":"conv","avatar":{}}"#,
            )
            .unwrap();
            assert_eq!(
                PolicyStore::new(&empty).read_existing("ws"),
                Err(StoreError::PolicyUnavailable)
            );
        }
        READERS.await_no_retiring();
        assert_eq!(READERS.stats().0, 0);
        assert_eq!(READERS.stats().1, 0);
        assert_eq!(READERS.stats().2, 0);
        assert_eq!(READERS.stats().3, 0);
        assert_eq!(total_workers_in_registry(), 0);

        // 65th real root succeeds immediately with entries==1, workers==1.
        let real65 = root.path().join("real65");
        seed(&real65, LocalAccessLevel::FullLocal);
        assert_eq!(
            PolicyStore::new(&real65)
                .read_existing("ws")
                .unwrap()
                .access_level,
            LocalAccessLevel::FullLocal
        );
        assert_eq!(READERS.stats().0, 1);
        assert_eq!(total_workers_in_registry(), 1);

        // 2. True active + in-flight Reserving cap at 64:
        //    63 held Active roots + 1 in-flight Reserving root = 64 -> 65th returns LockBusy
        //    and NEVER evicts the in-flight Reserving root or exceeds 64!
        clear_registry_for_isolated_check();
        let mut active_loans = Vec::with_capacity(63);
        for i in 0..63 {
            let h = root.path().join(format!("act_{i:02}"));
            seed(&h, LocalAccessLevel::FullLocal);
            assert_eq!(
                PolicyStore::new(&h).read_existing("ws").unwrap().revision,
                1
            );
            let pool = readers(&h.join("project-runtime/bot-access.sqlite")).unwrap();
            let loan = pool
                .request(Instant::now() + Duration::from_secs(1))
                .unwrap()
                .wait()
                .unwrap();
            active_loans.push((pool, loan));
        }
        let inflight_root = root.path().join("inflight_64");
        seed(&inflight_root, LocalAccessLevel::RestrictedLocal);
        let p_inflight = inflight_root.join("project-runtime/bot-access.sqlite");
        let (if_in_tx, if_in_rx) = mpsc::sync_channel::<()>(1);
        let (if_go_tx, if_go_rx) = mpsc::sync_channel::<()>(1);
        {
            let pi = p_inflight.clone();
            let itx = Arc::new(Mutex::new(Some(if_in_tx)));
            let grx = Arc::new(Mutex::new(Some(if_go_rx)));
            *AFTER_BIND_HOOK.lock().unwrap() = Some(Arc::new(move |p| {
                if p == pi {
                    if let Some(tx) = itx.lock().unwrap().take() {
                        let _ = tx.send(());
                    }
                    let rx = grx.lock().unwrap().take();
                    if let Some(rx) = rx {
                        let _ = rx.recv_timeout(Duration::from_secs(3));
                    }
                }
            }));
        }
        let extra65 = root.path().join("extra_65");
        seed(&extra65, LocalAccessLevel::SessionLocal);

        let (inflight_res, cap_res) = std::thread::scope(|scope| {
            let t64 = scope.spawn(|| {
                let _limit = crate::ReadDeadline::enter(Instant::now() + Duration::from_secs(2));
                PolicyStore::new(&inflight_root).read_existing("ws")
            });
            if_in_rx.recv_timeout(Duration::from_secs(1)).unwrap();
            assert_eq!(READERS.stats().0, MAX_POLICY_ROOTS);
            let r65 = PolicyStore::new(&extra65).read_existing("ws");
            assert_eq!(READERS.stats().0, MAX_POLICY_ROOTS);
            if_go_tx.send(()).unwrap();
            (t64.join().unwrap(), r65)
        });
        reset_test_hooks();
        assert_eq!(cap_res, Err(StoreError::LockBusy));
        assert_eq!(
            inflight_res.unwrap().access_level,
            LocalAccessLevel::RestrictedLocal
        );

        for (pool, mut loan) in active_loans {
            let _ = loan.recycle();
            drop(loan);
            drop(pool);
        }
        clear_registry_for_isolated_check();
    }

    #[test]
    #[cfg(unix)]
    fn r3_f1_cold_first_read_stepwise_expiry_after_recycle_before_deliver_before_adopt_and_before_promote()
     {
        let _guard = REGISTRY_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        READERS.await_no_retiring();
        reset_test_hooks();
        let caller = std::thread::current().id();
        let root = tempfile::tempdir().unwrap();

        let assert_no_owner_and_retry1_ok =
            |real: &Path, phys: Key, expected: LocalAccessLevel, label: &str| {
                // Direct Retry 1 on canonical real WITHOUT awaiting retirement or clearing registry!
                let got = PolicyStore::new(real)
                    .read_existing("ws")
                    .unwrap_or_else(|e| panic!("{label}: real Retry 1 failed: {e:?}"));
                assert_eq!(got.access_level, expected, "{label}: unexpected policy");
                let reg = READERS.state.lock().unwrap();
                let p_real = real.join("project-runtime/bot-access.sqlite");
                let owner = *reg.by_physical.get(&phys).expect("real owns phys");
                assert_eq!(reg.entries.get(&owner).unwrap().logical, p_real);
                assert_eq!(reg.entries.get(&owner).unwrap().phase, Phase::Active(phys));
            };

        // (1) Expire right AFTER slot.recycle_until (AFTER_RECYCLE_HOOK) on cold sole read.
        {
            let real = root.path().join("r1_after_recycle");
            let sym = root.path().join("s1_after_recycle");
            seed(&real, LocalAccessLevel::FullLocal);
            std::os::unix::fs::symlink(&real, &sym).unwrap();
            let p_sym = sym.join("project-runtime/bot-access.sqlite");
            let phys = database_identity(&real.join("project-runtime/bot-access.sqlite")).unwrap();

            let caller_drops = Arc::new(AtomicUsize::new(0));
            let worker_drops = Arc::new(AtomicUsize::new(0));
            {
                let cd = caller_drops.clone();
                let wd = worker_drops.clone();
                let ps = p_sym.clone();
                *DROP_HOOK_FACTORY.lock().unwrap() = Some(Box::new(move |p| {
                    if p == ps {
                        let cd = cd.clone();
                        let wd = wd.clone();
                        Some(Box::new(move || {
                            if std::thread::current().id() == caller {
                                cd.fetch_add(1, Ordering::SeqCst);
                            } else {
                                wd.fetch_add(1, Ordering::SeqCst);
                            }
                        }))
                    } else {
                        None
                    }
                }));
            }
            let (in_tx, in_rx) = mpsc::sync_channel::<()>(1);
            let (go_tx, go_rx) = mpsc::sync_channel::<()>(1);
            {
                let ps = p_sym.clone();
                let itx = Arc::new(Mutex::new(Some(in_tx)));
                let grx = Arc::new(Mutex::new(Some(go_rx)));
                *AFTER_RECYCLE_HOOK.lock().unwrap() = Some(Arc::new(move |p| {
                    if p == ps {
                        if let Some(tx) = itx.lock().unwrap().take() {
                            let _ = tx.send(());
                        }
                        let rx = grx.lock().unwrap().take();
                        if let Some(rx) = rx {
                            let _ = rx.recv_timeout(Duration::from_secs(3));
                        }
                    }
                }));
            }
            let sym_res = std::thread::scope(|scope| {
                let t = scope.spawn(|| {
                    let _limit =
                        crate::ReadDeadline::enter(Instant::now() + Duration::from_millis(30));
                    PolicyStore::new(&sym).read_existing("ws")
                });
                in_rx.recv_timeout(Duration::from_secs(2)).unwrap();
                let r = t.join().unwrap();
                go_tx.send(()).unwrap();
                r
            });
            reset_test_hooks();
            assert_eq!(sym_res, Err(StoreError::LockBusy));
            assert_no_owner_and_retry1_ok(
                &real,
                phys,
                LocalAccessLevel::FullLocal,
                "after_recycle",
            );
            READERS.await_no_retiring();
            assert_eq!(caller_drops.load(Ordering::SeqCst), 0);
            assert_eq!(worker_drops.load(Ordering::SeqCst), 1);
            assert!(
                !READERS
                    .state
                    .lock()
                    .unwrap()
                    .by_logical
                    .contains_key(&p_sym)
            );
        }

        // (2) Expire BEFORE worker delivery (read_pool.rs BEFORE_DELIVER_HOOK) on cold sole read.
        {
            let real = root.path().join("r2_before_deliver");
            let sym = root.path().join("s2_before_deliver");
            seed(&real, LocalAccessLevel::RestrictedLocal);
            std::os::unix::fs::symlink(&real, &sym).unwrap();
            let p_sym = sym.join("project-runtime/bot-access.sqlite");
            let phys = database_identity(&real.join("project-runtime/bot-access.sqlite")).unwrap();

            let caller_drops = Arc::new(AtomicUsize::new(0));
            let worker_drops = Arc::new(AtomicUsize::new(0));
            {
                let cd = caller_drops.clone();
                let wd = worker_drops.clone();
                let ps = p_sym.clone();
                *DROP_HOOK_FACTORY.lock().unwrap() = Some(Box::new(move |p| {
                    if p == ps {
                        let cd = cd.clone();
                        let wd = wd.clone();
                        Some(Box::new(move || {
                            if std::thread::current().id() == caller {
                                cd.fetch_add(1, Ordering::SeqCst);
                            } else {
                                wd.fetch_add(1, Ordering::SeqCst);
                            }
                        }))
                    } else {
                        None
                    }
                }));
            }
            let (in_tx, in_rx) = mpsc::sync_channel::<()>(1);
            let (go_tx, go_rx) = mpsc::sync_channel::<()>(1);
            *crate::sqlite_file::read_pool::BEFORE_DELIVER_HOOK
                .lock()
                .unwrap() = Some(Box::new(move || {
                let _ = in_tx.send(());
                let _ = go_rx.recv_timeout(Duration::from_secs(3));
            }));
            let sym_res = std::thread::scope(|scope| {
                let t = scope.spawn(|| {
                    let _limit =
                        crate::ReadDeadline::enter(Instant::now() + Duration::from_millis(30));
                    PolicyStore::new(&sym).read_existing("ws")
                });
                in_rx.recv_timeout(Duration::from_secs(2)).unwrap();
                let r = t.join().unwrap();
                go_tx.send(()).unwrap();
                r
            });
            reset_test_hooks();
            assert_eq!(sym_res, Err(StoreError::LockBusy));
            assert_no_owner_and_retry1_ok(
                &real,
                phys,
                LocalAccessLevel::RestrictedLocal,
                "before_deliver",
            );
            READERS.await_no_retiring();
            assert_eq!(caller_drops.load(Ordering::SeqCst), 0);
            assert_eq!(worker_drops.load(Ordering::SeqCst), 1);
            assert!(
                !READERS
                    .state
                    .lock()
                    .unwrap()
                    .by_logical
                    .contains_key(&p_sym)
            );
        }

        // (3) Expire AFTER worker delivery, BEFORE caller adoption (read_pool.rs BEFORE_ADOPT_HOOK).
        {
            let real = root.path().join("r3_before_adopt");
            let sym = root.path().join("s3_before_adopt");
            seed(&real, LocalAccessLevel::SessionLocal);
            std::os::unix::fs::symlink(&real, &sym).unwrap();
            let p_sym = sym.join("project-runtime/bot-access.sqlite");
            let phys = database_identity(&real.join("project-runtime/bot-access.sqlite")).unwrap();

            let (in_tx, in_rx) = mpsc::sync_channel::<()>(1);
            let (go_tx, go_rx) = mpsc::sync_channel::<()>(1);
            let d3 = Instant::now() + Duration::from_millis(35);
            *crate::sqlite_file::read_pool::BEFORE_ADOPT_HOOK
                .lock()
                .unwrap() = Some(Box::new(move || {
                let _ = in_tx.send(());
                let _ = go_rx.recv_timeout(Duration::from_secs(3));
            }));
            let sym_res = std::thread::scope(|scope| {
                let t = scope.spawn(|| {
                    let _limit = crate::ReadDeadline::enter(d3);
                    PolicyStore::new(&sym).read_existing("ws")
                });
                in_rx.recv_timeout(Duration::from_secs(2)).unwrap();
                std::thread::sleep(
                    d3.saturating_duration_since(Instant::now()) + Duration::from_millis(5),
                );
                go_tx.send(()).unwrap();
                t.join().unwrap()
            });
            reset_test_hooks();
            assert_eq!(sym_res, Err(StoreError::LockBusy));
            assert_no_owner_and_retry1_ok(
                &real,
                phys,
                LocalAccessLevel::SessionLocal,
                "before_adopt",
            );
            READERS.await_no_retiring();
            assert!(
                !READERS
                    .state
                    .lock()
                    .unwrap()
                    .by_logical
                    .contains_key(&p_sym)
            );
        }

        // (4) Expire AFTER read_pool::execute returns, BEFORE READERS.promote_active (zero post-check window).
        {
            let real = root.path().join("r4_before_promote");
            let sym = root.path().join("s4_before_promote");
            seed(&real, LocalAccessLevel::AskBeforeLocal);
            std::os::unix::fs::symlink(&real, &sym).unwrap();
            let p_sym = sym.join("project-runtime/bot-access.sqlite");
            let phys = database_identity(&real.join("project-runtime/bot-access.sqlite")).unwrap();

            let (in_tx, in_rx) = mpsc::sync_channel::<()>(1);
            let (go_tx, go_rx) = mpsc::sync_channel::<()>(1);
            let d4 = Instant::now() + Duration::from_millis(35);
            {
                let ps = p_sym.clone();
                let itx = Arc::new(Mutex::new(Some(in_tx)));
                let grx = Arc::new(Mutex::new(Some(go_rx)));
                *BEFORE_PROMOTE_HOOK.lock().unwrap() = Some(Arc::new(move |p| {
                    if p == ps {
                        if let Some(tx) = itx.lock().unwrap().take() {
                            let _ = tx.send(());
                        }
                        let rx = grx.lock().unwrap().take();
                        if let Some(rx) = rx {
                            let _ = rx.recv_timeout(Duration::from_secs(3));
                        }
                    }
                }));
            }
            let sym_res = std::thread::scope(|scope| {
                let t = scope.spawn(|| {
                    let _limit = crate::ReadDeadline::enter(d4);
                    PolicyStore::new(&sym).read_existing("ws")
                });
                in_rx.recv_timeout(Duration::from_secs(2)).unwrap();
                std::thread::sleep(
                    d4.saturating_duration_since(Instant::now()) + Duration::from_millis(5),
                );
                go_tx.send(()).unwrap();
                t.join().unwrap()
            });
            reset_test_hooks();
            assert_eq!(sym_res, Err(StoreError::LockBusy));
            assert_no_owner_and_retry1_ok(
                &real,
                phys,
                LocalAccessLevel::AskBeforeLocal,
                "before_promote",
            );
            READERS.await_no_retiring();
            assert!(
                !READERS
                    .state
                    .lock()
                    .unwrap()
                    .by_logical
                    .contains_key(&p_sym)
            );
        }

        // (5) Late worker from expired Gen 1 CANNOT promote a failing successor Gen 2 at same path.
        {
            let real = root.path().join("r5_late_cannot_promote_gen2");
            let sym = root.path().join("s5_late_cannot_promote_gen2");
            seed(&real, LocalAccessLevel::FullLocal);
            std::os::unix::fs::symlink(&real, &sym).unwrap();
            let p_sym = sym.join("project-runtime/bot-access.sqlite");
            let phys = database_identity(&real.join("project-runtime/bot-access.sqlite")).unwrap();

            let (in_tx, in_rx) = mpsc::sync_channel::<()>(1);
            let (go_tx, go_rx) = mpsc::sync_channel::<()>(1);
            *crate::sqlite_file::read_pool::BEFORE_DELIVER_HOOK
                .lock()
                .unwrap() = Some(Box::new(move || {
                let _ = in_tx.send(());
                let _ = go_rx.recv_timeout(Duration::from_secs(3));
            }));
            let (gen1_res, gen2_res) = std::thread::scope(|scope| {
                let t1 = scope.spawn(|| {
                    let _limit =
                        crate::ReadDeadline::enter(Instant::now() + Duration::from_millis(25));
                    PolicyStore::new(&sym).read_existing("ws")
                });
                in_rx.recv_timeout(Duration::from_secs(2)).unwrap();
                let r1 = t1.join().unwrap();
                // Gen 1 caller returned LockBusy; now Gen 2 starts on the SAME sym with a failing ws.
                let t2 = scope.spawn(|| {
                    let _limit =
                        crate::ReadDeadline::enter(Instant::now() + Duration::from_secs(2));
                    PolicyStore::new(&sym).read_existing("ws-missing")
                });
                // Release Gen 1's late worker; Gen 1 must NOT promote Gen 1 or Gen 2.
                go_tx.send(()).unwrap();
                (r1, t2.join().unwrap())
            });
            reset_test_hooks();
            assert_eq!(gen1_res, Err(StoreError::LockBusy));
            assert_eq!(gen2_res, Err(StoreError::NotFound));
            assert_no_owner_and_retry1_ok(
                &real,
                phys,
                LocalAccessLevel::FullLocal,
                "late_gen1_vs_gen2",
            );
            READERS.await_no_retiring();
            assert!(
                !READERS
                    .state
                    .lock()
                    .unwrap()
                    .by_logical
                    .contains_key(&p_sym)
            );
        }
    }

    #[test]
    #[cfg(unix)]
    fn r3_f1_same_gen_siblings_all_fail_zero_conn_one_succeeds_and_receiver_cancel() {
        let _guard = REGISTRY_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        READERS.await_no_retiring();
        reset_test_hooks();
        let root = tempfile::tempdir().unwrap();

        // (A) Same-gen sibling all-fail: C1 expires pre-adoption after recycle, C2 borrows the
        //     recycled Reader and fails NotFound (destroying Reader -> idle=0). Must auto-retire
        //     with zero physical poison and real succeeding on Retry 1!
        {
            let real = root.path().join("r_all_fail");
            let sym = root.path().join("s_all_fail");
            seed(&real, LocalAccessLevel::RestrictedLocal);
            std::os::unix::fs::symlink(&real, &sym).unwrap();
            let p_sym = sym.join("project-runtime/bot-access.sqlite");
            let phys = database_identity(&real.join("project-runtime/bot-access.sqlite")).unwrap();

            let (in_tx, in_rx) = mpsc::sync_channel::<()>(1);
            let (go_tx, go_rx) = mpsc::sync_channel::<()>(1);
            let d1 = Instant::now() + Duration::from_millis(45);
            *crate::sqlite_file::read_pool::BEFORE_ADOPT_HOOK
                .lock()
                .unwrap() = Some(Box::new(move || {
                let _ = in_tx.send(());
                let _ = go_rx.recv_timeout(Duration::from_secs(3));
            }));
            let (c1_res, c2_res) = std::thread::scope(|scope| {
                let t1 = scope.spawn(|| {
                    let _limit = crate::ReadDeadline::enter(d1);
                    PolicyStore::new(&sym).read_existing("ws")
                });
                in_rx.recv_timeout(Duration::from_secs(2)).unwrap();
                let r2 = PolicyStore::new(&sym).read_existing("ws-missing");
                std::thread::sleep(
                    d1.saturating_duration_since(Instant::now()) + Duration::from_millis(5),
                );
                go_tx.send(()).unwrap();
                (t1.join().unwrap(), r2)
            });
            reset_test_hooks();
            assert_eq!(c1_res, Err(StoreError::LockBusy));
            assert_eq!(c2_res, Err(StoreError::NotFound));
            assert_eq!(
                PolicyStore::new(&real)
                    .read_existing("ws")
                    .unwrap()
                    .access_level,
                LocalAccessLevel::RestrictedLocal
            );
            READERS.await_no_retiring();
            let reg = READERS.state.lock().unwrap();
            assert!(!reg.by_logical.contains_key(&p_sym));
            let owner = *reg.by_physical.get(&phys).unwrap();
            assert_eq!(
                reg.entries.get(&owner).unwrap().logical,
                real.join("project-runtime/bot-access.sqlite")
            );
        }

        // (B) Same-gen sibling one-succeeds: C1 expires pre-adoption, C2 succeeds within D2 ->
        //     C1 settles only itself (LockBusy); C2 promotes Active(phys); real sees VersionChanged.
        {
            let real = root.path().join("r_one_ok");
            let sym = root.path().join("s_one_ok");
            seed(&real, LocalAccessLevel::SessionLocal);
            std::os::unix::fs::symlink(&real, &sym).unwrap();
            let p_sym = sym.join("project-runtime/bot-access.sqlite");
            let phys = database_identity(&real.join("project-runtime/bot-access.sqlite")).unwrap();

            let (in_tx, in_rx) = mpsc::sync_channel::<()>(1);
            let (go_tx, go_rx) = mpsc::sync_channel::<()>(1);
            let d1 = Instant::now() + Duration::from_millis(45);
            *crate::sqlite_file::read_pool::BEFORE_ADOPT_HOOK
                .lock()
                .unwrap() = Some(Box::new(move || {
                let _ = in_tx.send(());
                let _ = go_rx.recv_timeout(Duration::from_secs(3));
            }));
            let (c1_res, c2_res) = std::thread::scope(|scope| {
                let t1 = scope.spawn(|| {
                    let _limit = crate::ReadDeadline::enter(d1);
                    PolicyStore::new(&sym).read_existing("ws")
                });
                in_rx.recv_timeout(Duration::from_secs(2)).unwrap();
                // C2 runs on the SAME Reserving generation and adopts within its own deadline!
                let r2 = PolicyStore::new(&sym).read_existing("ws");
                std::thread::sleep(
                    d1.saturating_duration_since(Instant::now()) + Duration::from_millis(5),
                );
                go_tx.send(()).unwrap();
                (t1.join().unwrap(), r2)
            });
            reset_test_hooks();
            assert_eq!(c1_res, Err(StoreError::LockBusy));
            assert_eq!(c2_res.unwrap().access_level, LocalAccessLevel::SessionLocal);
            {
                let reg = READERS.state.lock().unwrap();
                let id = *reg.by_logical.get(&p_sym).unwrap();
                assert_eq!(reg.entries.get(&id).unwrap().phase, Phase::Active(phys));
            }
            assert_eq!(
                PolicyStore::new(&real).read_existing("ws"),
                Err(StoreError::VersionChanged)
            );
            READERS.await_no_retiring();
        }

        // (C) Receiver cancellation (Request::cancel -> Failure::Cancelled) on saturated cold
        //     Reserving pool when in-flight readers all fail: neither promotes; real recovers Retry 1.
        {
            let real = root.path().join("r_cancel_fail");
            let sym = root.path().join("s_cancel_fail");
            seed(&real, LocalAccessLevel::FullLocal);
            std::os::unix::fs::symlink(&real, &sym).unwrap();
            let p_sym = sym.join("project-runtime/bot-access.sqlite");
            let phys = database_identity(&real.join("project-runtime/bot-access.sqlite")).unwrap();

            let (in_tx, in_rx) = mpsc::sync_channel::<()>(POLICY_POOL_SLOTS);
            let gates: Vec<_> = (0..POLICY_POOL_SLOTS)
                .map(|_| mpsc::sync_channel::<()>(1))
                .collect();
            let (txs, rxs): (Vec<_>, Vec<_>) = gates.into_iter().unzip();
            let rxs = Arc::new(Mutex::new(rxs));
            {
                let ps = p_sym.clone();
                let itx = in_tx.clone();
                let rxs = rxs.clone();
                *AFTER_BIND_HOOK.lock().unwrap() = Some(Arc::new(move |p| {
                    if p == ps {
                        let rx = rxs.lock().unwrap().pop();
                        if let Some(rx) = rx {
                            let _ = itx.send(());
                            let _ = rx.recv_timeout(Duration::from_secs(3));
                        }
                    }
                }));
            }
            let (cancel_res, results) = std::thread::scope(|scope| {
                let handles: Vec<_> = (0..POLICY_POOL_SLOTS)
                    .map(|_| {
                        scope.spawn(|| {
                            let _limit =
                                crate::ReadDeadline::enter(Instant::now() + Duration::from_secs(2));
                            PolicyStore::new(&sym).read_existing("ws-missing")
                        })
                    })
                    .collect();
                for _ in 0..POLICY_POOL_SLOTS {
                    in_rx.recv_timeout(Duration::from_secs(2)).unwrap();
                }
                let pool = readers(&p_sym).unwrap();
                let req = pool
                    .request(Instant::now() + Duration::from_secs(2))
                    .unwrap();
                let cancelled = std::thread::scope(|inner| {
                    let t_cancel = inner.spawn(|| req.wait());
                    std::thread::sleep(Duration::from_millis(5));
                    req.cancel();
                    t_cancel.join().unwrap()
                });
                drop(req);
                drop(pool);
                for tx in txs {
                    tx.send(()).unwrap();
                }
                let res: Vec<_> = handles.into_iter().map(|h| h.join().unwrap()).collect();
                (cancelled, res)
            });
            reset_test_hooks();
            assert!(matches!(cancel_res, Err(Failure::Cancelled)));
            for r in results {
                assert_eq!(r, Err(StoreError::NotFound));
            }
            assert_eq!(
                PolicyStore::new(&real)
                    .read_existing("ws")
                    .unwrap()
                    .access_level,
                LocalAccessLevel::FullLocal
            );
            READERS.await_no_retiring();
            let reg = READERS.state.lock().unwrap();
            assert!(!reg.by_logical.contains_key(&p_sym));
            let owner = *reg.by_physical.get(&phys).unwrap();
            assert_eq!(
                reg.entries.get(&owner).unwrap().logical,
                real.join("project-runtime/bot-access.sqlite")
            );
        }
    }

    #[test]
    #[cfg(unix)]
    fn r3_f3b_policy_stale_capture_vs_real_replacement_bidirectional_control() {
        let _guard = REGISTRY_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        READERS.await_no_retiring();
        reset_test_hooks();
        let root = tempfile::tempdir().unwrap();
        let live = root.path().join("live");
        let next = root.path().join("next");
        let third = root.path().join("third");
        seed(&live, LocalAccessLevel::FullLocal);
        seed(&next, LocalAccessLevel::RestrictedLocal);
        seed(&third, LocalAccessLevel::SessionLocal);
        let p_live = live.join("project-runtime/bot-access.sqlite");

        // Direction 1 (Stale capture): T1 captures P1 pre-bind, pauses; disk replaces P1 -> P2;
        // T2 binds & promotes Active(P2) on gen_id; T1 wakes with stale P1 while disk is STILL P2.
        // T1 MUST NOT retire/close gen_id!
        let (t1_in_tx, t1_in_rx) = mpsc::sync_channel::<()>(1);
        let (t1_go_tx, t1_go_rx) = mpsc::sync_channel::<()>(1);
        let calls = Arc::new(AtomicUsize::new(0));
        {
            let pl = p_live.clone();
            let c = calls.clone();
            let itx = Arc::new(Mutex::new(Some(t1_in_tx)));
            let grx = Arc::new(Mutex::new(Some(t1_go_rx)));
            *BEFORE_BIND_HOOK.lock().unwrap() = Some(Arc::new(move |p| {
                if p == pl && c.fetch_add(1, Ordering::SeqCst) == 0 {
                    if let Some(tx) = itx.lock().unwrap().take() {
                        let _ = tx.send(());
                    }
                    let rx = grx.lock().unwrap().take();
                    if let Some(rx) = rx {
                        let _ = rx.recv_timeout(Duration::from_secs(3));
                    }
                }
            }));
        }
        let (t1_res, t2_res, gen_id, p2) = std::thread::scope(|scope| {
            let t1 = scope.spawn(|| {
                let _limit = crate::ReadDeadline::enter(Instant::now() + Duration::from_secs(2));
                PolicyStore::new(&live).read_existing("ws")
            });
            t1_in_rx.recv_timeout(Duration::from_secs(2)).unwrap();
            fs::rename(&live, root.path().join("old1")).unwrap();
            fs::rename(&next, &live).unwrap();
            let p2 = database_identity(&p_live).unwrap();
            let r2 = PolicyStore::new(&live).read_existing("ws");
            let gen_id = *READERS
                .state
                .lock()
                .unwrap()
                .by_logical
                .get(&p_live)
                .unwrap();
            t1_go_tx.send(()).unwrap();
            (t1.join().unwrap(), r2, gen_id, p2)
        });
        reset_test_hooks();
        assert_eq!(
            t2_res.unwrap().access_level,
            LocalAccessLevel::RestrictedLocal
        );
        assert_eq!(t1_res, Err(StoreError::VersionChanged));
        {
            let reg = READERS.state.lock().unwrap();
            assert_eq!(reg.by_logical.get(&p_live), Some(&gen_id));
            assert_eq!(reg.by_physical.get(&p2), Some(&gen_id));
            assert_eq!(reg.entries.get(&gen_id).unwrap().phase, Phase::Active(p2));
        }

        // Direction 2 (Genuine replacement control): disk now replaces P2 -> P3; next read retires
        // gen_id (P2) and immediately serves SessionLocal from new Gen (P3)!
        fs::rename(&live, root.path().join("old2")).unwrap();
        fs::rename(&third, &live).unwrap();
        let p3 = database_identity(&p_live).unwrap();
        let r3 = PolicyStore::new(&live).read_existing("ws").unwrap();
        assert_eq!(r3.access_level, LocalAccessLevel::SessionLocal);
        READERS.await_no_retiring();
        {
            let reg = READERS.state.lock().unwrap();
            let gen2 = *reg.by_logical.get(&p_live).unwrap();
            assert_ne!(gen2, gen_id);
            assert_eq!(reg.by_physical.get(&p3), Some(&gen2));
            assert!(!reg.by_physical.contains_key(&p2));
            assert_eq!(reg.entries.get(&gen2).unwrap().phase, Phase::Active(p3));
        }
    }

    #[test]
    #[cfg(unix)]
    fn r3_unreached_branches_p04b_p05b_p06b_old_gen_callback_and_p12a_stable_alias_receipt() {
        let _guard = REGISTRY_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        READERS.await_no_retiring();
        reset_test_hooks();
        let caller = std::thread::current().id();
        let root = tempfile::tempdir().unwrap();

        // 1. p04a + p04b (with explicit by_physical & workers delta == 0, plus another alias recovery
        //    after leaf profile.json symlink failure!)
        {
            let real_a = root.path().join("p04a_real");
            let bad_db = root.path().join("p04a_bad_db");
            seed(&real_a, LocalAccessLevel::FullLocal);
            fs::create_dir_all(bad_db.join("project-runtime")).unwrap();
            fs::create_dir_all(bad_db.join("projects/ws")).unwrap();
            fs::write(
                bad_db.join("projects/ws/profile.json"),
                br#"{"workspaceId":"ws","displayName":"Test","agentConversationId":"conv","avatar":{}}"#,
            )
            .unwrap();
            let p_real_a = real_a.join("project-runtime/bot-access.sqlite");
            let p_bad_db = bad_db.join("project-runtime/bot-access.sqlite");
            let phys_a = database_identity(&p_real_a).unwrap();
            std::os::unix::fs::symlink(&p_real_a, &p_bad_db).unwrap();

            let workers_before = total_workers_in_registry();
            assert_eq!(
                PolicyStore::new(&bad_db).read_existing("ws"),
                Err(StoreError::PolicyUnavailable)
            );
            READERS.await_no_retiring();
            {
                let reg = READERS.state.lock().unwrap();
                assert!(!reg.by_logical.contains_key(&p_bad_db));
                assert!(!reg.by_physical.contains_key(&phys_a));
            }
            assert_eq!(total_workers_in_registry(), workers_before);
            assert_eq!(
                PolicyStore::new(&real_a)
                    .read_existing("ws")
                    .unwrap()
                    .access_level,
                LocalAccessLevel::FullLocal
            );

            // p04b: leaf profile.json symlink on alias fails ReadFailed -> zero by_logical/by_physical/
            //       workers delta -> another alias (real_b) recovers immediately on Retry 1!
            let real_b = root.path().join("p04b_real");
            let sym_b = root.path().join("p04b_sym");
            seed(&real_b, LocalAccessLevel::RestrictedLocal);
            // Use a permitted home alias. A runtime subdir link would fail
            // earlier and never exercise the leaf profile check.
            std::os::unix::fs::symlink(&real_b, &sym_b).unwrap();
            fs::create_dir_all(real_b.join("projects/linked")).unwrap();
            std::os::unix::fs::symlink(
                real_b.join("projects/ws/profile.json"),
                sym_b.join("projects/linked/profile.json"),
            )
            .unwrap();
            let p_real_b = real_b.join("project-runtime/bot-access.sqlite");
            let p_sym_b = sym_b.join("project-runtime/bot-access.sqlite");
            let phys_b = database_identity(&p_real_b).unwrap();

            let workers_before_b = total_workers_in_registry();
            assert_eq!(
                PolicyStore::new(&sym_b).read_existing("linked"),
                Err(StoreError::ReadFailed)
            );
            READERS.await_no_retiring();
            {
                let reg = READERS.state.lock().unwrap();
                assert!(!reg.by_logical.contains_key(&p_sym_b));
                assert!(!reg.by_physical.contains_key(&phys_b));
            }
            assert_eq!(total_workers_in_registry(), workers_before_b);
            assert_eq!(
                PolicyStore::new(&real_b)
                    .read_existing("ws")
                    .unwrap()
                    .access_level,
                LocalAccessLevel::RestrictedLocal
            );
        }

        // 2. p05b: TRUE dual-barrier concurrent race BEFORE_BIND_HOOK + direct Retry 1 WITHOUT
        //    calling await_no_retiring()!
        {
            let real5 = root.path().join("p05b_real");
            let sym5 = root.path().join("p05b_sym");
            seed(&real5, LocalAccessLevel::SessionLocal);
            std::os::unix::fs::symlink(&real5, &sym5).unwrap();
            let p_real5 = real5.join("project-runtime/bot-access.sqlite");
            let p_sym5 = sym5.join("project-runtime/bot-access.sqlite");

            // Subcase 2a: Symmetric Barrier(2) race in BEFORE_BIND_HOOK.
            let barrier = Arc::new(std::sync::Barrier::new(2));
            {
                let b = barrier.clone();
                let pr = p_real5.clone();
                let ps = p_sym5.clone();
                *BEFORE_BIND_HOOK.lock().unwrap() = Some(Arc::new(move |p| {
                    if p == pr || p == ps {
                        b.wait();
                    }
                }));
            }
            let (r_res, s_res) = std::thread::scope(|scope| {
                let t1 = scope.spawn(|| PolicyStore::new(&real5).read_existing("ws"));
                let t2 = scope.spawn(|| PolicyStore::new(&sym5).read_existing("ws-missing"));
                (t1.join().unwrap(), t2.join().unwrap())
            });
            reset_test_hooks();
            match (&r_res, &s_res) {
                (Ok(p), Err(StoreError::VersionChanged)) => {
                    assert_eq!(p.access_level, LocalAccessLevel::SessionLocal);
                }
                (Err(StoreError::VersionChanged), Err(StoreError::NotFound)) => {
                    // Direct first legitimate retry WITHOUT await_no_retiring()!
                    assert_eq!(
                        PolicyStore::new(&real5)
                            .read_existing("ws")
                            .unwrap()
                            .access_level,
                        LocalAccessLevel::SessionLocal
                    );
                }
                other => panic!("unexpected p05b barrier race outcome: {other:?}"),
            }

            // Subcase 2b: Deterministic sym-wins race -> direct Retry 1 WITHOUT await_no_retiring().
            let real5b = root.path().join("p05b_det_real");
            let sym5b = root.path().join("p05b_det_sym");
            seed(&real5b, LocalAccessLevel::FullLocal);
            std::os::unix::fs::symlink(&real5b, &sym5b).unwrap();
            let p_sym5b = sym5b.join("project-runtime/bot-access.sqlite");
            let (in_tx, in_rx) = mpsc::sync_channel::<()>(1);
            let (go_tx, go_rx) = mpsc::sync_channel::<()>(1);
            {
                let ps = p_sym5b.clone();
                let itx = Arc::new(Mutex::new(Some(in_tx)));
                let grx = Arc::new(Mutex::new(Some(go_rx)));
                *AFTER_BIND_HOOK.lock().unwrap() = Some(Arc::new(move |p| {
                    if p == ps {
                        if let Some(tx) = itx.lock().unwrap().take() {
                            let _ = tx.send(());
                        }
                        let rx = grx.lock().unwrap().take();
                        if let Some(rx) = rx {
                            let _ = rx.recv_timeout(Duration::from_secs(2));
                        }
                    }
                }));
            }
            let (s_det, r_det) = std::thread::scope(|scope| {
                let ts = scope.spawn(|| {
                    let _limit =
                        crate::ReadDeadline::enter(Instant::now() + Duration::from_secs(2));
                    PolicyStore::new(&sym5b).read_existing("ws-missing")
                });
                in_rx.recv_timeout(Duration::from_secs(2)).unwrap();
                let rr = PolicyStore::new(&real5b).read_existing("ws");
                go_tx.send(()).unwrap();
                (ts.join().unwrap(), rr)
            });
            reset_test_hooks();
            assert_eq!(s_det, Err(StoreError::NotFound));
            assert_eq!(r_det, Err(StoreError::VersionChanged));
            // NO await_no_retiring(): immediate first legitimate retry on real5b MUST succeed!
            assert_eq!(
                PolicyStore::new(&real5b)
                    .read_existing("ws")
                    .unwrap()
                    .access_level,
                LocalAccessLevel::FullLocal
            );
        }

        // 3. p06b: REAL SQLite open + pause past deadline in BEFORE_RECYCLE_HOOK -> caller returns
        //    LockBusy while by_physical stays fenced -> spawn real (2s) -> release worker ->
        //    real succeeds on VERY FIRST try (NO await_no_retiring!) + verify real worker exit!
        {
            let real6 = root.path().join("p06b_real");
            let sym6 = root.path().join("p06b_sym");
            seed(&real6, LocalAccessLevel::RestrictedLocal);
            std::os::unix::fs::symlink(&real6, &sym6).unwrap();
            let p_sym6 = sym6.join("project-runtime/bot-access.sqlite");
            let phys6 =
                database_identity(&real6.join("project-runtime/bot-access.sqlite")).unwrap();

            let caller_drops = Arc::new(AtomicUsize::new(0));
            let worker_drops = Arc::new(AtomicUsize::new(0));
            {
                let cd = caller_drops.clone();
                let wd = worker_drops.clone();
                let ps = p_sym6.clone();
                *DROP_HOOK_FACTORY.lock().unwrap() = Some(Box::new(move |p| {
                    if p == ps {
                        let cd = cd.clone();
                        let wd = wd.clone();
                        Some(Box::new(move || {
                            if std::thread::current().id() == caller {
                                cd.fetch_add(1, Ordering::SeqCst);
                            } else {
                                wd.fetch_add(1, Ordering::SeqCst);
                            }
                        }))
                    } else {
                        None
                    }
                }));
            }
            let (in_tx, in_rx) = mpsc::sync_channel::<()>(1);
            let (go_tx, go_rx) = mpsc::sync_channel::<()>(1);
            {
                let ps = p_sym6.clone();
                let itx = Arc::new(Mutex::new(Some(in_tx)));
                let grx = Arc::new(Mutex::new(Some(go_rx)));
                *BEFORE_RECYCLE_HOOK.lock().unwrap() = Some(Arc::new(move |p| {
                    if p == ps {
                        if let Some(tx) = itx.lock().unwrap().take() {
                            let _ = tx.send(());
                        }
                        let rx = grx.lock().unwrap().take();
                        if let Some(rx) = rx {
                            let _ = rx.recv_timeout(Duration::from_secs(3));
                        }
                    }
                }));
            }
            let (sym6_res, real6_retry1) = std::thread::scope(|scope| {
                let ts = scope.spawn(|| {
                    let _limit =
                        crate::ReadDeadline::enter(Instant::now() + Duration::from_millis(25));
                    PolicyStore::new(&sym6).read_existing("ws")
                });
                in_rx.recv_timeout(Duration::from_secs(2)).unwrap();
                let sr = ts.join().unwrap();
                // Verify physical ownership stays held in Retiring(Some(phys6)) while worker paused!
                {
                    let reg = READERS.state.lock().unwrap();
                    assert!(!reg.by_logical.contains_key(&p_sym6));
                    let owner = *reg.by_physical.get(&phys6).expect("phys6 still fenced");
                    assert_eq!(
                        reg.entries.get(&owner).unwrap().phase,
                        Phase::Retiring(Some(phys6))
                    );
                }
                // Launch real6 Retry 1 (NO await_no_retiring) concurrently, then release worker!
                let tr = scope.spawn(|| {
                    let _limit =
                        crate::ReadDeadline::enter(Instant::now() + Duration::from_secs(2));
                    PolicyStore::new(&real6).read_existing("ws")
                });
                std::thread::sleep(Duration::from_millis(10));
                go_tx.send(()).unwrap();
                (sr, tr.join().unwrap())
            });
            reset_test_hooks();
            assert_eq!(sym6_res, Err(StoreError::LockBusy));
            assert_eq!(
                real6_retry1.unwrap().access_level,
                LocalAccessLevel::RestrictedLocal
            );
            READERS.await_no_retiring();
            assert_eq!(caller_drops.load(Ordering::SeqCst), 0);
            assert_eq!(worker_drops.load(Ordering::SeqCst), 1);
            assert!(
                !READERS
                    .state
                    .lock()
                    .unwrap()
                    .by_logical
                    .contains_key(&p_sym6)
            );
        }

        // 4. Old-generation mark_reaped callback colliding with new Active Gen 2 at same path.
        {
            let live = root.path().join("old_cb_live");
            let next = root.path().join("old_cb_next");
            seed(&live, LocalAccessLevel::FullLocal);
            seed(&next, LocalAccessLevel::SessionLocal);
            let p_live = live.join("project-runtime/bot-access.sqlite");

            let (drop_in_tx, drop_in_rx) = mpsc::sync_channel::<()>(1);
            let (drop_go_tx, drop_go_rx) = mpsc::sync_channel::<()>(1);
            let caller_drops = Arc::new(AtomicUsize::new(0));
            {
                let pl = p_live.clone();
                let itx = Arc::new(Mutex::new(Some(drop_in_tx)));
                let grx = Arc::new(Mutex::new(Some(drop_go_rx)));
                let cd = caller_drops.clone();
                *DROP_HOOK_FACTORY.lock().unwrap() = Some(Box::new(move |p| {
                    if p == pl {
                        let tx = itx.lock().unwrap().take()?;
                        let rx = grx.lock().unwrap().take()?;
                        let cd = cd.clone();
                        Some(Box::new(move || {
                            if std::thread::current().id() == caller {
                                cd.fetch_add(1, Ordering::SeqCst);
                            }
                            let _ = tx.send(());
                            let _ = rx.recv_timeout(Duration::from_secs(3));
                        }))
                    } else {
                        None
                    }
                }));
            }
            assert_eq!(
                PolicyStore::new(&live)
                    .read_existing("ws")
                    .unwrap()
                    .access_level,
                LocalAccessLevel::FullLocal
            );
            fs::rename(&live, root.path().join("old_cb_prev")).unwrap();
            fs::rename(&next, &live).unwrap();
            let phys2 = database_identity(&p_live).unwrap();
            assert_eq!(
                PolicyStore::new(&live)
                    .read_existing("ws")
                    .unwrap()
                    .access_level,
                LocalAccessLevel::SessionLocal
            );
            drop_in_rx.recv_timeout(Duration::from_secs(2)).unwrap();
            let gen2_id = *READERS
                .state
                .lock()
                .unwrap()
                .by_logical
                .get(&p_live)
                .unwrap();
            drop_go_tx.send(()).unwrap();
            reset_test_hooks();
            READERS.await_no_retiring();
            assert_eq!(caller_drops.load(Ordering::SeqCst), 0);
            {
                let reg = READERS.state.lock().unwrap();
                assert_eq!(reg.by_logical.get(&p_live), Some(&gen2_id));
                assert_eq!(reg.by_physical.get(&phys2), Some(&gen2_id));
                assert_eq!(
                    reg.entries.get(&gen2_id).unwrap().phase,
                    Phase::Active(phys2)
                );
            }
            assert_eq!(
                PolicyStore::new(&live)
                    .read_existing("ws")
                    .unwrap()
                    .access_level,
                LocalAccessLevel::SessionLocal
            );
        }

        // 5. p12a: Stable symlink alias 4-slot saturated write receipt independence (exercising HeldSlots).
        {
            let real12 = root.path().join("p12a_real");
            let sym12 = root.path().join("p12a_sym");
            seed(&real12, LocalAccessLevel::AskBeforeLocal);
            std::os::unix::fs::symlink(&real12, &sym12).unwrap();
            let p_sym12 = sym12.join("project-runtime/bot-access.sqlite");
            let store_sym = PolicyStore::new(&sym12);

            assert_eq!(
                store_sym.read_existing("ws").unwrap().access_level,
                LocalAccessLevel::AskBeforeLocal
            );
            let loans = hold_all_slots(&p_sym12);
            assert_eq!(store_sym.read_existing("ws"), Err(StoreError::LockBusy));
            let updated = store_sym
                .update_existing(
                    "ws",
                    1,
                    LocalAccessLevel::RestrictedLocal,
                    "2026-12-27T00:00:00Z",
                )
                .unwrap();
            assert_eq!(updated.revision, 2);
            assert_eq!(updated.access_level, LocalAccessLevel::RestrictedLocal);
            assert_eq!(
                store_sym.update_existing("ws", 1, LocalAccessLevel::FullLocal, "stale"),
                Err(PolicyUpdateError::Conflict(updated.clone()))
            );
            // Independent cold SQLite read on real12 confirms persisted rev=2.
            let cold_db = Connection::open_with_flags(
                real12.join("project-runtime/bot-access.sqlite"),
                rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
            )
            .unwrap();
            let (cold_rev, cold_level): (i64, String) = cold_db
                .query_row(
                    "SELECT revision, accessLevel FROM access_policy WHERE workspaceId='ws' ORDER BY revision DESC LIMIT 1",
                    [],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .unwrap();
            assert_eq!((cold_rev, cold_level.as_str()), (2, "restricted_local"));
            drop(loans);
            assert_eq!(store_sym.read_existing("ws").unwrap(), updated);
        }
    }

    struct PolicyProofHookGuard;
    impl Drop for PolicyProofHookGuard {
        fn drop(&mut self) {
            reset_test_hooks();
            *BEFORE_ROUTE_LOCK_HOOK
                .lock()
                .unwrap_or_else(|e| e.into_inner()) = None;
            *AFTER_ROUTE_POOL_CHECK_HOOK
                .lock()
                .unwrap_or_else(|e| e.into_inner()) = None;
            *BEFORE_ENTER_ATTEMPT_LOCK_HOOK
                .lock()
                .unwrap_or_else(|e| e.into_inner()) = None;
            *BEFORE_BIND_LOCK_HOOK
                .lock()
                .unwrap_or_else(|e| e.into_inner()) = None;
            *AFTER_PROMOTE_POOL_CHECK_HOOK
                .lock()
                .unwrap_or_else(|e| e.into_inner()) = None;
            *ON_BIND_WAIT_RETIRING_HOOK
                .lock()
                .unwrap_or_else(|e| e.into_inner()) = None;
        }
    }

    #[test]
    fn sce5_1_policy_route_post_lock_expiry_must_not_evict_or_mutate() {
        let _guard = REGISTRY_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let _hooks = PolicyProofHookGuard;
        clear_registry_for_isolated_check();
        let root = tempfile::tempdir().unwrap();

        let mut homes = Vec::with_capacity(MAX_POLICY_ROOTS);
        for i in 0..MAX_POLICY_ROOTS {
            let h = root.path().join(format!("r_{i:02}"));
            seed(&h, LocalAccessLevel::FullLocal);
            assert_eq!(
                PolicyStore::new(&h).read_existing("ws").unwrap().revision,
                1
            );
            homes.push(h);
        }
        let victim_path = homes[0].join("project-runtime/bot-access.sqlite");
        let stats_before = READERS.stats();
        assert_eq!(stats_before.0, MAX_POLICY_ROOTS);
        assert_eq!(stats_before.3, 0);

        let r65 = root.path().join("r_65");
        seed(&r65, LocalAccessLevel::RestrictedLocal);
        let p65 = r65.join("project-runtime/bot-access.sqlite");
        let d = Instant::now() + Duration::from_millis(20);
        {
            let target = p65.clone();
            *BEFORE_ROUTE_LOCK_HOOK.lock().unwrap() = Some(Arc::new(move |p| {
                if p == target {
                    let left = d.saturating_duration_since(Instant::now());
                    std::thread::sleep(left + Duration::from_millis(5));
                }
            }));
        }
        let res = {
            let _limit = crate::ReadDeadline::enter(d);
            PolicyStore::new(&r65).read_existing("ws")
        };
        let victim_survived = READERS
            .state
            .lock()
            .unwrap()
            .by_logical
            .contains_key(&victim_path);
        let stats_after = READERS.stats();
        eprintln!(
            "SCE5_1_OBS res={res:?} victim_survived={victim_survived} stats_before={stats_before:?} stats_after={stats_after:?}"
        );
        assert_eq!(res, Err(StoreError::LockBusy));
        assert!(
            victim_survived && stats_after.4 == stats_before.4 && stats_after.3 == 0,
            "S-CE-5.1 REPRODUCED: post-lock expired route_until_inner evicted healthy LRU root or mutated registry! victim_survived={victim_survived}, before={stats_before:?}, after={stats_after:?}"
        );

        // Negative Control: already expired before route_until_inner -> zero eviction/mutation.
        *BEFORE_ROUTE_LOCK_HOOK.lock().unwrap() = None;
        let neg = {
            let _limit = crate::ReadDeadline::enter(Instant::now());
            PolicyStore::new(&r65).read_existing("ws")
        };
        assert_eq!(neg, Err(StoreError::LockBusy));
        clear_registry_for_isolated_check();
    }

    #[test]
    fn sce5_2_policy_bind_physical_post_lock_expiry_must_not_reserve_physical() {
        let _guard = REGISTRY_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let _hooks = PolicyProofHookGuard;
        clear_registry_for_isolated_check();
        let root = tempfile::tempdir().unwrap();
        let home = root.path().join("sce5_2_home");
        seed(&home, LocalAccessLevel::FullLocal);
        let p_db = home.join("project-runtime/bot-access.sqlite");
        let phys = database_identity(&p_db).unwrap();

        let d = Instant::now() + Duration::from_millis(25);
        let reserved_after_deadline = Arc::new(std::sync::atomic::AtomicBool::new(false));
        *BEFORE_BIND_LOCK_HOOK.lock().unwrap() = Some(Arc::new(move |k| {
            if k == phys {
                let left = d.saturating_duration_since(Instant::now());
                std::thread::sleep(left + Duration::from_millis(5));
            }
        }));
        {
            let target = p_db.clone();
            let flag = reserved_after_deadline.clone();
            *AFTER_BIND_HOOK.lock().unwrap() = Some(Arc::new(move |p| {
                if p == target
                    && READERS
                        .state
                        .lock()
                        .unwrap()
                        .by_physical
                        .contains_key(&phys)
                {
                    flag.store(true, Ordering::SeqCst);
                }
            }));
        }
        let res = {
            let _limit = crate::ReadDeadline::enter(d);
            PolicyStore::new(&home).read_existing("ws")
        };
        let reserved = reserved_after_deadline.load(Ordering::SeqCst);
        eprintln!("SCE5_2_OBS res={res:?} reserved_after_deadline={reserved}");
        assert_eq!(res, Err(StoreError::LockBusy));
        assert!(
            !reserved,
            "S-CE-5.2 REPRODUCED: bind_physical inserted by_physical/reserved_physical AFTER deadline expired before READERS.state lock"
        );
        clear_registry_for_isolated_check();
    }

    #[test]
    fn sce5_3_policy_promote_active_post_nested_lock_expiry_must_not_adopt() {
        let _guard = REGISTRY_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let _hooks = PolicyProofHookGuard;
        clear_registry_for_isolated_check();
        let caller = std::thread::current().id();
        let root = tempfile::tempdir().unwrap();
        let home = root.path().join("sce5_3_home");
        seed(&home, LocalAccessLevel::FullLocal);
        let p_db = home.join("project-runtime/bot-access.sqlite");
        let phys = database_identity(&p_db).unwrap();

        // Case 1 (Cold sole read): pure monotonic deadline crossing (<= 30ms cap, ZERO
        // inter-thread wait under lock) right after nested entry.pool.check() succeeds inside
        // READERS.commit_attempt. Verify exact state AT RETURN INSTANT (before await_no_retiring)
        // plus caller_drops == 0 and worker_drops == 1.
        let caller_drops = Arc::new(AtomicUsize::new(0));
        let worker_drops = Arc::new(AtomicUsize::new(0));
        let (drop_in_tx, drop_in_rx) = mpsc::sync_channel::<()>(1);
        let (drop_go_tx, drop_go_rx) = mpsc::sync_channel::<()>(1);
        {
            let target = p_db.clone();
            let cd = caller_drops.clone();
            let wd = worker_drops.clone();
            let itx = Arc::new(Mutex::new(Some(drop_in_tx)));
            let grx = Arc::new(Mutex::new(Some(drop_go_rx)));
            *DROP_HOOK_FACTORY.lock().unwrap() = Some(Box::new(move |p| {
                if p == target {
                    let cd = cd.clone();
                    let wd = wd.clone();
                    let tx = itx.lock().unwrap().take();
                    let rx = grx.lock().unwrap().take();
                    Some(Box::new(move || {
                        if std::thread::current().id() == caller {
                            cd.fetch_add(1, Ordering::SeqCst);
                        } else {
                            wd.fetch_add(1, Ordering::SeqCst);
                        }
                        if let Some(tx) = tx {
                            let _ = tx.send(());
                        }
                        if let Some(rx) = rx {
                            let _ = rx.recv_timeout(Duration::from_secs(2));
                        }
                    }))
                } else {
                    None
                }
            }));
        }
        *AFTER_PROMOTE_POOL_CHECK_HOOK.lock().unwrap() = Some(Arc::new(move |k, deadline| {
            if k == phys {
                let left = deadline
                    .saturating_duration_since(Instant::now())
                    .min(Duration::from_millis(30));
                std::thread::sleep(left + Duration::from_millis(3));
            }
        }));
        let d = Instant::now() + Duration::from_millis(25);
        let res = {
            let _limit = crate::ReadDeadline::enter(d);
            PolicyStore::new(&home).read_existing("ws")
        };
        assert_eq!(
            res,
            Err(StoreError::LockBusy),
            "S-CE-5.3 REPRODUCED: commit_attempt returned Ok(policy) AFTER deadline expired across nested entry.pool.check() lock"
        );
        // State at return instant (BEFORE await_no_retiring): entry must already be
        // Phase::Retiring(Some(phys)), absent from by_logical, with 0 caller drops.
        drop_in_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert_eq!(caller_drops.load(Ordering::SeqCst), 0);
        {
            let reg = READERS.state.lock().unwrap();
            assert!(!reg.by_logical.contains_key(&p_db));
            let owner = *reg
                .by_physical
                .get(&phys)
                .expect("phys must remain fenced while retiring");
            assert_eq!(
                reg.entries.get(&owner).unwrap().phase,
                Phase::Retiring(Some(phys))
            );
        }
        drop_go_tx.send(()).unwrap();
        READERS.await_no_retiring();
        let active_after = READERS
            .state
            .lock()
            .unwrap()
            .by_physical
            .contains_key(&phys);
        let entries_after = READERS.stats().0;
        eprintln!(
            "SCE5_3_OBS case=cold res={res:?} active_after={active_after} entries_after={entries_after} caller_drops={} worker_drops={}",
            caller_drops.load(Ordering::SeqCst),
            worker_drops.load(Ordering::SeqCst)
        );
        assert!(
            !active_after && entries_after == 0,
            "S-CE-5.3 REPRODUCED: expired commit_attempt left Active/Reserving entry in registry (active={active_after}, entries={entries_after})"
        );
        assert_eq!(caller_drops.load(Ordering::SeqCst), 0);
        assert_eq!(worker_drops.load(Ordering::SeqCst), 1);

        // Case 2 (Warm Phase::Active read): post-nested-lock expiry in commit_attempt MUST
        // reject the read with LockBusy WITHOUT retiring or dropping the healthy Active pool.
        *AFTER_PROMOTE_POOL_CHECK_HOOK.lock().unwrap() = None;
        let warm_cd = Arc::new(AtomicUsize::new(0));
        let warm_wd = Arc::new(AtomicUsize::new(0));
        {
            let target = p_db.clone();
            let cd = warm_cd.clone();
            let wd = warm_wd.clone();
            *DROP_HOOK_FACTORY.lock().unwrap() = Some(Box::new(move |p| {
                if p == target {
                    let cd = cd.clone();
                    let wd = wd.clone();
                    Some(Box::new(move || {
                        if std::thread::current().id() == caller {
                            cd.fetch_add(1, Ordering::SeqCst);
                        } else {
                            wd.fetch_add(1, Ordering::SeqCst);
                        }
                    }))
                } else {
                    None
                }
            }));
        }
        assert_eq!(
            PolicyStore::new(&home)
                .read_existing("ws")
                .unwrap()
                .revision,
            1
        );
        let active_id = *READERS.state.lock().unwrap().by_logical.get(&p_db).unwrap();
        *AFTER_PROMOTE_POOL_CHECK_HOOK.lock().unwrap() = Some(Arc::new(move |k, deadline| {
            if k == phys {
                let left = deadline
                    .saturating_duration_since(Instant::now())
                    .min(Duration::from_millis(30));
                std::thread::sleep(left + Duration::from_millis(3));
            }
        }));
        let warm_res = {
            let _limit = crate::ReadDeadline::enter(Instant::now() + Duration::from_millis(25));
            PolicyStore::new(&home).read_existing("ws")
        };
        assert_eq!(warm_res, Err(StoreError::LockBusy));
        {
            let reg = READERS.state.lock().unwrap();
            assert_eq!(reg.by_logical.get(&p_db).copied(), Some(active_id));
            assert_eq!(reg.by_physical.get(&phys).copied(), Some(active_id));
            assert_eq!(
                reg.entries.get(&active_id).unwrap().phase,
                Phase::Active(phys)
            );
            assert!(reg.entries.get(&active_id).unwrap().has_no_owners());
        }
        assert_eq!(warm_cd.load(Ordering::SeqCst), 0);
        assert_eq!(warm_wd.load(Ordering::SeqCst), 0);
        *AFTER_PROMOTE_POOL_CHECK_HOOK.lock().unwrap() = None;
        assert_eq!(
            PolicyStore::new(&home)
                .read_existing("ws")
                .unwrap()
                .revision,
            1
        );
        assert_eq!(
            READERS.state.lock().unwrap().by_logical.get(&p_db).copied(),
            Some(active_id)
        );

        // Case 3 (Concurrent cold same-gen sibling): when Caller 1 expires in commit_attempt
        // while Caller 2 still owns the same Reserving entry, Caller 1 returns LockBusy without
        // retiring the entry and Caller 2 completes and promotes it to Active(phys).
        *DROP_HOOK_FACTORY.lock().unwrap() = None;
        clear_registry_for_isolated_check();
        let sib_cd = Arc::new(AtomicUsize::new(0));
        let sib_wd = Arc::new(AtomicUsize::new(0));
        {
            let target = p_db.clone();
            let cd = sib_cd.clone();
            let wd = sib_wd.clone();
            *DROP_HOOK_FACTORY.lock().unwrap() = Some(Box::new(move |p| {
                if p == target {
                    let cd = cd.clone();
                    let wd = wd.clone();
                    Some(Box::new(move || {
                        if std::thread::current().id() == caller {
                            cd.fetch_add(1, Ordering::SeqCst);
                        } else {
                            wd.fetch_add(1, Ordering::SeqCst);
                        }
                    }))
                } else {
                    None
                }
            }));
        }
        let (c2_in_tx, c2_in_rx) = mpsc::sync_channel::<()>(1);
        let (c2_go_tx, c2_go_rx) = mpsc::sync_channel::<()>(1);
        {
            let target = p_db.clone();
            let itx = Arc::new(Mutex::new(Some(c2_in_tx)));
            let grx = Arc::new(Mutex::new(Some(c2_go_rx)));
            *AFTER_BIND_HOOK.lock().unwrap() = Some(Arc::new(move |p| {
                if p == target
                    && let Some(tx) = itx.lock().unwrap().take()
                {
                    let _ = tx.send(());
                    if let Some(rx) = grx.lock().unwrap().take() {
                        let _ = rx.recv_timeout(Duration::from_secs(2));
                    }
                }
            }));
        }
        std::thread::scope(|scope| {
            let t2 = scope.spawn(|| {
                let _limit = crate::ReadDeadline::enter(Instant::now() + Duration::from_secs(2));
                PolicyStore::new(&home).read_existing("ws")
            });
            c2_in_rx.recv_timeout(Duration::from_secs(2)).unwrap();
            let shared_id = *READERS.state.lock().unwrap().by_logical.get(&p_db).unwrap();
            *AFTER_PROMOTE_POOL_CHECK_HOOK.lock().unwrap() = Some(Arc::new(move |k, deadline| {
                if k == phys {
                    let left = deadline
                        .saturating_duration_since(Instant::now())
                        .min(Duration::from_millis(30));
                    std::thread::sleep(left + Duration::from_millis(3));
                }
            }));
            let c1_res = {
                let _limit = crate::ReadDeadline::enter(Instant::now() + Duration::from_millis(25));
                PolicyStore::new(&home).read_existing("ws")
            };
            assert_eq!(c1_res, Err(StoreError::LockBusy));
            {
                let reg = READERS.state.lock().unwrap();
                assert_eq!(reg.by_logical.get(&p_db).copied(), Some(shared_id));
                assert_eq!(reg.entries.get(&shared_id).unwrap().phase, Phase::Reserving);
            }
            assert_eq!(sib_cd.load(Ordering::SeqCst), 0);
            assert_eq!(sib_wd.load(Ordering::SeqCst), 0);
            *AFTER_PROMOTE_POOL_CHECK_HOOK.lock().unwrap() = None;
            c2_go_tx.send(()).unwrap();
            assert_eq!(t2.join().unwrap().unwrap().revision, 1);
            let reg = READERS.state.lock().unwrap();
            assert_eq!(
                reg.entries.get(&shared_id).unwrap().phase,
                Phase::Active(phys)
            );
        });

        // Case 4 (Non-expired positive control): clean cold read promotes to Active(phys).
        *AFTER_BIND_HOOK.lock().unwrap() = None;
        *DROP_HOOK_FACTORY.lock().unwrap() = None;
        clear_registry_for_isolated_check();
        assert_eq!(
            PolicyStore::new(&home)
                .read_existing("ws")
                .unwrap()
                .revision,
            1
        );
        {
            let reg = READERS.state.lock().unwrap();
            let id = *reg.by_logical.get(&p_db).unwrap();
            assert_eq!(reg.entries.get(&id).unwrap().phase, Phase::Active(phys));
        }
        clear_registry_for_isolated_check();
    }

    #[test]
    fn r5_f08_policy_enter_attempt_and_active_route_post_lock_deadlines_and_closed_pool_retire() {
        let _guard = REGISTRY_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let _hooks = PolicyProofHookGuard;
        clear_registry_for_isolated_check();
        let root = tempfile::tempdir().unwrap();
        let home = root.path().join("r5_f08_home");
        seed(&home, LocalAccessLevel::FullLocal);
        let p_db = home.join("project-runtime/bot-access.sqlite");
        let phys = database_identity(&p_db).unwrap();

        // Part A: Cold Reserving expiry before READERS.state lock in enter_attempt must drop
        // pending_routes, insert zero active_callers/active_workers, and retire & reap cleanly.
        *BEFORE_ENTER_ATTEMPT_LOCK_HOOK.lock().unwrap() = Some(Arc::new(|_, deadline| {
            let left = deadline
                .saturating_duration_since(Instant::now())
                .min(Duration::from_millis(30));
            std::thread::sleep(left + Duration::from_millis(3));
        }));
        let cold_err = {
            let _limit = crate::ReadDeadline::enter(Instant::now() + Duration::from_millis(20));
            PolicyStore::new(&home).read_existing("ws")
        };
        assert_eq!(cold_err, Err(StoreError::LockBusy));
        READERS.await_no_retiring();
        let (entries, logical, by_phys, retiring, _) = READERS.stats();
        assert_eq!((entries, logical, by_phys, retiring), (0, 0, 0, 0));

        // Part B: Warm Active expiry before READERS.state lock in enter_attempt must remove
        // pending_routes without inserting active_callers/active_workers and keep Active intact.
        *BEFORE_ENTER_ATTEMPT_LOCK_HOOK.lock().unwrap() = None;
        assert_eq!(
            PolicyStore::new(&home)
                .read_existing("ws")
                .unwrap()
                .revision,
            1
        );
        let active_id = *READERS.state.lock().unwrap().by_logical.get(&p_db).unwrap();
        *BEFORE_ENTER_ATTEMPT_LOCK_HOOK.lock().unwrap() = Some(Arc::new(move |id, deadline| {
            if id == active_id {
                let left = deadline
                    .saturating_duration_since(Instant::now())
                    .min(Duration::from_millis(30));
                std::thread::sleep(left + Duration::from_millis(3));
            }
        }));
        let warm_enter_err = {
            let _limit = crate::ReadDeadline::enter(Instant::now() + Duration::from_millis(20));
            PolicyStore::new(&home).read_existing("ws")
        };
        assert_eq!(warm_enter_err, Err(StoreError::LockBusy));
        {
            let reg = READERS.state.lock().unwrap();
            let entry = reg.entries.get(&active_id).unwrap();
            assert_eq!(entry.phase, Phase::Active(phys));
            assert!(entry.pending_routes.is_empty());
            assert!(entry.active_callers.is_empty());
            assert!(entry.active_workers.is_empty());
        }
        *BEFORE_ENTER_ATTEMPT_LOCK_HOOK.lock().unwrap() = None;

        // Part C: Warm Active expiry across nested entry.pool.check() in route_until_inner must
        // return LockBusy without mutating clock, last_used, or pending_routes.
        let stats_before = READERS.stats();
        let last_used_before = READERS
            .state
            .lock()
            .unwrap()
            .entries
            .get(&active_id)
            .unwrap()
            .last_used;
        let target_p = p_db.clone();
        *AFTER_ROUTE_POOL_CHECK_HOOK.lock().unwrap() = Some(Arc::new(move |p, deadline| {
            if p == target_p {
                let left = deadline
                    .saturating_duration_since(Instant::now())
                    .min(Duration::from_millis(30));
                std::thread::sleep(left + Duration::from_millis(3));
            }
        }));
        let route_err = {
            let _limit = crate::ReadDeadline::enter(Instant::now() + Duration::from_millis(20));
            PolicyStore::new(&home).read_existing("ws")
        };
        assert_eq!(route_err, Err(StoreError::LockBusy));
        assert_eq!(READERS.stats(), stats_before);
        {
            let reg = READERS.state.lock().unwrap();
            let entry = reg.entries.get(&active_id).unwrap();
            assert_eq!(entry.phase, Phase::Active(phys));
            assert_eq!(entry.last_used, last_used_before);
            assert!(entry.pending_routes.is_empty());
        }
        *AFTER_ROUTE_POOL_CHECK_HOOK.lock().unwrap() = None;

        // Part D: Dead closed Active pool (e.g. closed by worker unwind while still registered)
        // is retired on route_until_inner hit and seamlessly replaced once reaped.
        clear_registry_for_isolated_check();
        let (drop_in_tx, drop_in_rx) = mpsc::sync_channel::<()>(1);
        let (drop_go_tx, drop_go_rx) = mpsc::sync_channel::<()>(1);
        {
            let target = p_db.clone();
            let itx = Arc::new(Mutex::new(Some(drop_in_tx)));
            let grx = Arc::new(Mutex::new(Some(drop_go_rx)));
            *DROP_HOOK_FACTORY.lock().unwrap() = Some(Box::new(move |p| {
                if p == target {
                    let tx = itx.lock().unwrap().take()?;
                    let rx = grx.lock().unwrap().take()?;
                    Some(Box::new(move || {
                        let _ = tx.send(());
                        let _ = rx.recv_timeout(Duration::from_secs(2));
                    }))
                } else {
                    None
                }
            }));
        }
        assert_eq!(
            PolicyStore::new(&home)
                .read_existing("ws")
                .unwrap()
                .revision,
            1
        );
        let (id1, dead_pool) = {
            let reg = READERS.state.lock().unwrap();
            let id = *reg.by_logical.get(&p_db).unwrap();
            (id, reg.entries.get(&id).unwrap().pool.clone())
        };
        dead_pool.close();
        drop_in_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        // id1 is still Phase::Active(phys) in by_logical, yet its underlying Pool is Closed.
        {
            let reg = READERS.state.lock().unwrap();
            assert_eq!(reg.by_logical.get(&p_db).copied(), Some(id1));
            assert_eq!(reg.entries.get(&id1).unwrap().phase, Phase::Active(phys));
        }
        let (wait_tx, wait_rx) = mpsc::sync_channel::<()>(1);
        {
            let wtx = Arc::new(Mutex::new(Some(wait_tx)));
            *ON_BIND_WAIT_RETIRING_HOOK.lock().unwrap() = Some(Arc::new(move || {
                if let Some(tx) = wtx.lock().unwrap_or_else(|e| e.into_inner()).take() {
                    let _ = tx.try_send(());
                }
            }));
        }
        std::thread::scope(|scope| {
            let t_heal = scope.spawn(|| {
                let _limit = crate::ReadDeadline::enter(Instant::now() + Duration::from_secs(2));
                PolicyStore::new(&home).read_existing("ws")
            });
            wait_rx.recv_timeout(Duration::from_secs(2)).unwrap();
            {
                let reg = READERS.state.lock().unwrap();
                assert_eq!(
                    reg.entries.get(&id1).unwrap().phase,
                    Phase::Retiring(Some(phys))
                );
                let id2 = *reg.by_logical.get(&p_db).unwrap();
                assert_ne!(id2, id1);
            }
            drop_go_tx.send(()).unwrap();
            assert_eq!(t_heal.join().unwrap().unwrap().revision, 1);
        });
        READERS.await_no_retiring();
        let id2 = *READERS.state.lock().unwrap().by_logical.get(&p_db).unwrap();
        assert_ne!(id2, id1);
        assert_eq!(READERS.stats().0, 1);
        clear_registry_for_isolated_check();
    }

    #[test]
    fn r5_f09_policy_64_roots_slow_retiring_caps_eviction_and_preserves_fast_advance() {
        let _guard = REGISTRY_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let _hooks = PolicyProofHookGuard;
        clear_registry_for_isolated_check();
        let root = tempfile::tempdir().unwrap();

        let mut homes = Vec::with_capacity(MAX_POLICY_ROOTS + 1);
        for i in 0..=MAX_POLICY_ROOTS {
            let h = root.path().join(format!("f09_{i:02}"));
            seed(&h, LocalAccessLevel::FullLocal);
            homes.push(h);
        }
        let p0 = homes[0].join("project-runtime/bot-access.sqlite");
        let (drop0_in_tx, drop0_in_rx) = mpsc::sync_channel::<()>(1);
        let (drop0_go_tx, drop0_go_rx) = mpsc::sync_channel::<()>(1);
        let other_drops = Arc::new(AtomicUsize::new(0));
        {
            let p0_c = p0.clone();
            let itx = Arc::new(Mutex::new(Some(drop0_in_tx)));
            let grx = Arc::new(Mutex::new(Some(drop0_go_rx)));
            let od = other_drops.clone();
            *DROP_HOOK_FACTORY.lock().unwrap() = Some(Box::new(move |p| {
                if p == p0_c {
                    let tx = itx.lock().unwrap().take()?;
                    let rx = grx.lock().unwrap().take()?;
                    Some(Box::new(move || {
                        let _ = tx.send(());
                        let _ = rx.recv_timeout(Duration::from_secs(3));
                    }))
                } else {
                    let od = od.clone();
                    Some(Box::new(move || {
                        od.fetch_add(1, Ordering::SeqCst);
                    }))
                }
            }));
        }

        // Fill all 64 roots (all idle Active, 0 retiring).
        for h in homes.iter().take(MAX_POLICY_ROOTS) {
            assert_eq!(PolicyStore::new(h).read_existing("ws").unwrap().revision, 1);
        }
        assert_eq!(READERS.stats().0, MAX_POLICY_ROOTS);
        assert_eq!(READERS.stats().3, 0);

        // 1. Minimal falsifiable F-09 check: 65th root arrives with 40ms deadline (>> 5ms brief
        //    wait) while evicted LRU victim r00 blocks in slow Drop. route_until_inner MUST cap
        //    eviction at 1 victim (r00 only) and NEVER cascade-evict r01..r63!
        let call1 = {
            let _limit = crate::ReadDeadline::enter(Instant::now() + Duration::from_millis(40));
            PolicyStore::new(&homes[MAX_POLICY_ROOTS]).read_existing("ws")
        };
        drop0_in_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert_eq!(call1, Err(StoreError::LockBusy));
        let (e1, l1, p1, r1, _) = READERS.stats();
        assert_eq!(
            (e1, l1, p1, r1),
            (MAX_POLICY_ROOTS, MAX_POLICY_ROOTS - 1, MAX_POLICY_ROOTS, 1)
        );
        assert_eq!(other_drops.load(Ordering::SeqCst), 0);
        {
            let reg = READERS.state.lock().unwrap();
            for h in homes.iter().take(MAX_POLICY_ROOTS).skip(1) {
                assert!(
                    reg.by_logical
                        .contains_key(&h.join("project-runtime/bot-access.sqlite"))
                );
            }
        }

        // 2. Fast-advance control: while r00 is STILL stalled in slow Drop (pre-existing retiring),
        //    a fresh request with sufficient budget advances by evicting AT MOST 1 fast idle
        //    sibling (r01) without exceeding 64 roots or touching r02..r63.
        let call2 = {
            let _limit = crate::ReadDeadline::enter(Instant::now() + Duration::from_secs(2));
            PolicyStore::new(&homes[MAX_POLICY_ROOTS]).read_existing("ws")
        };
        assert_eq!(call2.unwrap().revision, 1);
        assert_eq!(other_drops.load(Ordering::SeqCst), 1);
        let (e2, l2, p2, r2, _) = READERS.stats();
        assert_eq!(
            (e2, l2, p2, r2),
            (MAX_POLICY_ROOTS, MAX_POLICY_ROOTS - 1, MAX_POLICY_ROOTS, 1)
        );

        drop0_go_tx.send(()).unwrap();
        READERS.await_no_retiring();
        assert_eq!(READERS.stats().0, MAX_POLICY_ROOTS - 1);
        assert_eq!(READERS.stats().3, 0);

        // 3. TokenSet overflow shrink control: burst > 16 overflow shrinks back to 0 when drained.
        let mut ts = TokenSet::default();
        for id in 1..=32u64 {
            ts.insert(id);
        }
        assert!(ts.overflow.capacity() > 16);
        for id in 1..=32u64 {
            assert!(ts.remove(id));
        }
        assert!(ts.is_empty());
        assert_eq!(ts.overflow.capacity(), 0);
        clear_registry_for_isolated_check();
    }

    #[test]
    #[cfg(unix)]
    fn supplement_p04b_no_protected_parent_symlink_and_zero_await_first_retry() {
        let _guard = REGISTRY_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let _hooks = PolicyProofHookGuard;
        clear_registry_for_isolated_check();
        let root = tempfile::tempdir().unwrap();

        // #818-compatible layout: ZERO symlinks on project-runtime, projects, or projects/<ws>!
        // 1. Seed regular profiles for both ws_good & ws_bad and initialize authority DB cleanly.
        let real_b = root.path().join("p04b_clean_real");
        let sym_root = root.path().join("p04b_clean_sym_root");
        let ext_profile = root.path().join("external_profile.json");
        fs::create_dir_all(real_b.join("projects/ws_good")).unwrap();
        fs::create_dir_all(real_b.join("projects/ws_bad")).unwrap();
        fs::write(
            real_b.join("projects/ws_good/profile.json"),
            br#"{"workspaceId":"ws_good","displayName":"Good","agentConversationId":"conv-good","avatar":{}}"#,
        )
        .unwrap();
        fs::write(
            real_b.join("projects/ws_bad/profile.json"),
            br#"{"workspaceId":"ws_bad","displayName":"Bad","agentConversationId":"conv-bad","avatar":{}}"#,
        )
        .unwrap();
        PolicyStore::new(&real_b)
            .initialize(
                LocalAccessLevel::RestrictedLocal,
                "2026-12-27T00:00:00Z",
                None,
            )
            .unwrap();
        // 2. Replace ONLY leaf projects/ws_bad/profile.json with a symlink (no protected parent symlink!).
        fs::rename(real_b.join("projects/ws_bad/profile.json"), &ext_profile).unwrap();
        std::os::unix::fs::symlink(&ext_profile, real_b.join("projects/ws_bad/profile.json"))
            .unwrap();
        // Top-level data_home symlink alias (explicitly permitted by #818 PinnedPolicyHome):
        std::os::unix::fs::symlink(&real_b, &sym_root).unwrap();

        // Step A: Direct cold failure via sym_root -> ReadFailed -> immediate Retry 1 WITHOUT await_no_retiring()!
        assert_eq!(
            PolicyStore::new(&sym_root).read_existing("ws_bad"),
            Err(StoreError::ReadFailed)
        );
        let retry1_direct = PolicyStore::new(&real_b).read_existing("ws_good");
        eprintln!("SUPP_P04B_OBS mode=direct retry1={retry1_direct:?}");
        assert_eq!(
            retry1_direct.unwrap().access_level,
            LocalAccessLevel::RestrictedLocal
        );
        assert!(
            !READERS
                .state
                .lock()
                .unwrap()
                .by_logical
                .contains_key(&sym_root.join("project-runtime/bot-access.sqlite"))
        );

        // Step B: Same layout with sym_root worker paused in AFTER_BIND_HOOK -> expires or returns ReadFailed
        // while real_b Retry 1 deterministically hits owner_retiring wait (ZERO await_no_retiring())!
        clear_registry_for_isolated_check();
        let p_sym = sym_root.join("project-runtime/bot-access.sqlite");
        let (in_tx, in_rx) = mpsc::sync_channel::<()>(1);
        let (go_tx, go_rx) = mpsc::sync_channel::<()>(1);
        let (wait_tx, wait_rx) = mpsc::sync_channel::<()>(1);
        {
            let ps = p_sym.clone();
            let itx = Arc::new(Mutex::new(Some(in_tx)));
            let grx = Arc::new(Mutex::new(Some(go_rx)));
            *AFTER_BIND_HOOK.lock().unwrap() = Some(Arc::new(move |p| {
                if p == ps {
                    if let Some(tx) = itx.lock().unwrap().take() {
                        let _ = tx.send(());
                    }
                    if let Some(rx) = grx.lock().unwrap().take() {
                        let _ = rx.recv_timeout(Duration::from_secs(2));
                    }
                }
            }));
        }
        {
            let wtx = Arc::new(Mutex::new(Some(wait_tx)));
            *ON_BIND_WAIT_RETIRING_HOOK.lock().unwrap() = Some(Arc::new(move || {
                if let Some(tx) = wtx.lock().unwrap_or_else(|e| e.into_inner()).take() {
                    let _ = tx.try_send(());
                }
            }));
        }
        let (sym_res, real_retry1, hit_retiring_wait) = std::thread::scope(|scope| {
            let ts = scope.spawn(|| {
                let _limit = crate::ReadDeadline::enter(Instant::now() + Duration::from_millis(25));
                PolicyStore::new(&sym_root).read_existing("ws_bad")
            });
            in_rx.recv_timeout(Duration::from_secs(2)).unwrap();
            let sr = ts.join().unwrap();
            let tr = scope.spawn(|| {
                let _limit = crate::ReadDeadline::enter(Instant::now() + Duration::from_secs(2));
                PolicyStore::new(&real_b).read_existing("ws_good")
            });
            let waited = wait_rx.recv_timeout(Duration::from_secs(2)).is_ok();
            go_tx.send(()).unwrap();
            (sr, tr.join().unwrap(), waited)
        });
        eprintln!(
            "SUPP_P04B_OBS mode=concurrent sym_res={sym_res:?} real_retry1={real_retry1:?} hit_retiring_wait={hit_retiring_wait}"
        );
        assert_eq!(sym_res, Err(StoreError::LockBusy));
        assert!(
            hit_retiring_wait,
            "real_b Retry 1 did not deterministically wait on Retiring"
        );
        assert_eq!(
            real_retry1.unwrap().access_level,
            LocalAccessLevel::RestrictedLocal
        );
        clear_registry_for_isolated_check();
    }

    #[test]
    #[cfg(unix)]
    fn supplement_p05b_and_p06b_deterministic_retiring_wait_proof() {
        let _guard = REGISTRY_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let _hooks = PolicyProofHookGuard;
        clear_registry_for_isolated_check();
        let caller = std::thread::current().id();
        let root = tempfile::tempdir().unwrap();

        // Part 1 (Deterministic p05b): sym5 wins bind & opens real SQLite Reader with DROP_HOOK,
        // missing policy -> enters Retiring(Some(phys5)) while worker pauses inside Reader::drop ->
        // real5 Retry 1 (NO await_no_retiring()) deterministically hits ON_BIND_WAIT_RETIRING_HOOK
        // before DROP_HOOK releases -> succeeds on Retry 1!
        {
            let real5 = root.path().join("supp_p05b_real");
            let sym5 = root.path().join("supp_p05b_sym");
            seed(&real5, LocalAccessLevel::FullLocal);
            // Profiles are checked before opening SQLite. A valid profile
            // without a corresponding policy actually reaches Reader::drop.
            let missing = real5.join("projects/ws-missing");
            fs::create_dir_all(&missing).unwrap();
            fs::write(missing.join("profile.json"),
                br#"{"workspaceId":"ws-missing","displayName":"Test","agentConversationId":"other","avatar":{}}"#).unwrap();
            std::os::unix::fs::symlink(&real5, &sym5).unwrap();
            let p_sym5 = sym5.join("project-runtime/bot-access.sqlite");

            let (drop_in_tx, drop_in_rx) = mpsc::sync_channel::<()>(1);
            let (drop_go_tx, drop_go_rx) = mpsc::sync_channel::<()>(1);
            let (wait_tx, wait_rx) = mpsc::sync_channel::<()>(1);
            {
                let ps = p_sym5.clone();
                let itx = Arc::new(Mutex::new(Some(drop_in_tx)));
                let grx = Arc::new(Mutex::new(Some(drop_go_rx)));
                *DROP_HOOK_FACTORY.lock().unwrap() = Some(Box::new(move |p| {
                    if p == ps {
                        let tx = itx.lock().unwrap().take()?;
                        let rx = grx.lock().unwrap().take()?;
                        Some(Box::new(move || {
                            let _ = tx.send(());
                            let _ = rx.recv_timeout(Duration::from_secs(2));
                        }))
                    } else {
                        None
                    }
                }));
            }
            {
                let wtx = Arc::new(Mutex::new(Some(wait_tx)));
                *ON_BIND_WAIT_RETIRING_HOOK.lock().unwrap() = Some(Arc::new(move || {
                    if let Some(tx) = wtx.lock().unwrap_or_else(|e| e.into_inner()).take() {
                        let _ = tx.try_send(());
                    }
                }));
            }
            let (sym5_res, real5_retry1, waited_p05b) = std::thread::scope(|scope| {
                let s_res = PolicyStore::new(&sym5).read_existing("ws-missing");
                drop_in_rx.recv_timeout(Duration::from_secs(2)).unwrap();
                let tr = scope.spawn(|| {
                    let _limit =
                        crate::ReadDeadline::enter(Instant::now() + Duration::from_secs(2));
                    PolicyStore::new(&real5).read_existing("ws")
                });
                let waited = wait_rx.recv_timeout(Duration::from_secs(2)).is_ok();
                drop_go_tx.send(()).unwrap();
                (s_res, tr.join().unwrap(), waited)
            });
            eprintln!(
                "SUPP_P05B_OBS sym5={sym5_res:?} real5={real5_retry1:?} waited_on_retiring={waited_p05b}"
            );
            assert_eq!(sym5_res, Err(StoreError::PolicyUnavailable));
            assert!(
                waited_p05b,
                "p05b real5 Retry 1 did not deterministically hit Retiring wait"
            );
            assert_eq!(
                real5_retry1.unwrap().access_level,
                LocalAccessLevel::FullLocal
            );
            reset_test_hooks();
            *ON_BIND_WAIT_RETIRING_HOOK.lock().unwrap() = None;
            clear_registry_for_isolated_check();
        }

        // Part 2 (Deterministic p06b without sleep(10ms)): ON_BIND_WAIT_RETIRING_HOOK proves
        // real6 Retry 1 ACTUALLY entered owner_retiring -> self.reaped.wait_timeout BEFORE sym6 releases!
        let real6 = root.path().join("supp_p06b_real");
        let sym6 = root.path().join("supp_p06b_sym");
        seed(&real6, LocalAccessLevel::RestrictedLocal);
        std::os::unix::fs::symlink(&real6, &sym6).unwrap();
        let p_sym6 = sym6.join("project-runtime/bot-access.sqlite");
        let phys6 = database_identity(&real6.join("project-runtime/bot-access.sqlite")).unwrap();

        let caller_drops = Arc::new(AtomicUsize::new(0));
        let worker_drops = Arc::new(AtomicUsize::new(0));
        {
            let cd = caller_drops.clone();
            let wd = worker_drops.clone();
            let ps = p_sym6.clone();
            *DROP_HOOK_FACTORY.lock().unwrap() = Some(Box::new(move |p| {
                if p == ps {
                    let cd = cd.clone();
                    let wd = wd.clone();
                    Some(Box::new(move || {
                        if std::thread::current().id() == caller {
                            cd.fetch_add(1, Ordering::SeqCst);
                        } else {
                            wd.fetch_add(1, Ordering::SeqCst);
                        }
                    }))
                } else {
                    None
                }
            }));
        }
        let (in_tx, in_rx) = mpsc::sync_channel::<()>(1);
        let (go_tx, go_rx) = mpsc::sync_channel::<()>(1);
        let (wait_tx, wait_rx) = mpsc::sync_channel::<()>(1);
        {
            let ps = p_sym6.clone();
            let itx = Arc::new(Mutex::new(Some(in_tx)));
            let grx = Arc::new(Mutex::new(Some(go_rx)));
            *BEFORE_RECYCLE_HOOK.lock().unwrap() = Some(Arc::new(move |p| {
                if p == ps {
                    if let Some(tx) = itx.lock().unwrap().take() {
                        let _ = tx.send(());
                    }
                    if let Some(rx) = grx.lock().unwrap().take() {
                        let _ = rx.recv_timeout(Duration::from_secs(3));
                    }
                }
            }));
        }
        {
            let wtx = Arc::new(Mutex::new(Some(wait_tx)));
            *ON_BIND_WAIT_RETIRING_HOOK.lock().unwrap() = Some(Arc::new(move || {
                if let Some(tx) = wtx.lock().unwrap_or_else(|e| e.into_inner()).take() {
                    let _ = tx.try_send(());
                }
            }));
        }

        let (sym6_res, real6_retry1, waited_on_retiring) = std::thread::scope(|scope| {
            let ts = scope.spawn(|| {
                let _limit = crate::ReadDeadline::enter(Instant::now() + Duration::from_millis(25));
                PolicyStore::new(&sym6).read_existing("ws")
            });
            in_rx.recv_timeout(Duration::from_secs(2)).unwrap();
            let sr = ts.join().unwrap();
            {
                let reg = READERS.state.lock().unwrap();
                let owner = *reg
                    .by_physical
                    .get(&phys6)
                    .expect("phys6 fenced while retiring");
                assert_eq!(
                    reg.entries.get(&owner).unwrap().phase,
                    Phase::Retiring(Some(phys6))
                );
            }
            let tr = scope.spawn(|| {
                let _limit = crate::ReadDeadline::enter(Instant::now() + Duration::from_secs(2));
                PolicyStore::new(&real6).read_existing("ws")
            });
            let hit_wait = wait_rx.recv_timeout(Duration::from_secs(2)).is_ok();
            go_tx.send(()).unwrap();
            (sr, tr.join().unwrap(), hit_wait)
        });
        eprintln!(
            "SUPP_P06B_OBS sym6={sym6_res:?} real6={real6_retry1:?} waited_on_retiring={waited_on_retiring} caller_drops={} worker_drops={}",
            caller_drops.load(Ordering::SeqCst),
            worker_drops.load(Ordering::SeqCst)
        );
        assert_eq!(sym6_res, Err(StoreError::LockBusy));
        assert!(
            waited_on_retiring,
            "p06b real6 Retry 1 did not deterministically hit Retiring wait"
        );
        assert_eq!(
            real6_retry1.unwrap().access_level,
            LocalAccessLevel::RestrictedLocal
        );
        READERS.await_no_retiring();
        assert_eq!(caller_drops.load(Ordering::SeqCst), 0);
        assert_eq!(worker_drops.load(Ordering::SeqCst), 1);
        clear_registry_for_isolated_check();
    }

    fn extract_production_code(src: &str) -> String {
        #[derive(Clone, Debug, PartialEq, Eq)]
        enum TokKind {
            Ident,
            Punct(char),
            StrLit,
            CharLit,
            Other,
        }
        #[derive(Clone, Debug)]
        struct Tok {
            kind: TokKind,
            start: usize,
            end: usize,
        }

        fn tok_str<'a>(norm: &'a str, tok: &Tok) -> &'a str {
            &norm[tok.start..tok.end]
        }

        fn skip_balanced(toks: &[Tok], start: usize, open: char, close: char) -> usize {
            assert_eq!(
                toks.get(start).map(|t| &t.kind),
                Some(&TokKind::Punct(open))
            );
            let mut depth = 0usize;
            let mut k = start;
            while k < toks.len() {
                match toks[k].kind {
                    TokKind::Punct(c) if c == open => depth += 1,
                    TokKind::Punct(c) if c == close => {
                        depth -= 1;
                        if depth == 0 {
                            return k + 1;
                        }
                    }
                    _ => {}
                }
                k += 1;
            }
            panic!("unbalanced delimiter '{open}' in source");
        }

        fn eval_cfg_expr(norm: &str, toks: &[Tok]) -> Option<bool> {
            if toks.is_empty() {
                return None;
            }
            if toks.len() == 1 && toks[0].kind == TokKind::Ident {
                return if tok_str(norm, &toks[0]) == "test" {
                    Some(false)
                } else {
                    None
                };
            }
            if toks[0].kind == TokKind::Ident
                && toks.get(1).map(|t| &t.kind) == Some(&TokKind::Punct('('))
                && skip_balanced(toks, 1, '(', ')') == toks.len()
            {
                let name = tok_str(norm, &toks[0]);
                let inner = &toks[2..toks.len() - 1];
                let mut args: Vec<&[Tok]> = Vec::new();
                let mut depth = 0usize;
                let mut seg_start = 0usize;
                for (idx, tok) in inner.iter().enumerate() {
                    match tok.kind {
                        TokKind::Punct('(' | '[' | '{') => depth += 1,
                        TokKind::Punct(')' | ']' | '}') => depth -= 1,
                        TokKind::Punct(',') if depth == 0 => {
                            if seg_start < idx {
                                args.push(&inner[seg_start..idx]);
                            }
                            seg_start = idx + 1;
                        }
                        _ => {}
                    }
                }
                if seg_start < inner.len() {
                    args.push(&inner[seg_start..]);
                }
                return match name {
                    "not" if args.len() == 1 => eval_cfg_expr(norm, args[0]).map(|b| !b),
                    "all" => {
                        let mut all_true = true;
                        for a in args {
                            match eval_cfg_expr(norm, a) {
                                Some(false) => return Some(false),
                                Some(true) => {}
                                None => all_true = false,
                            }
                        }
                        if all_true { Some(true) } else { None }
                    }
                    "any" => {
                        let mut all_false = true;
                        for a in args {
                            match eval_cfg_expr(norm, a) {
                                Some(true) => return Some(true),
                                Some(false) => {}
                                None => all_false = false,
                            }
                        }
                        if all_false { Some(false) } else { None }
                    }
                    _ => None,
                };
            }
            None
        }

        fn skip_cfg_test_target(norm: &str, toks: &[Tok], mut k: usize) -> usize {
            if k >= toks.len() {
                return k;
            }
            if toks[k].kind == TokKind::Punct('{') {
                return skip_balanced(toks, k, '{', '}');
            }
            if toks[k].kind == TokKind::Ident && tok_str(norm, &toks[k]) == "if" {
                loop {
                    let mut depth = 0usize;
                    while k < toks.len() {
                        match toks[k].kind {
                            TokKind::Punct('(' | '[') => depth += 1,
                            TokKind::Punct(')' | ']') => depth -= 1,
                            TokKind::Punct('{') if depth == 0 => {
                                let after = skip_balanced(toks, k, '{', '}');
                                if after < toks.len() && toks[after].kind == TokKind::Punct('=') {
                                    k = after;
                                    continue;
                                }
                                k = after;
                                break;
                            }
                            _ => {}
                        }
                        k += 1;
                    }
                    if k < toks.len()
                        && toks[k].kind == TokKind::Ident
                        && tok_str(norm, &toks[k]) == "else"
                    {
                        k += 1;
                        if k < toks.len()
                            && toks[k].kind == TokKind::Ident
                            && tok_str(norm, &toks[k]) == "if"
                        {
                            continue;
                        }
                        if k < toks.len() && toks[k].kind == TokKind::Punct('{') {
                            k = skip_balanced(toks, k, '{', '}');
                        }
                    }
                    break;
                }
                return k;
            }
            if toks[k].kind == TokKind::Ident
                && matches!(tok_str(norm, &toks[k]), "match" | "while" | "for" | "loop")
            {
                let mut depth = 0usize;
                while k < toks.len() {
                    match toks[k].kind {
                        TokKind::Punct('(' | '[') => depth += 1,
                        TokKind::Punct(')' | ']') => depth -= 1,
                        TokKind::Punct('{') if depth == 0 => {
                            return skip_balanced(toks, k, '{', '}');
                        }
                        _ => {}
                    }
                    k += 1;
                }
                return k;
            }
            let mut head = k;
            while head < toks.len() {
                if toks[head].kind == TokKind::Ident {
                    match tok_str(norm, &toks[head]) {
                        "pub" => {
                            head += 1;
                            if head < toks.len() && toks[head].kind == TokKind::Punct('(') {
                                head = skip_balanced(toks, head, '(', ')');
                            }
                            continue;
                        }
                        "default" | "async" | "unsafe" | "auto" => {
                            head += 1;
                            continue;
                        }
                        "extern" => {
                            head += 1;
                            if head < toks.len() && toks[head].kind == TokKind::StrLit {
                                head += 1;
                            }
                            continue;
                        }
                        "const" => {
                            if head + 1 < toks.len()
                                && toks[head + 1].kind == TokKind::Ident
                                && matches!(tok_str(norm, &toks[head + 1]), "fn" | "unsafe")
                            {
                                head += 1;
                                continue;
                            }
                            break;
                        }
                        _ => break,
                    }
                }
                break;
            }
            if head < toks.len()
                && toks[head].kind == TokKind::Ident
                && matches!(
                    tok_str(norm, &toks[head]),
                    "static" | "const" | "type" | "use" | "let"
                )
            {
                let mut depth = 0usize;
                while k < toks.len() {
                    match toks[k].kind {
                        TokKind::Punct('(' | '[' | '{') => depth += 1,
                        TokKind::Punct(')' | ']' | '}') => depth -= 1,
                        TokKind::Punct(';') if depth == 0 => return k + 1,
                        _ => {}
                    }
                    k += 1;
                }
                return k;
            }
            if head < toks.len()
                && toks[head].kind == TokKind::Ident
                && matches!(
                    tok_str(norm, &toks[head]),
                    "fn" | "mod" | "struct" | "enum" | "union" | "trait" | "impl"
                )
            {
                let mut depth = 0usize;
                while k < toks.len() {
                    match toks[k].kind {
                        TokKind::Punct('(' | '[') => depth += 1,
                        TokKind::Punct(')' | ']') => depth -= 1,
                        TokKind::Punct(';') if depth == 0 => return k + 1,
                        TokKind::Punct('{') if depth == 0 => {
                            return skip_balanced(toks, k, '{', '}');
                        }
                        _ => {}
                    }
                    k += 1;
                }
                return k;
            }
            {
                let mut m = k;
                if m + 1 < toks.len()
                    && toks[m].kind == TokKind::Punct(':')
                    && toks[m + 1].kind == TokKind::Punct(':')
                {
                    m += 2;
                }
                let mut has_path = false;
                while m < toks.len() && toks[m].kind == TokKind::Ident {
                    has_path = true;
                    m += 1;
                    if m + 1 < toks.len()
                        && toks[m].kind == TokKind::Punct(':')
                        && toks[m + 1].kind == TokKind::Punct(':')
                    {
                        m += 2;
                    } else {
                        break;
                    }
                }
                if has_path && m < toks.len() && toks[m].kind == TokKind::Punct('!') {
                    m += 1;
                    if m < toks.len() {
                        let after = match toks[m].kind {
                            TokKind::Punct('{') => Some(skip_balanced(toks, m, '{', '}')),
                            TokKind::Punct('(') => Some(skip_balanced(toks, m, '(', ')')),
                            TokKind::Punct('[') => Some(skip_balanced(toks, m, '[', ']')),
                            _ => None,
                        };
                        if let Some(mut end) = after {
                            if end < toks.len() && toks[end].kind == TokKind::Punct(';') {
                                end += 1;
                            }
                            return end;
                        }
                    }
                }
            }
            let mut depth = 0usize;
            while k < toks.len() {
                match toks[k].kind {
                    TokKind::Punct('(' | '[' | '{') => depth += 1,
                    TokKind::Punct(')' | ']' | '}') => {
                        if depth == 0 {
                            return k;
                        }
                        depth -= 1;
                    }
                    TokKind::Punct(';' | ',') if depth == 0 => return k + 1,
                    _ => {}
                }
                k += 1;
            }
            k
        }

        let norm = src.replace("\r\n", "\n").replace('\r', "\n");
        let bytes = norm.as_bytes();
        let n = bytes.len();
        let mut toks: Vec<Tok> = Vec::new();
        let mut i = 0usize;
        let is_ident_start = |b: u8| b.is_ascii_alphabetic() || b == b'_';
        let is_ident_cont = |b: u8| b.is_ascii_alphanumeric() || b == b'_';

        while i < n {
            let b = bytes[i];
            if b.is_ascii_whitespace() {
                i += 1;
                continue;
            }
            if b == b'/' && i + 1 < n && bytes[i + 1] == b'/' {
                i += 2;
                while i < n && bytes[i] != b'\n' {
                    i += 1;
                }
                continue;
            }
            if b == b'/' && i + 1 < n && bytes[i + 1] == b'*' {
                i += 2;
                let mut depth = 1usize;
                while i < n && depth > 0 {
                    if bytes[i] == b'/' && i + 1 < n && bytes[i + 1] == b'*' {
                        depth += 1;
                        i += 2;
                    } else if bytes[i] == b'*' && i + 1 < n && bytes[i + 1] == b'/' {
                        depth -= 1;
                        i += 2;
                    } else {
                        i += 1;
                    }
                }
                assert_eq!(depth, 0, "unterminated block comment in source");
                continue;
            }
            let raw_prefix = if b == b'r' {
                Some(1usize)
            } else if (b == b'b' || b == b'c') && i + 1 < n && bytes[i + 1] == b'r' {
                Some(2usize)
            } else {
                None
            };
            if let Some(plen) = raw_prefix {
                let mut j = i + plen;
                let mut hashes = 0usize;
                while j < n && bytes[j] == b'#' {
                    hashes += 1;
                    j += 1;
                }
                if j < n && bytes[j] == b'"' {
                    let start = i;
                    j += 1;
                    let mut closed = false;
                    while j < n {
                        if bytes[j] == b'"' {
                            let mut h = 0usize;
                            while h < hashes && j + 1 + h < n && bytes[j + 1 + h] == b'#' {
                                h += 1;
                            }
                            if h == hashes {
                                j += 1 + hashes;
                                closed = true;
                                break;
                            }
                        }
                        j += 1;
                    }
                    assert!(closed, "unterminated raw string literal in source");
                    toks.push(Tok {
                        kind: TokKind::StrLit,
                        start,
                        end: j,
                    });
                    i = j;
                    continue;
                }
            }
            if (b == b'b' || b == b'c') && i + 1 < n && bytes[i + 1] == b'"' {
                let start = i;
                i += 2;
                let mut closed = false;
                while i < n {
                    if bytes[i] == b'\\' {
                        i = (i + 2).min(n);
                    } else if bytes[i] == b'"' {
                        i += 1;
                        closed = true;
                        break;
                    } else {
                        i += 1;
                    }
                }
                assert!(closed, "unterminated prefixed string literal in source");
                toks.push(Tok {
                    kind: TokKind::StrLit,
                    start,
                    end: i,
                });
                continue;
            }
            if b == b'"' {
                let start = i;
                i += 1;
                let mut closed = false;
                while i < n {
                    if bytes[i] == b'\\' {
                        i = (i + 2).min(n);
                    } else if bytes[i] == b'"' {
                        i += 1;
                        closed = true;
                        break;
                    } else {
                        i += 1;
                    }
                }
                assert!(closed, "unterminated string literal in source");
                toks.push(Tok {
                    kind: TokKind::StrLit,
                    start,
                    end: i,
                });
                continue;
            }
            if b == b'b' && i + 1 < n && bytes[i + 1] == b'\'' {
                let start = i;
                i += 2;
                let mut closed = false;
                while i < n {
                    if bytes[i] == b'\\' {
                        i = (i + 2).min(n);
                    } else if bytes[i] == b'\'' {
                        i += 1;
                        closed = true;
                        break;
                    } else {
                        i += 1;
                    }
                }
                assert!(closed, "unterminated byte char literal in source");
                toks.push(Tok {
                    kind: TokKind::CharLit,
                    start,
                    end: i,
                });
                continue;
            }
            if b == b'\'' {
                let start = i;
                if i + 1 < n && bytes[i + 1] == b'\\' {
                    i += 2;
                    let mut closed = false;
                    while i < n {
                        if bytes[i] == b'\\' {
                            i = (i + 2).min(n);
                        } else if bytes[i] == b'\'' {
                            i += 1;
                            closed = true;
                            break;
                        } else {
                            i += 1;
                        }
                    }
                    assert!(closed, "unterminated escaped char literal in source");
                    toks.push(Tok {
                        kind: TokKind::CharLit,
                        start,
                        end: i,
                    });
                    continue;
                }
                if let Some(ch) = norm[i + 1..].chars().next() {
                    let after = i + 1 + ch.len_utf8();
                    if ch != '\n' && ch != '\'' && after < n && bytes[after] == b'\'' {
                        toks.push(Tok {
                            kind: TokKind::CharLit,
                            start,
                            end: after + 1,
                        });
                        i = after + 1;
                        continue;
                    }
                }
                i += 1;
                while i < n && is_ident_cont(bytes[i]) {
                    i += 1;
                }
                toks.push(Tok {
                    kind: TokKind::Other,
                    start,
                    end: i,
                });
                continue;
            }
            if b == b'r' && i + 2 < n && bytes[i + 1] == b'#' && is_ident_start(bytes[i + 2]) {
                let start = i;
                i += 3;
                while i < n && is_ident_cont(bytes[i]) {
                    i += 1;
                }
                toks.push(Tok {
                    kind: TokKind::Ident,
                    start,
                    end: i,
                });
                continue;
            }
            if is_ident_start(b) {
                let start = i;
                i += 1;
                while i < n && is_ident_cont(bytes[i]) {
                    i += 1;
                }
                toks.push(Tok {
                    kind: TokKind::Ident,
                    start,
                    end: i,
                });
                continue;
            }
            if b.is_ascii_digit() {
                let start = i;
                i += 1;
                while i < n && is_ident_cont(bytes[i]) {
                    i += 1;
                }
                toks.push(Tok {
                    kind: TokKind::Other,
                    start,
                    end: i,
                });
                continue;
            }
            let ch = norm[i..].chars().next().unwrap();
            let end = i + ch.len_utf8();
            toks.push(Tok {
                kind: TokKind::Punct(ch),
                start: i,
                end,
            });
            i = end;
        }

        let is_test_only_attr = |attr_inner: &[Tok]| -> bool {
            attr_inner.first().map(|t| tok_str(&norm, t)) == Some("cfg")
                && attr_inner.get(1).map(|t| &t.kind) == Some(&TokKind::Punct('('))
                && skip_balanced(attr_inner, 1, '(', ')') == attr_inner.len()
                && eval_cfg_expr(&norm, &attr_inner[2..attr_inner.len() - 1]) == Some(false)
        };

        let mut kept: Vec<usize> = Vec::new();
        let mut idx = 0usize;
        while idx < toks.len() {
            if toks[idx].kind == TokKind::Punct('#')
                && idx + 1 < toks.len()
                && toks[idx + 1].kind == TokKind::Punct('[')
            {
                let mut attrs: Vec<(usize, usize)> = Vec::new();
                let mut drop_target = false;
                while idx < toks.len()
                    && toks[idx].kind == TokKind::Punct('#')
                    && idx + 1 < toks.len()
                    && toks[idx + 1].kind == TokKind::Punct('[')
                {
                    let after = skip_balanced(&toks, idx + 1, '[', ']');
                    let inner = &toks[idx + 2..after - 1];
                    if is_test_only_attr(inner) {
                        drop_target = true;
                    }
                    attrs.push((idx, after));
                    idx = after;
                }
                if drop_target {
                    idx = skip_cfg_test_target(&norm, &toks, idx);
                    continue;
                }
                for (a_start, a_end) in attrs {
                    let inner = &toks[a_start + 2..a_end - 1];
                    let is_test_cfg_attr = inner.first().map(|t| tok_str(&norm, t))
                        == Some("cfg_attr")
                        && inner.get(1).map(|t| &t.kind) == Some(&TokKind::Punct('('))
                        && {
                            let close = skip_balanced(inner, 1, '(', ')');
                            if close == inner.len() {
                                let args = &inner[2..close - 1];
                                let mut d = 0usize;
                                let mut comma = args.len();
                                for (p, t) in args.iter().enumerate() {
                                    match t.kind {
                                        TokKind::Punct('(' | '[' | '{') => d += 1,
                                        TokKind::Punct(')' | ']' | '}') => d -= 1,
                                        TokKind::Punct(',') if d == 0 => {
                                            comma = p;
                                            break;
                                        }
                                        _ => {}
                                    }
                                }
                                eval_cfg_expr(&norm, &args[..comma]) == Some(false)
                            } else {
                                false
                            }
                        };
                    if !is_test_cfg_attr {
                        for t_idx in a_start..a_end {
                            kept.push(t_idx);
                        }
                    }
                }
                continue;
            }
            kept.push(idx);
            idx += 1;
        }

        let mut out = String::with_capacity(norm.len());
        let mut prev_end: Option<usize> = None;
        for t_idx in kept {
            let tok = &toks[t_idx];
            if let Some(pe) = prev_end {
                let gap = &norm[pe..tok.start];
                if !gap.is_empty() {
                    if gap.bytes().all(|b| b.is_ascii_whitespace()) {
                        out.push_str(gap);
                    } else {
                        out.push(' ');
                    }
                }
            }
            match tok.kind {
                TokKind::StrLit => out.push_str("\"\""),
                TokKind::CharLit => out.push_str("''"),
                _ => out.push_str(&norm[tok.start..tok.end]),
            }
            prev_end = Some(tok.end);
        }
        out
    }

    fn has_pub_visibility_before(prod: &str, decl: &str) -> Result<bool, String> {
        let mut found = false;
        for (pos, _) in prod.match_indices(decl) {
            let after = prod.as_bytes().get(pos + decl.len()).copied();
            if after.is_some_and(|b| b.is_ascii_alphanumeric() || b == b'_') {
                continue;
            }
            found = true;
            let before = prod[..pos].trim_end();
            if before.ends_with(')') {
                return Ok(true);
            }
            if before.ends_with("pub") {
                let pre = before[..before.len() - 3].as_bytes().last().copied();
                if pre.is_none_or(|b| !(b.is_ascii_alphanumeric() || b == b'_')) {
                    return Ok(true);
                }
            }
        }
        if !found {
            return Err(format!("missing declaration `{decl}` in production code"));
        }
        Ok(false)
    }

    fn check_policy_reader_production_invariants(src: &str) -> Result<(), String> {
        let prod = extract_production_code(src);
        for forbidden in [
            "strong_count",
            "live_callers",
            "live_workers",
            "saturating_sub",
            "cfg!(test)",
            "pub struct ",
            "pub enum ",
            "pub fn ",
        ] {
            if prod.contains(forbidden) {
                return Err(format!(
                    "policy/reader.rs production code must not contain {forbidden}"
                ));
            }
        }
        for required in [
            "evicted_victim",
            "let pool_closed =",
            "entry.pool.check()",
            "self.overflow.shrink_to_fit()",
            "pub(super) fn shrink()",
            "pub(super) fn observe(",
        ] {
            if !prod.contains(required) {
                return Err(format!(
                    "policy/reader.rs production code missing required invariant: {required}"
                ));
            }
        }
        for private_type in [
            "struct PolicyRoute",
            "struct PolicyCallerToken",
            "struct PolicyWorkerToken",
            "struct Entry",
            "struct PolicyPoolRegistry",
            "struct PolicyRegistry",
        ] {
            if has_pub_visibility_before(&prod, private_type)? {
                return Err(format!(
                    "internal token/registry type `{private_type}` must remain module-private"
                ));
            }
        }
        Ok(())
    }

    #[test]
    fn r4_policy_token_structural_constraints_and_cold_hold_cleanup() {
        let _guard = REGISTRY_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let _hooks = PolicyProofHookGuard;
        clear_registry_for_isolated_check();

        // Compile-time negative (!Clone, !Copy) and positive (Send) ownership checks.
        trait AmbiguousIfImpl<A> {
            fn check() {}
        }
        impl<T: ?Sized> AmbiguousIfImpl<()> for T {}
        impl<T: ?Sized + Clone> AmbiguousIfImpl<u8> for T {}
        impl<T: ?Sized + Copy> AmbiguousIfImpl<u16> for T {}
        fn assert_send<T: Send>() {}

        <PolicyRoute as AmbiguousIfImpl<_>>::check();
        <PolicyCallerToken as AmbiguousIfImpl<_>>::check();
        <PolicyWorkerToken as AmbiguousIfImpl<_>>::check();
        <PolicyHolderToken as AmbiguousIfImpl<_>>::check();
        <HeldPolicyPool as AmbiguousIfImpl<_>>::check();
        <HeldSlots as AmbiguousIfImpl<_>>::check();
        assert_send::<PolicyRoute>();
        assert_send::<PolicyCallerToken>();
        assert_send::<PolicyWorkerToken>();
        assert_send::<PolicyHolderToken>();
        assert_send::<HeldPolicyPool>();
        assert_send::<HeldSlots>();

        // Production-source regression gate via full Rust lexer (LF + CRLF, no split truncation).
        let src = include_str!("reader.rs");
        let crlf = src.replace('\n', "\r\n");
        let prod_lf = extract_production_code(src);
        let prod_crlf = extract_production_code(&crlf);
        assert_eq!(prod_lf, prod_crlf);
        check_policy_reader_production_invariants(src).unwrap();
        check_policy_reader_production_invariants(&crlf).unwrap();

        // Pre-test #[cfg(test)] / #[cfg(all(test, unix))], nested comments, and raw strings must
        // be stripped cleanly without false positives.
        let clean_prefix = r##"
#[cfg(test)]
fn pre_test_only() { let _ = strong_count(); let _ = live_callers; }
#[cfg(all(test, unix))]
mod pre_unix_test { fn f() { saturating_sub(); } }
/* outer /* nested strong_count live_workers */ still comment */
// line strong_count cfg!(test)
fn r5_comment_string_control() { let _ = "strong_count live_callers"; let _ = r#"pub struct PolicyRoute"#; }
"##;
        check_policy_reader_production_invariants(&format!("{clean_prefix}\n{src}")).unwrap();

        // Reverse-injection negative samples MUST all fail loudly.
        assert!(
            check_policy_reader_production_invariants(&format!(
                "{src}\nfn r5_post_test_prod() {{ let _ = strong_count(); }}"
            ))
            .is_err()
        );
        assert!(
            check_policy_reader_production_invariants(&format!(
                "#[cfg(not(test))]\nfn r5_not_test_prod() {{ let _ = live_workers; }}\n{src}"
            ))
            .is_err()
        );
        let comment_only_positive = src.replace(
            "self.overflow.shrink_to_fit()",
            "/* self.overflow.shrink_to_fit() */ let _ = \"self.overflow.shrink_to_fit()\"",
        );
        assert!(check_policy_reader_production_invariants(&comment_only_positive).is_err());
        let leaked_vis = src.replace(
            "struct PolicyCallerToken {",
            "pub(crate) struct PolicyCallerToken {",
        );
        assert!(check_policy_reader_production_invariants(&leaked_vis).is_err());

        // Cold hold_all_slots on an uninitialized path must retire & reap its Reserving entry
        // cleanly on drop instead of leaking an unowned Reserving pool.
        let root = tempfile::tempdir().unwrap();
        let cold_path = root.path().join("cold/project-runtime/bot-access.sqlite");
        let held = hold_all_slots(&cold_path);
        assert_eq!(READERS.stats().0, 1);
        drop(held);
        READERS.await_no_retiring();
        assert_eq!(READERS.stats().0, 0);
        assert!(
            !READERS
                .state
                .lock()
                .unwrap()
                .by_logical
                .contains_key(&cold_path)
        );
    }
}

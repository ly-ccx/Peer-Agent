//! A shared pool for one live database. Hold the cutover guard for the full
//! lifetime of each handle, including outstanding loans after shutdown.
use super::*;
use crate::sqlite_file::{
    database_identity,
    read_pool::{Failure, Pool, Slot, remaining},
};
use std::{
    collections::HashSet,
    sync::{Condvar, atomic::AtomicU64},
    time::Instant,
};

const MAX_MATTER_POOLS: usize = 64;
const MAX_WRITER_GEN_HISTORY: usize = MAX_MATTER_POOLS * 2;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(in crate::matter::v10) struct Source {
    pub(super) db: (u64, u64),
    root: (u64, u64),
    guard: (u64, u64),
}

impl Source {
    pub(super) fn capture(path: &Path) -> Result<Self, ActorError> {
        let parent = path.parent().ok_or_else(changed)?;
        Ok(Self {
            db: database_identity(path).ok_or_else(changed)?,
            root: crate::platform::path_dev_ino(parent).map_err(|_| changed())?,
            guard: database_identity(&parent.join("version.guard")).ok_or_else(changed)?,
        })
    }

    pub(in crate::matter::v10) fn verify(&self, path: &Path) -> Result<(), ActorError> {
        if Self::capture(path)? != *self {
            return Err(changed());
        }
        Ok(())
    }
}

fn changed() -> ActorError {
    ActorError {
        kind: ActorErrorKind::Fenced,
        message: "matter_source_changed".into(),
    }
}
pub(super) fn unavailable(error: Failure) -> ActorError {
    match error {
        Failure::Closed => ActorError {
            kind: ActorErrorKind::Shutdown,
            message: "reader_closed".into(),
        },
        Failure::Busy | Failure::Cancelled => ActorError {
            kind: ActorErrorKind::Busy,
            message: "reader_busy".into(),
        },
    }
}

struct Reader {
    kernel: MatterKernelV10,
    compat: bool,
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

pub(in crate::matter) struct RoPool {
    id: u64,
    pub(super) path: PathBuf,
    source: std::sync::OnceLock<Source>,
    slots: Arc<Pool<Reader>>,
    pub(in crate::matter) registrations: crate::matter::query::Pending,
    pub(super) prior: Arc<Mutex<Weak<LogicalMap>>>,
}

impl Drop for RoPool {
    fn drop(&mut self) {
        POOLS.retire_without_closing(self.id);
        // Non-blocking: Pool::close wakes worker threads to drop idle handles
        // and invoke POOLS.mark_reaped(self.id) once physically disposed.
        self.slots.close();
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    Reserving,
    Active(Source),
    Retiring(Option<Source>),
}

#[derive(Clone, Copy)]
enum AttemptProof {
    Bound(Source),
    VerifiedMissing,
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

    #[cfg(test)]
    fn len(&self) -> usize {
        self.inline_len + self.overflow.len()
    }

    fn contains(&self, id: u64) -> bool {
        self.inline[..self.inline_len].contains(&id) || self.overflow.contains(&id)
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

struct PoolEntry {
    logical: PathBuf,
    pool: Weak<RoPool>,
    phase: Phase,
    reserved_source: Option<Source>,
    pending_routes: TokenSet,
    active_callers: TokenSet,
    active_workers: TokenSet,
    long_lived_holders: TokenSet,
}

impl PoolEntry {
    fn physical_db(&self) -> Option<(u64, u64)> {
        match self.phase {
            Phase::Reserving => self.reserved_source.map(|s| s.db),
            Phase::Active(s) => Some(s.db),
            Phase::Retiring(s) => s.map(|src| src.db),
        }
    }

    fn has_no_owners(&self) -> bool {
        self.pending_routes.is_empty()
            && self.active_callers.is_empty()
            && self.long_lived_holders.is_empty()
    }
}

/// Linear non-cloneable route token; consumed by value on attempt entry or
/// returned exactly once on drop.
#[must_use]
struct RouteToken {
    state: Option<(u64, u64, Arc<Pool<Reader>>)>,
}

impl RouteToken {
    fn tracked(id: u64, token_id: u64, slots: Arc<Pool<Reader>>) -> Self {
        Self {
            state: Some((id, token_id, slots)),
        }
    }
}

impl Drop for RouteToken {
    fn drop(&mut self) {
        if let Some((id, token_id, slots)) = self.state.take() {
            POOLS.return_route(id, token_id, slots);
        }
    }
}

/// Linear non-cloneable route handle returned by `RoPool::route_until`.
/// Field order drops `pool` before `route` so F2 last-ref release runs outside locks.
#[must_use]
pub(in crate::matter) struct RoutedPool {
    pool: Arc<RoPool>,
    route: RouteToken,
}

impl RoutedPool {
    pub(super) fn prior_slot(&self) -> Arc<Mutex<Weak<LogicalMap>>> {
        self.pool.prior.clone()
    }

    #[cfg(test)]
    pub(in crate::matter) fn occupied(&self) -> usize {
        self.pool.occupied()
    }

    #[cfg(test)]
    pub(in crate::matter) fn await_return(&self) {
        self.pool.await_return()
    }

    fn enter_attempt(self, deadline: Instant) -> Result<(Arc<RoPool>, CallerToken), ActorError> {
        let Self { pool, route } = self;
        let caller = POOLS.enter_attempt(route, deadline)?;
        Ok((pool, caller))
    }

    pub(in crate::matter::v10) fn run<T: Send + 'static>(
        self,
        deadline: Instant,
        f: impl FnOnce(&MatterKernelV10) -> Result<T, ActorError> + Send + 'static,
    ) -> Result<T, ActorError> {
        let now = Instant::now();
        let (pool, caller) = self.enter_attempt(deadline)?;
        RoPool::run_with_caller(
            pool,
            caller,
            deadline,
            deadline.min(now + Duration::from_millis(50)),
            false,
            f,
        )
    }

    pub(in crate::matter) fn bounded_hold<T: Send + 'static, X: Send + 'static>(
        self,
        deadline: Instant,
        run: impl FnOnce(&mut Loan<'_>) -> Result<T, X> + Send + 'static,
    ) -> Result<Result<(T, HeldPool), X>, ActorError> {
        let (pool, caller) = self.enter_attempt(deadline)?;
        match RoPool::bounded_with_caller(pool, caller, deadline, true, run)? {
            Ok((value, Some(held))) => Ok(Ok((value, held))),
            Ok((_, None)) => Err(unavailable(Failure::Closed)),
            Err(err) => Ok(Err(err)),
        }
    }

    #[cfg(all(test, unix))]
    pub(in crate::matter) fn bounded<T: Send + 'static, X: Send + 'static>(
        self,
        deadline: Instant,
        run: impl FnOnce(&mut Loan<'_>) -> Result<T, X> + Send + 'static,
    ) -> Result<Result<T, X>, ActorError> {
        let (pool, caller) = self.enter_attempt(deadline)?;
        match RoPool::bounded_with_caller(pool, caller, deadline, false, run)? {
            Ok((value, _)) => Ok(Ok(value)),
            Err(err) => Ok(Err(err)),
        }
    }
}

/// Non-cloneable inner holder token; shared via `Arc` inside `HeldPool` so the
/// registry entry is released exactly once when the last clone drops.
struct HolderHandle {
    id: u64,
    token_id: u64,
    slots: Arc<Pool<Reader>>,
    writer_source: std::sync::OnceLock<Source>,
    writer_gen: AtomicU64,
    actor_shutdown: AtomicBool,
    writer_invalidated: AtomicBool,
}

impl Drop for HolderHandle {
    fn drop(&mut self) {
        #[cfg(test)]
        {
            let hook = BEFORE_HOLDER_DROP_LOCK_HOOK
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .take();
            if let Some(f) = hook {
                f(self.id);
            }
        }
        let writer_gen = self.writer_gen.load(Ordering::Acquire);
        POOLS.return_holder(self.id, self.token_id, writer_gen, self.slots.clone());
    }
}

/// Long-lived reader handle (`MatterActor`, `Publisher`, `DirectoryReader`,
/// `ReadRequest`, `ReadReceipt`). Cloning shares a single holder registration
/// and releases it once on last clone drop. Field order drops `pool` before `holder`.
#[derive(Clone)]
pub(in crate::matter) struct HeldPool {
    pool: Arc<RoPool>,
    holder: Arc<HolderHandle>,
}

impl std::ops::Deref for HeldPool {
    type Target = RoPool;

    fn deref(&self) -> &Self::Target {
        &self.pool
    }
}

impl HeldPool {
    pub(in crate::matter::v10) fn run<T: Send + 'static>(
        &self,
        deadline: Instant,
        f: impl FnOnce(&MatterKernelV10) -> Result<T, ActorError> + Send + 'static,
    ) -> Result<T, ActorError> {
        let now = Instant::now();
        self.run_with(
            deadline,
            deadline.min(now + Duration::from_millis(50)),
            false,
            f,
        )
    }

    pub(super) fn run_with<T: Send + 'static>(
        &self,
        deadline: Instant,
        wait_until: Instant,
        compat: bool,
        f: impl FnOnce(&MatterKernelV10) -> Result<T, ActorError> + Send + 'static,
    ) -> Result<T, ActorError> {
        let caller = POOLS.enter_from_holder(&self.holder, deadline)?;
        RoPool::run_with_caller(self.pool.clone(), caller, deadline, wait_until, compat, f)
    }

    pub(in crate::matter) fn bounded_hold<T: Send + 'static, X: Send + 'static>(
        &self,
        deadline: Instant,
        run: impl FnOnce(&mut Loan<'_>) -> Result<T, X> + Send + 'static,
    ) -> Result<Result<(T, HeldPool), X>, ActorError> {
        let caller = POOLS.enter_from_holder(&self.holder, deadline)?;
        match RoPool::bounded_with_caller(self.pool.clone(), caller, deadline, true, run)? {
            Ok((value, Some(held))) => Ok(Ok((value, held))),
            Ok((_, None)) => Err(unavailable(Failure::Closed)),
            Err(err) => Ok(Err(err)),
        }
    }

    /// Bind this holder to the exact `(source, db_path)` opened by `MatterActor::open`
    /// and claim a unique monotonic writer generation for this actor instance.
    pub(super) fn bind_writer_source(
        &self,
        source: Source,
        db_path: &Path,
    ) -> Result<(), ActorError> {
        if self.pool.path != db_path {
            return Err(changed());
        }
        let deadline = crate::ReadDeadline::after(Duration::from_secs(5));
        let pool_source = self.pool.verify_source_until(deadline)?;
        if pool_source != source {
            return Err(changed());
        }
        let writer_gen =
            POOLS.claim_writer_generation(self.holder.id, db_path, source, &self.pool.slots)?;
        let _ = self.holder.writer_source.set(source);
        self.holder.writer_gen.store(writer_gen, Ordering::Release);
        Ok(())
    }

    /// Close the read-only pool during graceful `MatterActor::shutdown()` while
    /// allowing already-accepted queued writer commands to verify the writer's
    /// bound `(Source, db_path)` and generation without re-capturing identity.
    pub(super) fn close_for_shutdown(&self) {
        self.holder.actor_shutdown.store(true, Ordering::Release);
        self.pool.close();
    }

    /// Permanently invalidate this writer's generation (physical file equality
    /// can never substitute for a valid writer).
    pub(super) fn invalidate_writer_source(&self) {
        self.holder
            .writer_invalidated
            .store(true, Ordering::Release);
        let writer_gen = self.holder.writer_gen.load(Ordering::Acquire);
        POOLS.revoke_writer_generation(writer_gen);
        self.pool.close();
    }

    /// Writer-thread source & generation verification. Reuses the exact `Source`
    /// and `db_path` bound at writer open (never re-capturing by path), preserves
    /// graceful shutdown draining of already-accepted commands, and continues to
    /// fence real DB replacement, deletion, invalidation, and same-path/same-file
    /// writer reopens.
    pub(super) fn verify_writer_source(&self) -> Result<(), ActorError> {
        if self.holder.writer_invalidated.load(Ordering::Acquire) {
            return Err(store_error("writer_invalidated"));
        }
        let writer_gen = self.holder.writer_gen.load(Ordering::Acquire);
        if self.holder.actor_shutdown.load(Ordering::Acquire) {
            if writer_gen == 0 {
                return Err(unavailable(Failure::Closed));
            }
            let Some(&bound_src) = self.holder.writer_source.get() else {
                return Err(unavailable(Failure::Closed));
            };
            if let Err(err) = bound_src.verify(&self.pool.path) {
                POOLS.retire_if_bound(self.pool.id, bound_src);
                return Err(err);
            }
            POOLS.verify_writer_generation(writer_gen, &self.pool.path, bound_src.db)?;
            return Ok(());
        }
        self.pool.verify_source()?;
        if writer_gen != 0 {
            let Some(&bound_src) = self.holder.writer_source.get() else {
                return Err(changed());
            };
            POOLS.verify_writer_generation(writer_gen, &self.pool.path, bound_src.db)?;
        }
        Ok(())
    }
}

/// Linear non-cloneable caller attempt token.
#[must_use]
struct CallerToken {
    state: Option<(u64, u64, Arc<Pool<Reader>>)>,
}

impl CallerToken {
    fn tracked(id: u64, token_id: u64, slots: Arc<Pool<Reader>>) -> Self {
        Self {
            state: Some((id, token_id, slots)),
        }
    }

    fn token_id(&self) -> Option<u64> {
        self.state.as_ref().map(|(_, token_id, _)| *token_id)
    }
}

impl Drop for CallerToken {
    fn drop(&mut self) {
        if let Some((id, token_id, slots)) = self.state.take() {
            POOLS.return_caller(id, token_id, slots);
        }
    }
}

/// Linear non-cloneable worker attempt token.
struct WorkerToken {
    state: Option<(u64, u64)>,
}

impl WorkerToken {
    fn tracked(id: u64, token_id: u64) -> Self {
        Self {
            state: Some((id, token_id)),
        }
    }
}

impl Drop for WorkerToken {
    fn drop(&mut self) {
        if let Some((id, token_id)) = self.state.take() {
            #[cfg(test)]
            {
                let hook = WORKER_ATTEMPT_DROP_HOOK
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .clone();
                if let Some(f) = hook {
                    f(id);
                }
            }
            POOLS.return_worker(id, token_id);
        }
    }
}

struct RoPoolRegistryState {
    next_id: u64,
    next_token_id: u64,
    next_writer_gen: u64,
    entries: HashMap<u64, PoolEntry>,
    by_logical: HashMap<PathBuf, u64>,
    by_physical: HashMap<(u64, u64), u64>,
    live_writer_gens: HashSet<u64>,
    latest_writer_gen_by_physical: HashMap<(u64, u64), u64>,
    latest_writer_gen_by_path: HashMap<PathBuf, u64>,
}

struct RoPoolRegistry {
    state: Mutex<RoPoolRegistryState>,
    reaped: Condvar,
}

// Reserve admission by logical name before touching the filesystem. On
// first actual use also claim the physical file, so aliases cannot oversubscribe.
// Retiring entries remain counted toward the 64-root ceiling and keep their
// physical ownership fenced until all workers have physically dropped handles.
static POOLS: LazyLock<RoPoolRegistry> = LazyLock::new(|| RoPoolRegistry {
    state: Mutex::new(RoPoolRegistryState {
        next_id: 1,
        next_token_id: 1,
        next_writer_gen: 1,
        entries: HashMap::new(),
        by_logical: HashMap::new(),
        by_physical: HashMap::new(),
        live_writer_gens: HashSet::new(),
        latest_writer_gen_by_physical: HashMap::new(),
        latest_writer_gen_by_path: HashMap::new(),
    }),
    reaped: Condvar::new(),
});

impl RoPoolRegistry {
    fn insert_bounded_writer_gen<K: Eq + std::hash::Hash + Clone>(
        map: &mut HashMap<K, u64>,
        live: &HashSet<u64>,
        key: K,
        generation: u64,
    ) {
        if map.contains_key(&key) {
            map.insert(key, generation);
            return;
        }
        if map.len() >= MAX_WRITER_GEN_HISTORY {
            let victim = map
                .iter()
                .filter(|(_, g)| !live.contains(g))
                .min_by_key(|(_, g)| **g)
                .or_else(|| map.iter().min_by_key(|(_, g)| **g))
                .map(|(k, _)| k.clone());
            if let Some(victim_key) = victim {
                map.remove(&victim_key);
            }
        }
        map.insert(key, generation);
    }

    fn claim_writer_generation(
        &self,
        id: u64,
        path: &Path,
        source: Source,
        slots: &Pool<Reader>,
    ) -> Result<u64, ActorError> {
        let mut reg = self.state.lock().unwrap_or_else(|p| p.into_inner());
        let Some(entry) = reg.entries.get(&id) else {
            return Err(unavailable(Failure::Closed));
        };
        if entry.phase != Phase::Active(source) || reg.by_physical.get(&source.db) != Some(&id) {
            return Err(changed());
        }
        slots.check().map_err(unavailable)?;
        let reg = &mut *reg;
        let generation = reg.next_writer_gen;
        reg.next_writer_gen = reg.next_writer_gen.wrapping_add(1).max(1);
        reg.live_writer_gens.insert(generation);
        let live = &reg.live_writer_gens;
        Self::insert_bounded_writer_gen(
            &mut reg.latest_writer_gen_by_physical,
            live,
            source.db,
            generation,
        );
        Self::insert_bounded_writer_gen(
            &mut reg.latest_writer_gen_by_path,
            live,
            path.to_owned(),
            generation,
        );
        Ok(generation)
    }

    fn verify_writer_generation(
        &self,
        writer_gen: u64,
        path: &Path,
        db: (u64, u64),
    ) -> Result<(), ActorError> {
        let reg = self.state.lock().unwrap_or_else(|p| p.into_inner());
        if !reg.live_writer_gens.contains(&writer_gen)
            || reg.latest_writer_gen_by_physical.get(&db) != Some(&writer_gen)
            || reg.latest_writer_gen_by_path.get(path) != Some(&writer_gen)
        {
            return Err(changed());
        }
        Ok(())
    }

    fn revoke_writer_generation(&self, writer_gen: u64) {
        if writer_gen == 0 {
            return;
        }
        let mut reg = self.state.lock().unwrap_or_else(|p| p.into_inner());
        reg.live_writer_gens.remove(&writer_gen);
    }
    fn alloc_token(reg: &mut RoPoolRegistryState) -> u64 {
        let id = reg.next_token_id;
        reg.next_token_id = reg.next_token_id.wrapping_add(1);
        if reg.next_token_id == 0 {
            reg.next_token_id = 1;
        }
        id
    }

    fn retire_locked(reg: &mut RoPoolRegistryState, id: u64) {
        let Some(entry) = reg.entries.get_mut(&id) else {
            return;
        };
        if matches!(entry.phase, Phase::Retiring(_)) {
            return;
        }
        let src = match entry.phase {
            Phase::Active(s) => Some(s),
            Phase::Reserving => entry.reserved_source.take(),
            Phase::Retiring(s) => s,
        };
        entry.phase = Phase::Retiring(src);
        let logical = entry.logical.clone();
        if reg.by_logical.get(&logical) == Some(&id) {
            reg.by_logical.remove(&logical);
        }
    }

    fn retire_if_unowned_locked(reg: &mut RoPoolRegistryState, id: u64) -> bool {
        let Some(entry) = reg.entries.get(&id) else {
            return false;
        };
        if !entry.has_no_owners() {
            return false;
        }
        Self::retire_locked(reg, id);
        true
    }

    fn retire_without_closing(&self, id: u64) {
        let mut reg = self.state.lock().unwrap_or_else(|p| p.into_inner());
        Self::retire_locked(&mut reg, id);
    }

    fn retire_if_bound(&self, id: u64, expected: Source) {
        let mut reg = self.state.lock().unwrap_or_else(|p| p.into_inner());
        let matches = reg.entries.get(&id).is_some_and(|e| match e.phase {
            Phase::Active(s) => s == expected,
            Phase::Reserving => e.reserved_source == Some(expected),
            Phase::Retiring(_) => false,
        });
        if matches {
            Self::retire_locked(&mut reg, id);
        }
    }

    fn enter_attempt(
        &self,
        mut route: RouteToken,
        deadline: Instant,
    ) -> Result<CallerToken, ActorError> {
        let Some((id, route_id, slots)) = route.state.take() else {
            return Err(unavailable(Failure::Closed));
        };
        #[cfg(test)]
        {
            let hook = BEFORE_BEGIN_ATTEMPT_HOOK
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone();
            if let Some(f) = hook {
                f(id);
            }
        }
        let outcome = {
            let mut reg = self.state.lock().unwrap_or_else(|p| p.into_inner());
            let Some(entry) = reg.entries.get_mut(&id) else {
                drop(reg);
                drop(slots);
                return Err(unavailable(Failure::Closed));
            };
            let removed = entry.pending_routes.remove(route_id);
            debug_assert!(removed);
            if remaining(deadline, Instant::now()).is_none() {
                let should_close = Self::retire_if_unowned_locked(&mut reg, id);
                Err((unavailable(Failure::Busy), should_close, slots))
            } else if matches!(entry.phase, Phase::Retiring(_)) {
                let should_close = Self::retire_if_unowned_locked(&mut reg, id);
                Err((unavailable(Failure::Closed), should_close, slots))
            } else {
                let caller_id = Self::alloc_token(&mut reg);
                let entry = reg.entries.get_mut(&id).expect("entry checked above");
                entry.active_callers.insert(caller_id);
                Ok(CallerToken::tracked(id, caller_id, slots))
            }
        };
        match outcome {
            Ok(caller) => Ok(caller),
            Err((err, should_close, slots)) => {
                if should_close {
                    slots.close();
                }
                drop(slots);
                Err(err)
            }
        }
    }

    fn enter_from_holder(
        &self,
        holder: &HolderHandle,
        deadline: Instant,
    ) -> Result<CallerToken, ActorError> {
        #[cfg(test)]
        {
            let hook = BEFORE_BEGIN_ATTEMPT_HOOK
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone();
            if let Some(f) = hook {
                f(holder.id);
            }
        }
        let mut reg = self.state.lock().unwrap_or_else(|p| p.into_inner());
        let Some(entry) = reg.entries.get(&holder.id) else {
            return Err(unavailable(Failure::Closed));
        };
        debug_assert!(entry.long_lived_holders.contains(holder.token_id));
        if remaining(deadline, Instant::now()).is_none() {
            return Err(unavailable(Failure::Busy));
        }
        if matches!(entry.phase, Phase::Retiring(_)) {
            return Err(unavailable(Failure::Closed));
        }
        let caller_id = Self::alloc_token(&mut reg);
        let entry = reg
            .entries
            .get_mut(&holder.id)
            .expect("entry checked above");
        entry.active_callers.insert(caller_id);
        Ok(CallerToken::tracked(
            holder.id,
            caller_id,
            holder.slots.clone(),
        ))
    }

    fn return_route(&self, id: u64, route_id: u64, slots: Arc<Pool<Reader>>) {
        let should_close = {
            let mut reg = self.state.lock().unwrap_or_else(|p| p.into_inner());
            let Some(entry) = reg.entries.get_mut(&id) else {
                return;
            };
            let removed = entry.pending_routes.remove(route_id);
            debug_assert!(removed);
            Self::retire_if_unowned_locked(&mut reg, id)
        };
        if should_close {
            slots.close();
        }
        drop(slots);
    }

    fn return_caller(&self, id: u64, caller_id: u64, slots: Arc<Pool<Reader>>) {
        let should_close = {
            let mut reg = self.state.lock().unwrap_or_else(|p| p.into_inner());
            let Some(entry) = reg.entries.get_mut(&id) else {
                return;
            };
            let removed = entry.active_callers.remove(caller_id);
            debug_assert!(removed);
            Self::retire_if_unowned_locked(&mut reg, id)
        };
        if should_close {
            slots.close();
        }
        drop(slots);
    }

    fn return_holder(&self, id: u64, holder_id: u64, writer_gen: u64, slots: Arc<Pool<Reader>>) {
        let should_close = {
            let mut reg = self.state.lock().unwrap_or_else(|p| p.into_inner());
            if writer_gen != 0 {
                reg.live_writer_gens.remove(&writer_gen);
            }
            let Some(entry) = reg.entries.get_mut(&id) else {
                return;
            };
            let removed = entry.long_lived_holders.remove(holder_id);
            debug_assert!(removed);
            Self::retire_if_unowned_locked(&mut reg, id)
        };
        if should_close {
            slots.close();
        }
        drop(slots);
    }

    fn begin_worker(&self, id: u64, deadline: Instant) -> Result<WorkerToken, ActorError> {
        #[cfg(test)]
        {
            let hook = BEFORE_BEGIN_WORKER_LOCK_HOOK
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone();
            if let Some(f) = hook {
                f(id, deadline);
            }
        }
        let mut reg = self.state.lock().unwrap_or_else(|p| p.into_inner());
        let Some(entry) = reg.entries.get(&id) else {
            return Err(unavailable(Failure::Closed));
        };
        if remaining(deadline, Instant::now()).is_none() {
            return Err(unavailable(Failure::Busy));
        }
        if matches!(entry.phase, Phase::Retiring(_)) {
            return Err(unavailable(Failure::Closed));
        }
        let worker_id = Self::alloc_token(&mut reg);
        let entry = reg.entries.get_mut(&id).expect("entry checked above");
        entry.active_workers.insert(worker_id);
        Ok(WorkerToken::tracked(id, worker_id))
    }

    fn return_worker(&self, id: u64, worker_id: u64) {
        let mut reg = self.state.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(entry) = reg.entries.get_mut(&id) {
            let removed = entry.active_workers.remove(worker_id);
            debug_assert!(removed);
        }
    }

    fn admit_attempt(
        &self,
        id: u64,
        caller: &CallerToken,
        proof: Option<AttemptProof>,
        slots: &Arc<Pool<Reader>>,
        deadline: Instant,
        mint_holder: bool,
    ) -> Result<Option<Arc<HolderHandle>>, ActorError> {
        let mut reg = self.state.lock().unwrap_or_else(|p| p.into_inner());
        if remaining(deadline, Instant::now()).is_none() {
            return Err(unavailable(Failure::Busy));
        }
        if slots.check().is_err() {
            return Err(unavailable(Failure::Closed));
        }
        #[cfg(test)]
        {
            let hook = AFTER_PROMOTE_SLOTS_CHECK_HOOK
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone();
            if let Some(f) = hook {
                f(id, deadline);
            }
        }
        if remaining(deadline, Instant::now()).is_none() {
            return Err(unavailable(Failure::Busy));
        }
        let caller_id = caller
            .token_id()
            .ok_or_else(|| unavailable(Failure::Closed))?;
        let holder_id = if mint_holder {
            Some(Self::alloc_token(&mut reg))
        } else {
            None
        };
        let Some(entry) = reg.entries.get_mut(&id) else {
            return Err(unavailable(Failure::Closed));
        };
        if !entry.active_callers.contains(caller_id) {
            return Err(unavailable(Failure::Closed));
        }
        match proof {
            Some(AttemptProof::Bound(src)) => match entry.phase {
                Phase::Active(s) => {
                    if src != s {
                        return Err(changed());
                    }
                }
                Phase::Reserving => {
                    if entry.reserved_source != Some(src) {
                        return Err(changed());
                    }
                    entry.phase = Phase::Active(src);
                    entry.reserved_source = None;
                }
                Phase::Retiring(_) => return Err(unavailable(Failure::Closed)),
            },
            Some(AttemptProof::VerifiedMissing) => match entry.phase {
                Phase::Reserving if entry.reserved_source.is_none() => {}
                Phase::Reserving | Phase::Active(_) => return Err(changed()),
                Phase::Retiring(_) => return Err(unavailable(Failure::Closed)),
            },
            None => {
                if mint_holder {
                    return Err(changed());
                }
                if matches!(entry.phase, Phase::Retiring(_)) {
                    return Err(unavailable(Failure::Closed));
                }
            }
        }
        let holder = holder_id.map(|token_id| {
            entry.long_lived_holders.insert(token_id);
            Arc::new(HolderHandle {
                id,
                token_id,
                slots: slots.clone(),
                writer_source: std::sync::OnceLock::new(),
                writer_gen: AtomicU64::new(0),
                actor_shutdown: AtomicBool::new(false),
                writer_invalidated: AtomicBool::new(false),
            })
        });
        Ok(holder)
    }

    fn is_retiring(&self, id: u64) -> bool {
        let reg = self.state.lock().unwrap_or_else(|p| p.into_inner());
        reg.entries
            .get(&id)
            .is_some_and(|e| matches!(e.phase, Phase::Retiring(_)))
    }

    fn mark_reaped(&self, id: u64) {
        let removed = {
            let mut reg = self.state.lock().unwrap_or_else(|p| p.into_inner());
            if let Some(entry) = reg.entries.remove(&id) {
                if reg.by_logical.get(&entry.logical) == Some(&id) {
                    reg.by_logical.remove(&entry.logical);
                }
                if let Some(db_key) = entry.physical_db()
                    && reg.by_physical.get(&db_key) == Some(&id)
                {
                    reg.by_physical.remove(&db_key);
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

    #[cfg(test)]
    fn stats(&self) -> (usize, usize, usize, usize) {
        let reg = self.state.lock().unwrap_or_else(|p| p.into_inner());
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
        )
    }

    #[cfg(test)]
    fn await_no_retiring(&self) {
        let (reg, _) = self
            .reaped
            .wait_timeout_while(
                self.state.lock().unwrap_or_else(|p| p.into_inner()),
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

#[cfg(test)]
type DropHookFactory = Box<dyn Fn(&Path) -> Option<Box<dyn FnOnce() + Send>> + Send + Sync>;

#[cfg(test)]
static DROP_HOOK_FACTORY: Mutex<Option<DropHookFactory>> = Mutex::new(None);

#[cfg(test)]
type BeforeBindHook = Arc<dyn Fn(&Path) + Send + Sync>;

#[cfg(test)]
static BEFORE_BIND_HOOK: Mutex<Option<BeforeBindHook>> = Mutex::new(None);

#[cfg(test)]
static AFTER_ROUTE_UPGRADE_HOOK: Mutex<Option<BeforeBindHook>> = Mutex::new(None);

#[cfg(test)]
static AFTER_OPEN_HOOK: Mutex<Option<BeforeBindHook>> = Mutex::new(None);

#[cfg(test)]
type HolderDropHook = Box<dyn FnOnce(u64) + Send>;

#[cfg(test)]
static BEFORE_HOLDER_DROP_LOCK_HOOK: Mutex<Option<HolderDropHook>> = Mutex::new(None);

#[cfg(test)]
type PoolIdHook = Arc<dyn Fn(u64) + Send + Sync>;

#[cfg(test)]
type PromoteDeadlineHook = Arc<dyn Fn(u64, Instant) + Send + Sync>;

#[cfg(test)]
static WORKER_ATTEMPT_DROP_HOOK: Mutex<Option<PoolIdHook>> = Mutex::new(None);

#[cfg(test)]
static BEFORE_BEGIN_ATTEMPT_HOOK: Mutex<Option<PoolIdHook>> = Mutex::new(None);

#[cfg(test)]
static BEFORE_BEGIN_WORKER_LOCK_HOOK: Mutex<Option<PromoteDeadlineHook>> = Mutex::new(None);

#[cfg(test)]
static AFTER_ROUTE_SLOTS_CHECK_HOOK: Mutex<Option<PromoteDeadlineHook>> = Mutex::new(None);

#[cfg(test)]
static BEFORE_PROMOTE_HOOK: Mutex<Option<BeforeBindHook>> = Mutex::new(None);

#[cfg(test)]
static BEFORE_ROUTE_LOCK_HOOK: Mutex<Option<BeforeBindHook>> = Mutex::new(None);

#[cfg(test)]
static BEFORE_BIND_LOCK_HOOK: Mutex<Option<BeforeBindHook>> = Mutex::new(None);

#[cfg(test)]
static AFTER_PROMOTE_SLOTS_CHECK_HOOK: Mutex<Option<PromoteDeadlineHook>> = Mutex::new(None);

impl RoPool {
    #[cfg(test)]
    pub(in crate::matter) fn route(home: &Path) -> Result<RoutedPool, ActorError> {
        let deadline = crate::ReadDeadline::after(Duration::from_secs(5));
        Self::route_until(home, deadline)
    }

    pub(in crate::matter) fn route_until(
        home: &Path,
        deadline: Instant,
    ) -> Result<RoutedPool, ActorError> {
        let entered = Instant::now();
        let wait_until = deadline.min(entered + Duration::from_millis(50));
        if remaining(wait_until, entered).is_none() {
            return Err(unavailable(Failure::Busy));
        }
        let path = home.join(super::super::super::MATTER_DATABASE);
        loop {
            if remaining(wait_until, Instant::now()).is_none() {
                return Err(unavailable(Failure::Busy));
            }
            #[cfg(test)]
            {
                let hook = BEFORE_ROUTE_LOCK_HOOK
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .clone();
                if let Some(f) = hook {
                    f(&path);
                }
            }
            let stale_pool: Option<Arc<RoPool>>;
            let expired_after_check: bool;
            {
                let mut reg = POOLS.state.lock().unwrap_or_else(|p| p.into_inner());
                let Some(left) = remaining(wait_until, Instant::now()) else {
                    return Err(unavailable(Failure::Busy));
                };
                if let Some(&id) = reg.by_logical.get(&path) {
                    let upgraded = reg
                        .entries
                        .get(&id)
                        .filter(|entry| !matches!(entry.phase, Phase::Retiring(_)))
                        .and_then(|entry| entry.pool.upgrade());
                    if let Some(pool) = upgraded {
                        #[cfg(test)]
                        {
                            let hook = AFTER_ROUTE_UPGRADE_HOOK.lock().unwrap().clone();
                            if let Some(f) = hook {
                                f(&path);
                            }
                        }
                        if pool.slots.check().is_ok() {
                            #[cfg(test)]
                            {
                                let hook = AFTER_ROUTE_SLOTS_CHECK_HOOK
                                    .lock()
                                    .unwrap_or_else(|e| e.into_inner())
                                    .clone();
                                if let Some(f) = hook {
                                    f(id, wait_until);
                                }
                            }
                            if remaining(wait_until, Instant::now()).is_none() {
                                // Deadline expired across nested `slots.check()`;
                                // preserve the healthy pool and drop our local ref
                                // strictly outside `POOLS.state` lock.
                                stale_pool = Some(pool);
                                expired_after_check = true;
                            } else {
                                let route_id = RoPoolRegistry::alloc_token(&mut reg);
                                if let Some(entry) = reg.entries.get_mut(&id) {
                                    entry.pending_routes.insert(route_id);
                                    let slots = pool.slots.clone();
                                    return Ok(RoutedPool {
                                        pool,
                                        route: RouteToken::tracked(id, route_id, slots),
                                    });
                                }
                                stale_pool = Some(pool);
                                expired_after_check = false;
                            }
                        } else {
                            RoPoolRegistry::retire_locked(&mut reg, id);
                            stale_pool = Some(pool);
                            expired_after_check = false;
                        }
                    } else {
                        RoPoolRegistry::retire_locked(&mut reg, id);
                        stale_pool = None;
                        expired_after_check = false;
                    }
                } else {
                    stale_pool = None;
                    expired_after_check = false;
                }
                if stale_pool.is_none() {
                    debug_assert!(
                        reg.entries.values().all(|e| {
                            matches!(e.phase, Phase::Retiring(_)) || !e.has_no_owners()
                        })
                    );
                    if reg.entries.len() < MAX_MATTER_POOLS {
                        let id = reg.next_id;
                        reg.next_id = reg.next_id.wrapping_add(1);
                        let route_id = RoPoolRegistry::alloc_token(&mut reg);
                        let slots = Pool::with_hooks(
                            RO_POOL_SIZE,
                            Some(|k: &Reader| {
                                let _ = k.kernel.db.execute_batch("PRAGMA shrink_memory;");
                            }),
                            Some(Box::new(move || {
                                POOLS.mark_reaped(id);
                            })),
                        );
                        let pool = Arc::new(Self {
                            id,
                            path: path.clone(),
                            source: std::sync::OnceLock::new(),
                            slots: slots.clone(),
                            registrations: Default::default(),
                            prior: Arc::default(),
                        });
                        let mut pending_routes = TokenSet::default();
                        pending_routes.insert(route_id);
                        reg.entries.insert(
                            id,
                            PoolEntry {
                                logical: path.clone(),
                                pool: Arc::downgrade(&pool),
                                phase: Phase::Reserving,
                                reserved_source: None,
                                pending_routes,
                                active_callers: TokenSet::default(),
                                active_workers: TokenSet::default(),
                                long_lived_holders: TokenSet::default(),
                            },
                        );
                        reg.by_logical.insert(path, id);
                        return Ok(RoutedPool {
                            pool,
                            route: RouteToken::tracked(id, route_id, slots),
                        });
                    }
                    let has_retiring = reg
                        .entries
                        .values()
                        .any(|e| matches!(e.phase, Phase::Retiring(_)));
                    if has_retiring {
                        let _guard = POOLS
                            .reaped
                            .wait_timeout(reg, left)
                            .unwrap_or_else(|e| e.into_inner())
                            .0;
                        continue;
                    }
                    return Err(unavailable(Failure::Busy));
                }
            }
            // Drop any rejected/expired `Arc<RoPool>` strictly outside `POOLS.state` lock so
            // dropping the final strong reference never re-enters `POOLS.state.lock()`.
            if let Some(pool) = stale_pool {
                drop(pool);
            }
            if expired_after_check {
                return Err(unavailable(Failure::Busy));
            }
        }
    }

    pub(in crate::matter) fn existing(home: &Path) -> Result<HeldPool, ActorError> {
        let deadline = crate::ReadDeadline::after(Duration::from_secs(5));
        let routed = Self::route_until(home, deadline)?;
        let (pool, caller) = routed.enter_attempt(deadline)?;
        let source = pool.verify_source_until(deadline)?;
        pool.slots.check().map_err(unavailable)?;
        let holder = POOLS
            .admit_attempt(
                pool.id,
                &caller,
                Some(AttemptProof::Bound(source)),
                &pool.slots,
                deadline,
                true,
            )?
            .ok_or_else(|| unavailable(Failure::Closed))?;
        drop(caller);
        Ok(HeldPool { pool, holder })
    }

    pub(in crate::matter) fn accepting(&self) -> bool {
        self.slots.check().is_ok()
    }

    pub(in crate::matter) fn bound(&self) -> bool {
        self.source.get().is_some()
    }

    /// Single registration/phase/physical/slots validation helper for hot-path
    /// `bind_until` (Level 1 `POOLS.state` -> Level 2 `slots.state` lock DAG).
    fn verify_registered_hot(&self, source: Source, deadline: Instant) -> Result<(), ActorError> {
        let reg = POOLS.state.lock().unwrap_or_else(|p| p.into_inner());
        if remaining(deadline, Instant::now()).is_none() {
            return Err(unavailable(Failure::Busy));
        }
        let Some(entry) = reg.entries.get(&self.id) else {
            return Err(unavailable(Failure::Closed));
        };
        let same_gen_live = match entry.phase {
            Phase::Active(s) => s == source,
            Phase::Reserving => entry.reserved_source == Some(source),
            Phase::Retiring(_) => return Err(unavailable(Failure::Closed)),
        };
        if !same_gen_live || reg.by_physical.get(&source.db) != Some(&self.id) {
            return Err(changed());
        }
        self.slots.check().map_err(unavailable)?;
        if remaining(deadline, Instant::now()).is_none() {
            return Err(unavailable(Failure::Busy));
        }
        Ok(())
    }

    fn bind_until(&self, deadline: Instant) -> Result<Source, ActorError> {
        if remaining(deadline, Instant::now()).is_none() {
            return Err(unavailable(Failure::Busy));
        }
        if let Some(&source) = self.source.get() {
            self.verify_registered_hot(source, deadline)?;
            if let Err(err) = source.verify(&self.path) {
                POOLS.retire_if_bound(self.id, source);
                return Err(err);
            }
            self.verify_registered_hot(source, deadline)?;
            return Ok(source);
        }
        self.slots.check().map_err(unavailable)?;
        let source = Source::capture(&self.path)?;
        #[cfg(test)]
        {
            let hook = BEFORE_BIND_HOOK.lock().unwrap().clone();
            if let Some(f) = hook {
                f(&self.path);
            }
        }
        let after_capture = Instant::now();
        if remaining(deadline, after_capture).is_none() {
            return Err(unavailable(Failure::Busy));
        }
        let wait_until = deadline.min(after_capture + Duration::from_millis(50));
        loop {
            if remaining(wait_until, Instant::now()).is_none() {
                return Err(unavailable(Failure::Busy));
            }
            #[cfg(test)]
            {
                let hook = BEFORE_BIND_LOCK_HOOK
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .clone();
                if let Some(f) = hook {
                    f(&self.path);
                }
            }
            let mismatch: Option<Source>;
            {
                let mut reg = POOLS.state.lock().unwrap_or_else(|p| p.into_inner());
                let Some(left) = remaining(wait_until, Instant::now()) else {
                    return Err(unavailable(Failure::Busy));
                };
                let Some(entry) = reg.entries.get(&self.id) else {
                    return Err(unavailable(Failure::Closed));
                };
                if matches!(entry.phase, Phase::Retiring(_)) {
                    return Err(unavailable(Failure::Closed));
                }
                self.slots.check().map_err(unavailable)?;
                let Some(left) = remaining(wait_until, Instant::now()) else {
                    return Err(unavailable(Failure::Busy));
                };
                if let Some(&bound) = self.source.get() {
                    if bound == source && reg.by_physical.get(&bound.db) == Some(&self.id) {
                        return Ok(bound);
                    }
                    mismatch = Some(bound);
                } else if let Some(&owner_id) = reg.by_physical.get(&source.db)
                    && owner_id != self.id
                {
                    let owner_retiring = reg
                        .entries
                        .get(&owner_id)
                        .is_some_and(|e| matches!(e.phase, Phase::Retiring(_)));
                    if owner_retiring {
                        let _guard = POOLS
                            .reaped
                            .wait_timeout(reg, left)
                            .unwrap_or_else(|e| e.into_inner())
                            .0;
                        continue;
                    }
                    RoPoolRegistry::retire_locked(&mut reg, self.id);
                    return Err(changed());
                } else {
                    let bound = *self.source.get_or_init(|| source);
                    if bound != source {
                        mismatch = Some(bound);
                    } else {
                        reg.by_physical.insert(source.db, self.id);
                        if let Some(e) = reg.entries.get_mut(&self.id) {
                            e.reserved_source = Some(source);
                        }
                        return Ok(source);
                    }
                }
            }
            if let Some(bound) = mismatch {
                if remaining(deadline, Instant::now()).is_none() {
                    return Err(unavailable(Failure::Busy));
                }
                // Distinguish a stale pre-bind capture from an actual on-disk
                // source change strictly outside POOLS.state lock, then retire
                // only this generation if disk no longer matches `bound`. A
                // single path re-check cannot detect an external A -> B -> A swap-back.
                if bound.verify(&self.path).is_err() {
                    POOLS.retire_if_bound(self.id, bound);
                }
                return Err(changed());
            }
        }
    }

    #[cfg(test)]
    pub(in crate::matter) fn await_return(&self) {
        self.slots.await_return()
    }

    #[cfg(test)]
    pub(in crate::matter) fn occupied(&self) -> usize {
        self.slots.occupied()
    }

    pub(super) fn close(&self) {
        POOLS.retire_without_closing(self.id);
        self.slots.close();
    }

    fn verify_source_until(&self, deadline: Instant) -> Result<Source, ActorError> {
        match self.bind_until(deadline) {
            Ok(source) => Ok(source),
            Err(error) => {
                if POOLS.is_retiring(self.id) {
                    self.slots.close();
                }
                Err(error)
            }
        }
    }

    pub(super) fn verify_source(&self) -> Result<(), ActorError> {
        self.verify_source_until(crate::ReadDeadline::after(Duration::from_secs(5)))
            .map(|_| ())
    }

    pub(in crate::matter) fn verify(&self) -> Result<(), ActorError> {
        self.verify_source()?;
        self.slots.check().map_err(unavailable)
    }

    /// Worker-thread verification: only genuine fencing or alias conflicts mark
    /// the pool Retiring inside `bind_until`; per-caller `Busy` timeouts settle
    /// only themselves and return the verified physical source for this attempt.
    fn verify_in_worker(&self, deadline: Instant) -> Result<Source, ActorError> {
        let source = self.bind_until(deadline)?;
        self.slots.check().map_err(unavailable)?;
        Ok(source)
    }

    pub(super) fn shrink_idle(&self) {
        self.slots.request_shrink();
    }

    fn run_with_caller<T: Send + 'static>(
        pool: Arc<Self>,
        caller: CallerToken,
        deadline: Instant,
        wait_until: Instant,
        compat: bool,
        f: impl FnOnce(&MatterKernelV10) -> Result<T, ActorError> + Send + 'static,
    ) -> Result<T, ActorError> {
        if remaining(deadline, Instant::now()).is_none() {
            return Err(unavailable(Failure::Busy));
        }
        let worker_token = POOLS.begin_worker(pool.id, deadline)?;
        let background = crate::ReadDeadline::is_background();
        let worker_pool = pool.clone();
        let out = pool
            .slots
            .execute(deadline, wait_until, move |slot| {
                let _worker = worker_token;
                let pool = worker_pool;
                let _guard = if background {
                    crate::ReadDeadline::background(deadline)
                } else {
                    crate::ReadDeadline::enter(deadline)
                };
                let res = pool.read_slot(slot, deadline, wait_until, compat, f);
                if POOLS.is_retiring(pool.id) {
                    pool.slots.close();
                }
                res
            })
            .map_err(unavailable);
        if POOLS.is_retiring(pool.id) {
            pool.slots.close();
        }
        let (value, source) = out??;
        POOLS.admit_attempt(
            pool.id,
            &caller,
            Some(AttemptProof::Bound(source)),
            &pool.slots,
            deadline,
            false,
        )?;
        drop(caller);
        Ok(value)
    }

    fn read_slot<T>(
        &self,
        slot: &mut Slot<Reader>,
        deadline: Instant,
        wait_until: Instant,
        compat: bool,
        f: impl FnOnce(&MatterKernelV10) -> Result<T, ActorError>,
    ) -> Result<(T, Source), ActorError> {
        let (value, source) = self.with_reader(slot, deadline, wait_until, compat, f)?;
        slot.recycle_until(Some(deadline)).map_err(unavailable)?;
        Ok((value, source))
    }

    fn with_reader<T>(
        &self,
        slot: &mut Slot<Reader>,
        deadline: Instant,
        wait_until: Instant,
        compat: bool,
        f: impl FnOnce(&MatterKernelV10) -> Result<T, ActorError>,
    ) -> Result<(T, Source), ActorError> {
        let src1 = self.verify_in_worker(deadline)?;
        #[cfg(test)]
        {
            let hook = AFTER_OPEN_HOOK.lock().unwrap().clone();
            if let Some(f) = hook {
                f(&self.path);
            }
        }
        if slot.reader.is_none() {
            let home = self
                .path
                .parent()
                .and_then(Path::parent)
                .ok_or_else(changed)?;
            let k = MatterKernelV10::open_readonly_until(home, deadline, wait_until)
                .map_err(ActorError::from_kernel)?;

            let src2 = self.verify_in_worker(deadline)?;
            if src2 != src1 {
                return Err(changed());
            }
            #[cfg(test)]
            let drop_hook = DROP_HOOK_FACTORY
                .lock()
                .unwrap()
                .as_ref()
                .and_then(|factory| factory(&self.path));
            slot.reader = Some(Reader {
                kernel: k,
                compat: false,
                #[cfg(test)]
                drop_hook,
            });
        }
        let reader = slot.reader.as_mut().ok_or_else(changed)?;
        let k = &reader.kernel;
        super::super::remaining(deadline).map_err(ActorError::from_kernel)?;
        k.db.busy_timeout(wait_until.saturating_duration_since(Instant::now()))
            .map_err(ActorError::from_sql)?;
        // The VM hook runs on the borrowing thread. No deferred interrupt can
        // escape the loan. Errors or unwind drop the handle instead of reusing it.
        k.db.progress_handler(256, Some(move || Instant::now() >= deadline));
        if compat && !reader.compat {
            super::super::apply_compat_schema(&k.db).map_err(ActorError::from_sql)?;
            reader.compat = true;
        }
        super::super::remaining(deadline).map_err(ActorError::from_kernel)?;
        let result = f(k);
        k.db.progress_handler(0, None::<fn() -> bool>);
        super::super::remaining(deadline).map_err(ActorError::from_kernel)?;
        let result = result?;
        if !k.db.is_autocommit() {
            return Err(store_error("unfinished_read_transaction"));
        }
        let src3 = self.verify_in_worker(deadline)?;
        if src3 != src1 {
            return Err(changed());
        }
        if remaining(deadline, Instant::now()).is_none() {
            return Err(unavailable(Failure::Busy));
        }
        Ok((result, src3))
    }
}

impl From<ActorError> for Error {
    fn from(e: ActorError) -> Self {
        match e.kind {
            ActorErrorKind::Schema(v) => Error::Version(v),
            ActorErrorKind::Fenced | ActorErrorKind::Shutdown => Error::Fenced,
            ActorErrorKind::Invalid => Error::Invalid,
            ActorErrorKind::Store => Error::Unknown,
            ActorErrorKind::Busy | ActorErrorKind::Locked => {
                Error::Sql(rusqlite::Error::SqliteFailure(
                    rusqlite::ffi::Error::new(if e.kind == ActorErrorKind::Busy {
                        rusqlite::ffi::SQLITE_BUSY
                    } else {
                        rusqlite::ffi::SQLITE_LOCKED
                    }),
                    Some(e.message),
                ))
            }
        }
    }
}

pub(in crate::matter) struct Loan<'a> {
    pool: &'a RoPool,
    slot: &'a mut Slot<Reader>,
    deadline: Instant,
    wait: Instant,
    verified: Option<AttemptProof>,
}
impl Loan<'_> {
    fn record_bound(&mut self, source: Source) -> Result<(), ActorError> {
        match self.verified {
            None => {
                self.verified = Some(AttemptProof::Bound(source));
                Ok(())
            }
            Some(AttemptProof::Bound(prev)) if prev == source => Ok(()),
            Some(_) => Err(changed()),
        }
    }

    pub(in crate::matter) fn registrations(&self) -> &crate::matter::query::Pending {
        &self.pool.registrations
    }

    pub(in crate::matter) fn verify_source(&mut self) -> Result<(), ActorError> {
        let source = self.pool.verify_in_worker(self.deadline)?;
        self.record_bound(source)
    }

    pub(in crate::matter) fn confirm_missing(&mut self) -> Result<(), ActorError> {
        if self.pool.bound() {
            return Err(changed());
        }
        match self.verified {
            None | Some(AttemptProof::VerifiedMissing) => {
                self.verified = Some(AttemptProof::VerifiedMissing);
                Ok(())
            }
            Some(AttemptProof::Bound(_)) => Err(changed()),
        }
    }

    // Bind the temporary caller inside the same read transaction and always
    // roll it back. A failed cleanup quarantines the physical connection.
    pub(in crate::matter) fn scoped<T>(
        &mut self,
        bot: Option<String>,
        query: impl FnOnce(&Connection) -> T,
    ) -> Result<T, ActorError> {
        let (value, source) =
            self.pool
                .with_reader(self.slot, self.deadline, self.wait, true, move |kernel| {
                    let tx = kernel
                        .db
                        .unchecked_transaction()
                        .map_err(ActorError::from_sql)?;
                    super::super::version(&tx).map_err(ActorError::from_kernel)?;
                    if let Some(id) = bot {
                        tx.prepare_cached("INSERT INTO temp.caller VALUES(?1)")
                            .and_then(|mut s| s.execute([id]))
                            .map_err(ActorError::from_sql)?;
                    }
                    let value = query(&tx);
                    tx.rollback().map_err(ActorError::from_sql)?;
                    Ok(value)
                })?;
        self.record_bound(source)?;
        Ok(value)
    }
}
impl RoPool {
    fn bounded_with_caller<T: Send + 'static, X: Send + 'static>(
        pool: Arc<Self>,
        caller: CallerToken,
        deadline: Instant,
        mint_holder: bool,
        run: impl FnOnce(&mut Loan<'_>) -> Result<T, X> + Send + 'static,
    ) -> Result<Result<(T, Option<HeldPool>), X>, ActorError> {
        let now = Instant::now();
        if remaining(deadline, now).is_none() {
            return Err(unavailable(Failure::Busy));
        }
        let worker_token = POOLS.begin_worker(pool.id, deadline)?;
        let wait = deadline.min(now + Duration::from_millis(50));
        let background = crate::ReadDeadline::is_background();
        let worker_pool = pool.clone();
        let out = pool
            .slots
            .execute(deadline, wait, move |slot| {
                let _worker = worker_token;
                let pool = worker_pool;
                let _guard = if background {
                    crate::ReadDeadline::background(deadline)
                } else {
                    crate::ReadDeadline::enter(deadline)
                };
                let mut loan = Loan {
                    pool: &pool,
                    slot,
                    deadline,
                    wait,
                    verified: None,
                };
                let result = run(&mut loan);
                let proof = loan.verified;
                if result.is_ok() {
                    slot.recycle_until(Some(deadline)).map_err(unavailable)?;
                }
                if POOLS.is_retiring(pool.id) {
                    pool.slots.close();
                }
                Ok((result, proof))
            })
            .map_err(unavailable);
        if POOLS.is_retiring(pool.id) {
            pool.slots.close();
        }
        let (inner, proof) = out??;
        match inner {
            Ok(value) => {
                #[cfg(test)]
                {
                    let hook = BEFORE_PROMOTE_HOOK
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .clone();
                    if let Some(f) = hook {
                        f(&pool.path);
                    }
                }
                let holder = POOLS.admit_attempt(
                    pool.id,
                    &caller,
                    proof,
                    &pool.slots,
                    deadline,
                    mint_holder,
                )?;
                drop(caller);
                let held = holder.map(|holder| HeldPool { pool, holder });
                Ok(Ok((value, held)))
            }
            Err(err) => {
                drop(caller);
                Ok(Err(err))
            }
        }
    }

    #[cfg(test)]
    pub(super) fn compat<T>(
        &self,
        bot: Option<&str>,
        f: impl FnOnce(&Connection) -> Result<T, ActorError>,
    ) -> Result<T, ActorError> {
        let deadline = crate::ReadDeadline::after(Duration::from_secs(5));
        let wait_until = deadline.min(Instant::now() + Duration::from_millis(50));
        let mut slot = self
            .slots
            .request(wait_until)
            .and_then(|r| r.wait())
            .map_err(unavailable)?;
        let out = self.read_slot(&mut slot, deadline, wait_until, true, |k| {
            let db = &k.db;
            if let Some(bot) = bot {
                db.prepare_cached("INSERT INTO temp.caller VALUES(?1)")
                    .and_then(|mut s| s.execute([bot]))
                    .map_err(ActorError::from_sql)?;
            }
            let value = f(db)?;
            if db.is_autocommit() {
                db.prepare_cached("DELETE FROM temp.caller")
                    .and_then(|mut s| s.execute([]))
                    .map_err(ActorError::from_sql)?;
            }
            Ok(value)
        });
        if POOLS.is_retiring(self.id) {
            self.slots.close();
        }
        out.map(|(value, _)| value)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::matter::{MatterQuery, MatterStore, MatterStoreError};
    use std::sync::atomic::AtomicUsize;

    // Serialize tests that saturate global POOLS or install global test hooks.
    static POOLS_TEST_LOCK: LazyLock<Mutex<()>> = LazyLock::new(Default::default);

    fn seed_matter_root(home: &Path) -> String {
        const BOT: &str = "a9b31a2e-96eb-45cc-959f-c496ed78c292";
        let mut kernel = MatterKernelV10::open_live(home).unwrap();
        let now = chrono::Utc::now().timestamp_millis();
        let host = crate::HostIdentity::new(
            "test-host",
            crate::HostSurface::Tui,
            std::process::id(),
            "fixture",
        )
        .unwrap();
        crate::HostLeaseStore::new(home)
            .acquire("scope", &host, now)
            .unwrap();
        let logical = kernel.register_bot("scope", BOT).unwrap();
        let state = kernel.workspace_writer_state("scope").unwrap().unwrap();
        kernel
            .acquire_or_renew_workspace_lease(
                "scope",
                host.host_id(),
                Some(state.generation),
                now,
                600_000,
            )
            .unwrap();
        logical
    }

    fn cold_counts(home: &Path) -> (i64, i64, i64) {
        let db = Connection::open_with_flags(
            home.join(crate::matter::MATTER_DATABASE),
            OpenFlags::SQLITE_OPEN_READ_ONLY,
        )
        .unwrap();
        let matters: i64 = db
            .query_row("SELECT count(*) FROM matters", [], |r| r.get(0))
            .unwrap();
        let outbox: i64 = db
            .query_row("SELECT count(*) FROM timeline_outbox", [], |r| r.get(0))
            .unwrap();
        let proj_seq: i64 = db
            .query_row(
                "SELECT projection_seq FROM workspace_writer WHERE workspace_id='scope'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        (matters, outbox, proj_seq)
    }

    #[test]
    fn warm_observations_recheck_format_and_failed_openings_release_slots() {
        let _guard = POOLS_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let root = tempfile::tempdir().unwrap();
        let home = root.path();
        let mut writer = MatterKernelV10::open_live(home).unwrap();
        let bot = "11111111-1111-4111-8111-111111111111";
        let id = writer.register_bot("ws", bot).unwrap();
        let direct = MatterKernelV10::open_live_readonly(home).unwrap();
        let version = writer
            .db
            .pragma_query_value(None, "user_version", |r| r.get::<_, i64>(0))
            .unwrap();
        let reader = DirectoryReader::open(home).unwrap();
        writer.db.pragma_update(None, "user_version", 99).unwrap();
        for _ in 0..7 {
            assert!(matches!(
                reader.lookup(&[("ws", bot)], false),
                Err(Error::Version(99))
            ));
        }
        writer
            .db
            .pragma_update(None, "user_version", version)
            .unwrap();
        let actor = MatterActor::open(home).unwrap();
        assert_eq!(
            actor.read_logical_for_bot("ws", bot).unwrap().as_deref(),
            Some(id.as_str())
        );
        assert!(actor.list_matters_fast("ws").unwrap().is_empty());
        assert!(actor.get_matter_summary("ws", "absent").unwrap().is_none());
        writer.db.pragma_update(None, "user_version", 99).unwrap();
        assert_eq!(
            actor.read_logical_for_bot("ws", bot).unwrap_err().kind,
            ActorErrorKind::Schema(99)
        );
        assert_eq!(
            actor.list_matters_fast("ws").unwrap_err().kind,
            ActorErrorKind::Schema(99)
        );
        assert_eq!(
            actor.get_matter_summary("ws", "absent").unwrap_err().kind,
            ActorErrorKind::Schema(99)
        );
        assert!(matches!(
            direct.logical_for_bot("ws", bot),
            Err(Error::Version(99))
        ));
        assert!(matches!(
            direct.logical_for_bots_all(),
            Err(Error::Version(99))
        ));
        writer
            .db
            .pragma_update(None, "user_version", version)
            .unwrap();
        assert_eq!(actor.read_logical_for_bot("ws", bot).unwrap(), Some(id));
        actor.shutdown();
        drop(reader);
        POOLS.await_no_retiring();
    }

    #[test]
    fn isolated_caller_unwind_and_close_during_read() {
        let _guard = POOLS_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let home = tempfile::tempdir().unwrap();
        let actor = MatterActor::open(home.path()).unwrap();
        let count = |db: &Connection| {
            db.query_row("SELECT count(*) FROM temp.caller", [], |r| {
                r.get::<_, usize>(0)
            })
            .map_err(ActorError::from_sql)
        };
        assert_eq!(actor.read_compat(Some("a"), count).unwrap(), 1);
        assert_eq!(actor.read(count).unwrap(), 0);
        assert!(
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let _ = actor.read_compat::<()>(Some("b"), |_| panic!("reader"));
            }))
            .is_err()
        );
        assert!(
            actor
                .read(|db| db.execute_batch("BEGIN").map_err(ActorError::from_sql))
                .is_err()
        );
        assert_eq!(actor.read(count).unwrap(), 0);
        let err = actor
            .read(|_| {
                actor.shutdown();
                Ok(())
            })
            .unwrap_err();
        assert_eq!(err.kind, ActorErrorKind::Shutdown);
        assert!(actor.read(count).is_err());
        POOLS.await_no_retiring();
    }

    #[test]
    #[cfg(unix)]
    fn root_replacement_fences_cached_owner_and_returning_loan() {
        let _guard = POOLS_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let root = tempfile::tempdir().unwrap();
        let home = root.path().join("current");
        let actor = actor_for(&home).unwrap();
        let other = root.path().join("replacement");
        drop(MatterKernelV10::open_live(&other).unwrap());
        let error = actor
            .read(|_| {
                std::fs::rename(&home, root.path().join("old")).unwrap();
                std::fs::rename(other, &home).unwrap();
                Ok(())
            })
            .unwrap_err();
        assert_eq!(error.kind, ActorErrorKind::Fenced);
        assert!(actor_for(&home).is_err());
        assert!(actor.snapshot_checked().is_err());
        assert!(actor.with_writer(None, |_| Ok(((), false))).is_err());
        evict_actor(&home);
        assert!(actor_for(&home).unwrap().snapshot_checked().is_ok());
        evict_actor(&home);
        POOLS.await_no_retiring();
    }

    #[test]
    fn zero_and_expired_deadlines_never_mutate_matter_pools_across_all_entrypoints() {
        let _guard = POOLS_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        POOLS.await_no_retiring();
        let root = tempfile::tempdir().unwrap();
        seed_matter_root(root.path());
        let before = POOLS.stats();
        let now = Instant::now();
        for dead in [now, now - Duration::from_millis(1)] {
            let _limit = crate::ReadDeadline::enter(dead);
            assert!(DirectoryReader::open(root.path()).err().unwrap().is_busy());
            assert!(matches!(
                MatterStore::new(root.path()).query("scope", MatterQuery::open_matters()),
                Err(MatterStoreError::Busy)
            ));
            assert!(all_logical(root.path()).unwrap_err().is_busy());
            assert!(
                crate::matter::v10::WaitLedger::new(root.path())
                    .armed("scope", None)
                    .is_err()
            );
            assert_eq!(POOLS.stats(), before);
        }
    }

    #[test]
    fn no_actor_last_ref_drop_and_try_enqueue_failure_never_block_or_drop_on_caller() {
        let _guard = POOLS_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        POOLS.await_no_retiring();
        let root = tempfile::tempdir().unwrap();
        let logical = seed_matter_root(root.path());
        const BOT: &str = "a9b31a2e-96eb-45cc-959f-c496ed78c292";
        let caller = std::thread::current().id();
        let caller_drops = Arc::new(AtomicUsize::new(0));
        let worker_drops = Arc::new(AtomicUsize::new(0));
        let (entered_tx, entered_rx) = mpsc::sync_channel(1);
        let (gate_tx, gate_rx) = mpsc::sync_channel(1);
        let target = root.path().join(crate::matter::MATTER_DATABASE);
        let entered = Arc::new(Mutex::new(Some(entered_tx)));
        let gate = Arc::new(Mutex::new(Some(gate_rx)));
        {
            let cd = caller_drops.clone();
            let wd = worker_drops.clone();
            let t = target.clone();
            let e = entered.clone();
            let g = gate.clone();
            *DROP_HOOK_FACTORY.lock().unwrap() = Some(Box::new(move |p| {
                if p == t {
                    let cd = cd.clone();
                    let wd = wd.clone();
                    let tx = e.lock().unwrap().take();
                    let rx = g.lock().unwrap().take();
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

        // (a) No-Actor MatterStore::require drops last Arc<RoPool> on Ok return without
        //     blocking on the slow Reader::drop barrier; Drop executes on worker thread!
        let store = MatterStore::new(root.path()).with_registration(|_, _| Some(BOT.to_owned()));
        let t0 = Instant::now();
        let got = store
            .require("scope", MatterQuery::registered_logical(BOT))
            .unwrap();
        let elapsed = t0.elapsed();
        assert_eq!(got, logical);
        assert!(
            elapsed < Duration::from_millis(80),
            "no-actor query blocked on Reader::drop: {elapsed:?}"
        );
        entered_rx.recv_timeout(Duration::from_secs(1)).unwrap();
        assert_eq!(caller_drops.load(Ordering::SeqCst), 0);
        // While Reader::drop is held on worker, pool stays Retiring in POOLS.
        assert!(POOLS.stats().3 >= 1);
        gate_tx.send(()).unwrap();
        POOLS.await_no_retiring();
        assert_eq!(caller_drops.load(Ordering::SeqCst), 0);
        assert_eq!(worker_drops.load(Ordering::SeqCst), 1);

        // (b) try_enqueue failure on warmed DirectoryReader never drops connection on caller.
        let reader = DirectoryReader::open(root.path()).unwrap();
        assert_eq!(
            reader.lookup(&[("scope", BOT)], false).unwrap()[0]
                .as_ref()
                .unwrap()
                .as_ref()
                .unwrap()
                .0,
            logical
        );
        crate::sqlite_file::read_pool::fail_next_enqueue_for_test();
        assert!(
            reader
                .lookup(&[("scope", BOT)], false)
                .unwrap_err()
                .is_busy()
        );
        assert_eq!(caller_drops.load(Ordering::SeqCst), 0);
        assert_eq!(worker_drops.load(Ordering::SeqCst), 1);
        assert_eq!(
            reader.lookup(&[("scope", BOT)], false).unwrap()[0]
                .as_ref()
                .unwrap()
                .as_ref()
                .unwrap()
                .0,
            logical
        );
        drop(reader);
        POOLS.await_no_retiring();
        assert_eq!(caller_drops.load(Ordering::SeqCst), 0);
        assert_eq!(worker_drops.load(Ordering::SeqCst), 2);
        *DROP_HOOK_FACTORY.lock().unwrap() = None;
    }

    #[test]
    fn matter_63_64_65_write_only_mixed_active_unreturned_slot_and_reopen_first_request() {
        let _guard = POOLS_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        POOLS.await_no_retiring();
        const BOT: &str = "a9b31a2e-96eb-45cc-959f-c496ed78c292";
        let base = tempfile::tempdir().unwrap();
        let existing_entries = POOLS.stats().0;
        let fill_count = MAX_MATTER_POOLS - existing_entries;
        let mut homes = Vec::with_capacity(fill_count + 2);
        for i in 0..(fill_count + 2) {
            let h = base.path().join(format!("m{i:02}"));
            seed_matter_root(&h);
            homes.push(h);
        }

        // Part A: No-Actor mixed read across 65+ roots succeeds on FIRST request without
        // retaining pools (dropped RoPools retire & reap cleanly on worker threads).
        for h in &homes {
            let store = MatterStore::new(h).with_registration(|_, _| Some(BOT.to_owned()));
            assert!(
                store
                    .require("scope", MatterQuery::registered_logical(BOT))
                    .is_ok()
            );
        }
        POOLS.await_no_retiring();
        assert_eq!(POOLS.stats().0, existing_entries);

        // Part B: 64 active DirectoryReaders (full active -> 65th Busy; drop 1 -> 65th succeeds
        // on FIRST request even when drop runs asynchronously on worker!).
        let mut readers = Vec::with_capacity(fill_count);
        for (idx, h) in homes.iter().enumerate().take(fill_count) {
            let r = DirectoryReader::open(h).unwrap();
            assert!(r.lookup(&[("scope", BOT)], false).is_ok());
            readers.push(r);
            if idx + 1 == fill_count.saturating_sub(1) {
                assert_eq!(POOLS.stats().0, MAX_MATTER_POOLS - 1);
            }
        }
        assert_eq!(POOLS.stats().0, MAX_MATTER_POOLS);
        assert!(
            DirectoryReader::open(&homes[fill_count])
                .err()
                .unwrap()
                .is_busy()
        );
        // Drop root 0's DirectoryReader (entering async Retiring -> Reaped) and immediately
        // open root 65 on its VERY FIRST request with NO second request!
        let first_reader = readers.remove(0);
        drop(first_reader);
        let reader65 = DirectoryReader::open(&homes[fill_count]).unwrap();
        assert!(reader65.lookup(&[("scope", BOT)], false).is_ok());
        drop(reader65);
        drop(readers);
        POOLS.await_no_retiring();
        assert_eq!(POOLS.stats().0, existing_entries);

        // Part C: Unreturned in-flight slot keeps pool accounted at 64 until physical release,
        // and write-only 63/64/65 verifies cold-read / apply_calls=0 / publish_seq=0 before & after.
        let mut actor_homes = Vec::with_capacity(fill_count);
        let write_doc = |h: &Path, id: &str| {
            let calls = Arc::new(AtomicUsize::new(0));
            let c = calls.clone();
            let store = MatterStore::new(h).with_registration(|_, _| Some(BOT.to_owned()));
            let res = store.write("scope", move |tx| {
                c.fetch_add(1, Ordering::SeqCst);
                let doc = serde_json::json!({
                    "revision": 1, "briefRevision": 1, "status": "pending",
                    "title": id, "goal": "goal", "doneMeans": "done",
                    "origin": {"kind": "explicit_user", "ref": "op"},
                    "needsYou": false, "cancelSettling": false, "deliveryHistory": [],
                    "createdAt": "2026-12-26T00:00:00Z", "updatedAt": "2026-12-26T00:00:00Z",
                    "lastEffectiveChangeAt": "2026-12-26T00:00:00Z"
                });
                tx.create(id, doc)?;
                Ok::<_, MatterStoreError>(())
            });
            (res, calls.load(Ordering::SeqCst))
        };

        for (idx, h) in homes.iter().enumerate().take(fill_count) {
            let (res, calls) = write_doc(h, &format!("w-{idx}"));
            assert!(res.is_ok(), "root {idx} failed: {res:?}");
            assert_eq!(calls, 1);
            actor_homes.push(h.clone());
        }
        // Write-only: 0 reader workers started on newly opened roots!
        let a0 = actor_for(&actor_homes[0]).unwrap();
        assert_eq!(a0.ro_pool.slots.counts(), (0, 0, 0, 0));
        let seq0_before = a0.current_seq();

        // 65th root write-only must reject Busy BEFORE entering apply closure; cold-read 0 delta!
        let h65 = &homes[fill_count];
        let cold_before = cold_counts(h65);
        assert_eq!(cold_before, (0, 0, 0));
        let (res65, calls65) = write_doc(h65, "w-65");
        assert!(matches!(res65, Err(MatterStoreError::Busy)));
        assert_eq!(calls65, 0);
        assert_eq!(cold_counts(h65), cold_before);
        assert_eq!(a0.current_seq(), seq0_before);

        // Hold an in-flight read slot on actor_homes[0], then evict_actor(&actor_homes[0]).
        let (entered_tx, entered_rx) = mpsc::sync_channel(1);
        let (release_tx, release_rx) = mpsc::sync_channel(1);
        let pool0 = a0.ro_pool.clone();
        let d_long = Instant::now() + Duration::from_secs(2);
        std::thread::scope(|scope| {
            let p0 = pool0.clone();
            let t_inflight = scope.spawn(move || {
                p0.run(d_long, move |_| {
                    entered_tx.send(()).unwrap();
                    let _ = release_rx.recv_timeout(Duration::from_secs(3));
                    Ok(())
                })
            });
            entered_rx.recv_timeout(Duration::from_secs(1)).unwrap();
            assert_eq!(pool0.occupied(), 1);
            drop(a0);
            evict_actor(&actor_homes[0]);
            // While in-flight slot is unreturned, POOLS still counts it at 64 -> 65th Busy
            // and reopening actor_homes[0] is also rejected (no dual gen).
            assert_eq!(POOLS.stats().0, MAX_MATTER_POOLS);
            let (res65_held, calls65_held) = write_doc(h65, "w-65-held");
            assert!(matches!(res65_held, Err(MatterStoreError::Busy)));
            assert_eq!(calls65_held, 0);
            assert_eq!(cold_counts(h65), (0, 0, 0));

            // Release the in-flight slot -> pool0 physically finishes & reaps -> 65th succeeds!
            release_tx.send(()).unwrap();
            let _ = t_inflight.join().unwrap();
        });
        POOLS.await_no_retiring();
        assert_eq!(POOLS.stats().0, MAX_MATTER_POOLS - 1);
        let (res65_ok, calls65_ok) = write_doc(h65, "w-65-ok");
        assert!(
            res65_ok.is_ok(),
            "expected 65th root to recover: {res65_ok:?}"
        );
        assert_eq!(calls65_ok, 1);
        assert_eq!(cold_counts(h65).0, 1);

        // Clean up our own test actors (and verify retire + immediate reopen on h65 keeps history).
        evict_actor(h65);
        let reopened = actor_for(h65).unwrap();
        assert_eq!(reopened.list_matters_fast("scope").unwrap().len(), 1);
        drop(reopened);
        evict_actor(h65);
        for h in actor_homes.iter().skip(1) {
            evict_actor(h);
        }
        POOLS.await_no_retiring();
    }

    #[test]
    #[cfg(unix)]
    fn matter_symlink_aliases_old_gen_isolation_nesting_and_background_inheritance() {
        let _guard = POOLS_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        POOLS.await_no_retiring();
        const BOT: &str = "a9b31a2e-96eb-45cc-959f-c496ed78c292";
        let root = tempfile::tempdir().unwrap();

        // 1. Standalone raw symlink read path works cleanly when no conflicting canonical alias exists.
        let real_solo = root.path().join("real_solo");
        let sym_solo = root.path().join("sym_solo");
        let l_solo = seed_matter_root(&real_solo);
        std::os::unix::fs::symlink(&real_solo, &sym_solo).unwrap();
        assert_eq!(
            MatterStore::new(&sym_solo)
                .with_registration(|_, _| Some(BOT.to_owned()))
                .require("scope", MatterQuery::registered_logical(BOT))
                .unwrap(),
            l_solo
        );
        POOLS.await_no_retiring();

        // 2. Concurrent pre-bind alias race (real vs symlink): both reserve logically before bind,
        //    then exactly one binds physical ownership and the other rejects without opening SQLite.
        let real_race = root.path().join("real_race");
        let sym_race = root.path().join("sym_race");
        seed_matter_root(&real_race);
        std::os::unix::fs::symlink(&real_race, &sym_race).unwrap();
        let barrier = Arc::new(std::sync::Barrier::new(2));
        let p_real = real_race.join(crate::matter::MATTER_DATABASE);
        let p_sym = sym_race.join(crate::matter::MATTER_DATABASE);
        {
            let b = barrier.clone();
            let pr = p_real.clone();
            let ps = p_sym.clone();
            *BEFORE_BIND_HOOK.lock().unwrap() = Some(Arc::new(move |p| {
                if p == pr || p == ps {
                    b.wait();
                }
            }));
        }
        let (r1, r2) = std::thread::scope(|scope| {
            let t1 = scope.spawn(|| DirectoryReader::open(&real_race));
            let t2 = scope.spawn(|| DirectoryReader::open(&sym_race));
            (t1.join().unwrap(), t2.join().unwrap())
        });
        *BEFORE_BIND_HOOK.lock().unwrap() = None;
        let ok_cnt = usize::from(r1.is_ok()) + usize::from(r2.is_ok());
        let fenced_cnt = usize::from(matches!(r1, Err(Error::Fenced)))
            + usize::from(matches!(r2, Err(Error::Fenced)));
        assert_eq!((ok_cnt, fenced_cnt), (1, 1));
        drop(r1);
        drop(r2);
        POOLS.await_no_retiring();

        // 3. Old generation retiring slowly at the same path NEVER closes or removes Gen 2!
        let live = root.path().join("live_gen");
        let next = root.path().join("next_gen");
        let l1 = seed_matter_root(&live);
        let l2 = seed_matter_root(&next);
        let (e_tx, e_rx) = mpsc::sync_channel(1);
        let (g_tx, g_rx) = mpsc::sync_channel(1);
        let target_live = live.join(crate::matter::MATTER_DATABASE);
        let e_opt = Arc::new(Mutex::new(Some(e_tx)));
        let g_opt = Arc::new(Mutex::new(Some(g_rx)));
        {
            let t = target_live.clone();
            let eo = e_opt.clone();
            let go = g_opt.clone();
            *DROP_HOOK_FACTORY.lock().unwrap() = Some(Box::new(move |p| {
                if p == t {
                    let tx = eo.lock().unwrap().take()?;
                    let rx = go.lock().unwrap().take()?;
                    Some(Box::new(move || {
                        let _ = tx.send(());
                        let _ = rx.recv_timeout(Duration::from_secs(3));
                    }))
                } else {
                    None
                }
            }));
        }
        let gen1 = DirectoryReader::open(&live).unwrap();
        assert_eq!(
            gen1.lookup(&[("scope", BOT)], false).unwrap()[0]
                .as_ref()
                .unwrap()
                .as_ref()
                .unwrap()
                .0,
            l1
        );
        std::fs::rename(&live, root.path().join("old_gen")).unwrap();
        std::fs::rename(&next, &live).unwrap();
        // Trigger Gen 1 fencing & async retirement; Gen 1's Reader::drop pauses on barrier.
        assert!(matches!(
            gen1.lookup(&[("scope", BOT)], false),
            Err(Error::Fenced)
        ));
        drop(gen1);
        e_rx.recv_timeout(Duration::from_secs(1)).unwrap();

        // Open Gen 2 at the EXACT same path while Gen 1 is still stuck in Retiring!
        let gen2 = DirectoryReader::open(&live).unwrap();
        assert_eq!(
            gen2.lookup(&[("scope", BOT)], false).unwrap()[0]
                .as_ref()
                .unwrap()
                .as_ref()
                .unwrap()
                .0,
            l2
        );
        // Release Gen 1 Drop -> Gen 1 reaps without closing or removing Gen 2!
        g_tx.send(()).unwrap();
        POOLS.await_no_retiring();
        assert_eq!(
            gen2.lookup(&[("scope", BOT)], false).unwrap()[0]
                .as_ref()
                .unwrap()
                .as_ref()
                .unwrap()
                .0,
            l2
        );
        drop(gen2);
        *DROP_HOOK_FACTORY.lock().unwrap() = None;
        POOLS.await_no_retiring();

        // 4. Same-pool nested read returns Busy immediately; acyclic cross-root nested read succeeds;
        //    background priority propagates inward into RoPool::bounded worker threads.
        let root_a = root.path().join("nest_a");
        let root_b = root.path().join("nest_b");
        seed_matter_root(&root_a);
        let l_b = seed_matter_root(&root_b);
        let pool_a = RoPool::route(&root_a).unwrap();
        let d = Instant::now() + Duration::from_secs(2);
        let seen_bg = {
            let _bg = crate::ReadDeadline::background(d);
            let _inner = crate::ReadDeadline::enter(d + Duration::from_secs(5));
            let rb = root_b.clone();
            let ra = root_a.clone();
            pool_a
                .bounded(
                    d,
                    move |_| -> Result<(bool, bool, String), MatterStoreError> {
                        let inherited_bg = crate::ReadDeadline::is_background();
                        let self_nested_busy = matches!(
                            MatterStore::new(&ra)
                                .with_registration(|_, _| Some(BOT.to_owned()))
                                .query("scope", MatterQuery::registered_logical(BOT)),
                            Err(MatterStoreError::Busy)
                        );
                        let cross_ok = MatterStore::new(&rb)
                            .with_registration(|_, _| Some(BOT.to_owned()))
                            .require("scope", MatterQuery::registered_logical(BOT))?;
                        Ok((inherited_bg, self_nested_busy, cross_ok))
                    },
                )
                .unwrap()
                .unwrap()
        };
        assert_eq!(seen_bg, (true, true, l_b));
        POOLS.await_no_retiring();
    }

    #[test]
    fn evict_actor_serializes_shutdown_and_reopen_without_dual_writers() {
        let _guard = POOLS_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        POOLS.await_no_retiring();
        let root = tempfile::tempdir().unwrap();
        let home = root.path();
        seed_matter_root(home);
        let a1 = actor_for(home).unwrap();
        a1.write(Durability::Strong, |db| {
            db.execute(
                "UPDATE workspace_writer SET projection_seq=projection_seq+1 WHERE workspace_id='scope'",
                [],
            )
            .map_err(ActorError::from_sql)?;
            Ok(((), false))
        })
        .unwrap();
        drop(a1);
        std::thread::scope(|scope| {
            let t1 = scope.spawn(|| evict_actor(home));
            let t2 = scope.spawn(|| actor_for(home));
            t1.join().unwrap();
            assert!(t2.join().unwrap().is_ok());
        });
        evict_actor(home);
        let a2 = actor_for(home).unwrap();
        assert_eq!(cold_counts(home).2, 1);
        assert!(a2.snapshot_checked().is_ok());
        drop(a2);
        evict_actor(home);
        POOLS.await_no_retiring();
    }

    #[test]
    fn matter_cross_root_progress_foreground_reservation_and_staged_deadlines() {
        let _guard = POOLS_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        POOLS.await_no_retiring();
        const BOT: &str = "a9b31a2e-96eb-45cc-959f-c496ed78c292";
        let root = tempfile::tempdir().unwrap();
        let home_a = root.path().join("root_a");
        let home_b = root.path().join("root_b");
        let home_c = root.path().join("root_c");
        seed_matter_root(&home_a);
        let l_b = seed_matter_root(&home_b);
        seed_matter_root(&home_c);

        // 1. Background reads can occupy at most RO_POOL_SIZE - 1 = 2 slots;
        //    3rd background read gets Busy while foreground succeeds on the reserved 3rd slot!
        let pool_a = RoPool::existing(&home_a).unwrap();
        let d_long = Instant::now() + Duration::from_secs(3);
        let (entered_tx, entered_rx) = mpsc::channel();
        let (rel1_tx, rel1_rx) = mpsc::sync_channel(1);
        let (rel2_tx, rel2_rx) = mpsc::sync_channel(1);
        std::thread::scope(|scope| {
            for rel_rx in [rel1_rx, rel2_rx] {
                let pa = pool_a.clone();
                let etx = entered_tx.clone();
                scope.spawn(move || {
                    let _bg = crate::ReadDeadline::background(d_long);
                    pa.run(d_long, move |_| {
                        etx.send(()).unwrap();
                        let _ = rel_rx.recv_timeout(Duration::from_secs(4));
                        Ok(())
                    })
                });
            }
            for _ in 0..2 {
                entered_rx.recv_timeout(Duration::from_secs(1)).unwrap();
            }
            assert_eq!(pool_a.occupied(), 2);
            // 3rd background read is rejected immediately (foreground slot reserved).
            {
                let _bg = crate::ReadDeadline::background(d_long);
                assert_eq!(
                    pool_a.run(d_long, |_| Ok(())).unwrap_err().kind,
                    ActorErrorKind::Busy
                );
            }
            // Foreground read uses the reserved 3rd slot and succeeds!
            assert_eq!(pool_a.run(d_long, |_| Ok(42usize)).unwrap(), 42);

            // Staged deadline: before D succeeds, past D returns Busy while slot stays occupied.
            let (late_in_tx, late_in_rx) = mpsc::sync_channel(1);
            let (late_rel_tx, late_rel_rx) = mpsc::sync_channel(1);
            let late_d = Instant::now() + Duration::from_millis(25);
            let late_err = pool_a
                .run(late_d, move |_| {
                    let _ = late_in_tx.send(());
                    let _ = late_rel_rx.recv_timeout(Duration::from_secs(3));
                    Ok(99usize)
                })
                .unwrap_err();
            assert_eq!(late_err.kind, ActorErrorKind::Busy);
            late_in_rx.recv_timeout(Duration::from_secs(1)).unwrap();
            // All 3 slots are now occupied on root_a!
            assert_eq!(pool_a.occupied(), RO_POOL_SIZE);

            // Block root_c in slow Reader::drop retirement at the same time.
            let (c_in_tx, c_in_rx) = mpsc::sync_channel(1);
            let (c_rel_tx, c_rel_rx) = mpsc::sync_channel(1);
            let target_c = home_c.join(crate::matter::MATTER_DATABASE);
            let cin = Arc::new(Mutex::new(Some(c_in_tx)));
            let crel = Arc::new(Mutex::new(Some(c_rel_rx)));
            {
                let tc = target_c.clone();
                let cin = cin.clone();
                let crel = crel.clone();
                *DROP_HOOK_FACTORY.lock().unwrap() = Some(Box::new(move |p| {
                    if p == tc {
                        let tx = cin.lock().unwrap().take()?;
                        let rx = crel.lock().unwrap().take()?;
                        Some(Box::new(move || {
                            let _ = tx.send(());
                            let _ = rx.recv_timeout(Duration::from_secs(3));
                        }))
                    } else {
                        None
                    }
                }));
            }
            let reader_c = DirectoryReader::open(&home_c).unwrap();
            assert!(reader_c.lookup(&[("scope", BOT)], false).is_ok());
            drop(reader_c);
            c_in_rx.recv_timeout(Duration::from_secs(1)).unwrap();

            // Cross-root progress: healthy root_b advances rapidly while root_a is 100% saturated
            // and root_c is stuck in Reader::drop retirement!
            let t0 = Instant::now();
            let got_b = MatterStore::new(&home_b)
                .with_registration(|_, _| Some(BOT.to_owned()))
                .require("scope", MatterQuery::registered_logical(BOT))
                .unwrap();
            assert_eq!(got_b, l_b);
            assert!(
                t0.elapsed() < Duration::from_millis(80),
                "healthy root_b was delayed by siblings: {:?}",
                t0.elapsed()
            );

            // Release all barriers cleanly.
            c_rel_tx.send(()).unwrap();
            late_rel_tx.send(()).unwrap();
            rel1_tx.send(()).unwrap();
            rel2_tx.send(()).unwrap();
        });
        *DROP_HOOK_FACTORY.lock().unwrap() = None;
        pool_a.await_return();
        drop(pool_a);
        POOLS.await_no_retiring();
    }

    #[test]
    fn matter_per_caller_bind_timeout_preserves_sibling_and_last_ref_auto_reaps() {
        let _guard = POOLS_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        POOLS.await_no_retiring();
        *BEFORE_BIND_HOOK.lock().unwrap() = None;
        const BOT: &str = "a9b31a2e-96eb-45cc-959f-c496ed78c292";
        let root = tempfile::tempdir().unwrap();

        // 1. Concurrent same-generation bind_until timeout: T1 (15ms) pauses in BEFORE_BIND_HOOK
        //    and times out Busy, while T2 (2s) on the SAME RoPool binds Active and succeeds.
        //    T1's timeout must NOT retire or close T2's generation!
        let home = root.path().join("shared_gen");
        let logical = seed_matter_root(&home);
        let target = home.join(crate::matter::MATTER_DATABASE);
        let (t1_in_tx, t1_in_rx) = mpsc::sync_channel::<()>(1);
        let (t1_go_tx, t1_go_rx) = mpsc::sync_channel::<()>(1);
        let call_idx = Arc::new(AtomicUsize::new(0));
        {
            let t = target.clone();
            let idx = call_idx.clone();
            let itx = Arc::new(Mutex::new(Some(t1_in_tx)));
            let grx = Arc::new(Mutex::new(Some(t1_go_rx)));
            *BEFORE_BIND_HOOK.lock().unwrap() = Some(Arc::new(move |p| {
                if p == t && idx.fetch_add(1, Ordering::SeqCst) == 0 {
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
        let (t1_res, reader2) = std::thread::scope(|scope| {
            let t1 = scope.spawn(|| {
                let _limit = crate::ReadDeadline::enter(Instant::now() + Duration::from_millis(15));
                DirectoryReader::open(&home)
            });
            t1_in_rx.recv_timeout(Duration::from_secs(1)).unwrap();
            // T2 opens the same path while T1 is blocked before bind -> shares same RoPool and binds Active!
            let r2 = DirectoryReader::open(&home).unwrap();
            let r1 = t1.join().unwrap();
            // Release T1's late-exiting worker after T1 caller already returned Busy.
            t1_go_tx.send(()).unwrap();
            (r1, r2)
        });
        *BEFORE_BIND_HOOK.lock().unwrap() = None;
        assert!(t1_res.err().unwrap().is_busy());
        // Wait briefly for T1 worker to finish its late exit, then confirm T2's reader is still alive!
        std::thread::sleep(Duration::from_millis(10));
        assert_eq!(
            reader2.lookup(&[("scope", BOT)], false).unwrap()[0]
                .as_ref()
                .unwrap()
                .as_ref()
                .unwrap()
                .0,
            logical
        );
        drop(reader2);
        POOLS.await_no_retiring();

        // 2. Sole caller timeout while backend worker still holds Arc<RoPool> in BEFORE_BIND_HOOK:
        //    once backend worker exits with ZERO subsequent requests, last-ref RoPool::drop
        //    automatically retires and reaps the entry.
        let baseline_entries = POOLS.stats().0;
        let home2 = root.path().join("sole_timeout");
        seed_matter_root(&home2);
        let target2 = home2.join(crate::matter::MATTER_DATABASE);
        let (s_in_tx, s_in_rx) = mpsc::sync_channel::<()>(1);
        let (s_go_tx, s_go_rx) = mpsc::sync_channel::<()>(1);
        {
            let t = target2.clone();
            let itx = Arc::new(Mutex::new(Some(s_in_tx)));
            let grx = Arc::new(Mutex::new(Some(s_go_rx)));
            *BEFORE_BIND_HOOK.lock().unwrap() = Some(Arc::new(move |p| {
                if p == t {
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
        let sole_res = {
            let _limit = crate::ReadDeadline::enter(Instant::now() + Duration::from_millis(15));
            DirectoryReader::open(&home2)
        };
        s_in_rx.recv_timeout(Duration::from_secs(1)).unwrap();
        assert!(sole_res.err().unwrap().is_busy());
        s_go_tx.send(()).unwrap();
        *BEFORE_BIND_HOOK.lock().unwrap() = None;
        // Wait for worker exit & auto-reap without issuing any subsequent request.
        let deadline = Instant::now() + Duration::from_secs(2);
        while POOLS.stats().0 > baseline_entries && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(2));
        }
        POOLS.await_no_retiring();
        assert_eq!(POOLS.stats().0, baseline_entries);

        // 3. 64 missing Matter roots leave zero residual entries in POOLS.
        for i in 0..64 {
            let missing = root.path().join(format!("missing_m_{i:02}"));
            assert!(DirectoryReader::open(&missing).is_err());
        }
        POOLS.await_no_retiring();
        assert_eq!(POOLS.stats().0, baseline_entries);
    }

    #[test]
    fn r3_f2_last_ref_dropped_outside_route_until_lock_no_deadlock() {
        let _guard = POOLS_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        POOLS.await_no_retiring();
        *DROP_HOOK_FACTORY.lock().unwrap() = None;
        *AFTER_ROUTE_UPGRADE_HOOK.lock().unwrap() = None;

        const BOT: &str = "a9b31a2e-96eb-45cc-959f-c496ed78c292";
        let root = tempfile::tempdir().unwrap();

        // (A) Direct closed-while-Active test: keep pool_a in POOLS.by_logical with a live
        //     worker paused in Reader::drop so slots.close() does not synchronously reap it.
        //     Thread B upgrades Arc<RoPool> under POOLS.state lock, Thread A drops the last
        //     external Arc<RoPool>, and Thread B sees slots.check() == Closed and drops the
        //     final Arc<RoPool> strictly OUTSIDE POOLS.state lock -> ZERO deadlock!
        let home_a = root.path().join("f2_direct");
        let logical_a = seed_matter_root(&home_a);
        let target_a = home_a.join(crate::matter::MATTER_DATABASE);
        let (drop_in_tx, drop_in_rx) = mpsc::sync_channel::<()>(1);
        let (drop_go_tx, drop_go_rx) = mpsc::sync_channel::<()>(1);
        {
            let t = target_a.clone();
            let dtx = Arc::new(Mutex::new(Some(drop_in_tx)));
            let drx = Arc::new(Mutex::new(Some(drop_go_rx)));
            *DROP_HOOK_FACTORY.lock().unwrap() = Some(Box::new(move |p| {
                if p == t {
                    let tx = dtx.lock().unwrap().take();
                    let rx = drx.lock().unwrap().take();
                    Some(Box::new(move || {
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
        let pool_a = RoPool::existing(&home_a).unwrap();
        pool_a
            .run(Instant::now() + Duration::from_secs(2), |_| Ok(()))
            .unwrap();
        pool_a.slots.close();
        drop_in_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert!(!pool_a.accepting());
        assert_eq!(Arc::strong_count(&pool_a.pool), 1);

        let (b_up_tx, b_up_rx) = mpsc::sync_channel::<()>(1);
        let (a_drop_tx, a_drop_rx) = mpsc::sync_channel::<()>(1);
        {
            let t = target_a.clone();
            let btx = Arc::new(Mutex::new(Some(b_up_tx)));
            let arx = Arc::new(Mutex::new(Some(a_drop_rx)));
            *AFTER_ROUTE_UPGRADE_HOOK.lock().unwrap() = Some(Arc::new(move |p| {
                if p == t {
                    if let Some(tx) = btx.lock().unwrap().take() {
                        let _ = tx.send(());
                    }
                    let rx = arx.lock().unwrap().take();
                    if let Some(rx) = rx {
                        let _ = rx.recv_timeout(Duration::from_secs(2));
                    }
                }
            }));
        }
        {
            let expected_id = pool_a.id;
            *BEFORE_HOLDER_DROP_LOCK_HOOK.lock().unwrap() = Some(Box::new(move |id| {
                if id == expected_id {
                    let _ = a_drop_tx.send(());
                }
            }));
        }
        std::thread::scope(|scope| {
            let h = home_a.clone();
            let tb = scope
                .spawn(move || RoPool::route_until(&h, Instant::now() + Duration::from_secs(2)));
            b_up_rx.recv_timeout(Duration::from_secs(2)).unwrap();
            // HeldPool drops `pool: Arc<RoPool>` BEFORE `HolderHandle::drop`, so
            // `a_drop_tx` fires only after Thread A has dropped its `Arc<RoPool>`
            // (2 -> 1), ensuring Thread B drops the final strong ref (1 -> 0) outside lock!
            let ta = scope.spawn(move || drop(pool_a));
            let fresh = tb.join().unwrap().unwrap();
            ta.join().unwrap();
            drop_go_tx.send(()).unwrap();
            let found = fresh
                .run(Instant::now() + Duration::from_secs(2), |k| {
                    k.logical_for_bot("scope", BOT)
                        .map_err(ActorError::from_kernel)
                })
                .unwrap();
            assert_eq!(found.as_deref(), Some(logical_a.as_str()));
        });
        *BEFORE_HOLDER_DROP_LOCK_HOOK.lock().unwrap() = None;
        *AFTER_ROUTE_UPGRADE_HOOK.lock().unwrap() = None;
        *DROP_HOOK_FACTORY.lock().unwrap() = None;
        POOLS.await_no_retiring();

        // (B) Real WorkerGuard::drop unwind path: panicking Reader::drop cleans disposing via
        //     DisposeGuard, closes & reaps cleanly, and subsequent route_until succeeds without deadlock.
        let home_b = root.path().join("f2_unwind");
        let logical_b = seed_matter_root(&home_b);
        let target_b = home_b.join(crate::matter::MATTER_DATABASE);
        {
            let t = target_b.clone();
            *DROP_HOOK_FACTORY.lock().unwrap() = Some(Box::new(move |p| {
                if p == t {
                    Some(Box::new(|| panic!("r3_f2_reader_drop_unwind")))
                } else {
                    None
                }
            }));
        }
        let pool_b = RoPool::existing(&home_b).unwrap();
        let d = Instant::now() + Duration::from_secs(2);
        pool_b.run(d, |_| Ok(())).unwrap();
        let _ = pool_b.run(d, |_| Err::<(), ActorError>(store_error("force_slot_drop")));
        let wait_until = Instant::now() + Duration::from_secs(2);
        while pool_b.accepting() && Instant::now() < wait_until {
            std::thread::sleep(Duration::from_millis(2));
        }
        *DROP_HOOK_FACTORY.lock().unwrap() = None;
        assert!(!pool_b.accepting());
        let fresh_b =
            RoPool::route_until(&home_b, Instant::now() + Duration::from_secs(2)).unwrap();
        drop(pool_b);
        let found_b = fresh_b
            .run(Instant::now() + Duration::from_secs(2), |k| {
                k.logical_for_bot("scope", BOT)
                    .map_err(ActorError::from_kernel)
            })
            .unwrap();
        assert_eq!(found_b.as_deref(), Some(logical_b.as_str()));
        POOLS.await_no_retiring();
    }

    #[test]
    #[cfg(unix)]
    fn r3_f3a_sole_timeout_backend_running_alias_retry1_and_legitimate_holders_preserved() {
        let _guard = POOLS_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        POOLS.await_no_retiring();
        *AFTER_OPEN_HOOK.lock().unwrap() = None;
        const BOT: &str = "a9b31a2e-96eb-45cc-959f-c496ed78c292";
        let root = tempfile::tempdir().unwrap();

        // (A) Sole caller timeout on MatterStore::require(&sym) while worker paused AFTER bind:
        //     sym immediately enters Retiring(Some(source)) keeping by_physical held; short real
        //     gets Busy (NOT Fenced!); 2s real succeeds on Retry 1 as soon as sym worker exits!
        {
            let real = root.path().join("f3a_real");
            let sym = root.path().join("f3a_sym");
            let logical = seed_matter_root(&real);
            std::os::unix::fs::symlink(&real, &sym).unwrap();
            let p_sym = sym.join(crate::matter::MATTER_DATABASE);
            let db_key = database_identity(&real.join(crate::matter::MATTER_DATABASE)).unwrap();

            let (in_tx, in_rx) = mpsc::sync_channel::<()>(1);
            let (go_tx, go_rx) = mpsc::sync_channel::<()>(1);
            {
                let ps = p_sym.clone();
                let itx = Arc::new(Mutex::new(Some(in_tx)));
                let grx = Arc::new(Mutex::new(Some(go_rx)));
                *AFTER_OPEN_HOOK.lock().unwrap() = Some(Arc::new(move |p| {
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
                let _limit = crate::ReadDeadline::enter(Instant::now() + Duration::from_millis(25));
                MatterStore::new(&sym)
                    .with_registration(|_, _| Some(BOT.to_owned()))
                    .require("scope", MatterQuery::registered_logical(BOT))
            };
            in_rx.recv_timeout(Duration::from_secs(2)).unwrap();
            assert!(matches!(sym_res, Err(MatterStoreError::Busy)));
            {
                let reg = POOLS.state.lock().unwrap();
                assert!(!reg.by_logical.contains_key(&p_sym));
                let owner = *reg.by_physical.get(&db_key).expect("by_physical fenced");
                assert!(matches!(
                    reg.entries.get(&owner).unwrap().phase,
                    Phase::Retiring(Some(_))
                ));
            }
            // While worker paused: short real gets Busy (NOT Fenced!), zero dual pool!
            let real_short = {
                let _limit = crate::ReadDeadline::enter(Instant::now() + Duration::from_millis(20));
                DirectoryReader::open(&real)
            };
            assert!(real_short.err().unwrap().is_busy());

            // 2s real waits on POOLS.reaped and succeeds on VERY FIRST try when sym worker exits!
            let real_retry1 = std::thread::scope(|scope| {
                let tr = scope.spawn(|| {
                    let _limit =
                        crate::ReadDeadline::enter(Instant::now() + Duration::from_secs(2));
                    DirectoryReader::open(&real)
                });
                std::thread::sleep(Duration::from_millis(10));
                go_tx.send(()).unwrap();
                tr.join().unwrap()
            });
            *AFTER_OPEN_HOOK.lock().unwrap() = None;
            let reader = real_retry1.unwrap();
            assert_eq!(
                reader.lookup(&[("scope", BOT)], false).unwrap()[0]
                    .as_ref()
                    .unwrap()
                    .as_ref()
                    .unwrap()
                    .0,
                logical
            );
            drop(reader);
            POOLS.await_no_retiring();
        }

        // (B) Sole caller timeout on WaitLedger::snapshot(&sym) -> same F3a auto-retire & real Retry 1!
        {
            let real = root.path().join("f3a_wait_real");
            let sym = root.path().join("f3a_wait_sym");
            let logical = seed_matter_root(&real);
            std::os::unix::fs::symlink(&real, &sym).unwrap();
            let p_sym = sym.join(crate::matter::MATTER_DATABASE);

            let (in_tx, in_rx) = mpsc::sync_channel::<()>(1);
            let (go_tx, go_rx) = mpsc::sync_channel::<()>(1);
            {
                let ps = p_sym.clone();
                let itx = Arc::new(Mutex::new(Some(in_tx)));
                let grx = Arc::new(Mutex::new(Some(go_rx)));
                *AFTER_OPEN_HOOK.lock().unwrap() = Some(Arc::new(move |p| {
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
            // Exercise Commit 4 guard: a dropped pre-enter route (`RoPool::route(&sym)`)
            // while WaitLedger is in flight must not leak `pending_enters` or block
            // F3a auto-retirement when the sole caller times out.
            let sym_wait = std::thread::scope(|scope| {
                let s = sym.clone();
                let tw = scope.spawn(move || {
                    let _limit =
                        crate::ReadDeadline::enter(Instant::now() + Duration::from_millis(60));
                    crate::matter::v10::WaitLedger::new(&s).armed("scope", None)
                });
                in_rx.recv_timeout(Duration::from_secs(2)).unwrap();
                drop(RoPool::route(&sym).unwrap());
                tw.join().unwrap()
            });
            assert!(sym_wait.is_err());
            let real_retry1 = std::thread::scope(|scope| {
                let tr = scope.spawn(|| {
                    let _limit =
                        crate::ReadDeadline::enter(Instant::now() + Duration::from_secs(2));
                    DirectoryReader::open(&real)
                });
                std::thread::sleep(Duration::from_millis(10));
                go_tx.send(()).unwrap();
                tr.join().unwrap()
            });
            *AFTER_OPEN_HOOK.lock().unwrap() = None;
            let reader = real_retry1.unwrap();
            assert_eq!(
                reader.lookup(&[("scope", BOT)], false).unwrap()[0]
                    .as_ref()
                    .unwrap()
                    .as_ref()
                    .unwrap()
                    .0,
                logical
            );
            drop(reader);
            POOLS.await_no_retiring();
        }

        // (C) Legitimate long-lived holders (DirectoryReader, MatterActor, ReadRequest(present=false))
        //     MUST NOT be stripped by a single short-deadline timeout, and cross-source aliases
        //     MUST still receive Error::Fenced!
        {
            // C1: DirectoryReader
            let real = root.path().join("f3a_dir_real");
            let sym = root.path().join("f3a_dir_sym");
            let logical = seed_matter_root(&real);
            std::os::unix::fs::symlink(&real, &sym).unwrap();
            let p_sym = sym.join(crate::matter::MATTER_DATABASE);
            let dir_reader = DirectoryReader::open(&sym).unwrap();

            let (in_tx, in_rx) = mpsc::sync_channel::<()>(1);
            let (go_tx, go_rx) = mpsc::sync_channel::<()>(1);
            {
                let ps = p_sym.clone();
                let itx = Arc::new(Mutex::new(Some(in_tx)));
                let grx = Arc::new(Mutex::new(Some(go_rx)));
                *AFTER_OPEN_HOOK.lock().unwrap() = Some(Arc::new(move |p| {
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
            let timed_out = dir_reader.lookup_until(
                &[("scope", BOT)],
                false,
                Instant::now() + Duration::from_millis(25),
            );
            in_rx.recv_timeout(Duration::from_secs(2)).unwrap();
            assert!(timed_out.unwrap_err().is_busy());
            // Legitimate DirectoryReader stays Active -> real alias MUST still be Fenced!
            assert!(matches!(DirectoryReader::open(&real), Err(Error::Fenced)));
            go_tx.send(()).unwrap();
            *AFTER_OPEN_HOOK.lock().unwrap() = None;
            assert_eq!(
                dir_reader.lookup(&[("scope", BOT)], false).unwrap()[0]
                    .as_ref()
                    .unwrap()
                    .as_ref()
                    .unwrap()
                    .0,
                logical
            );
            drop(dir_reader);
            POOLS.await_no_retiring();

            // C2: MatterActor
            let real_a = root.path().join("f3a_act_real");
            let sym_a = root.path().join("f3a_act_sym");
            let logical_a = seed_matter_root(&real_a);
            std::os::unix::fs::symlink(&real_a, &sym_a).unwrap();
            let p_sym_a = sym_a.join(crate::matter::MATTER_DATABASE);
            let actor = MatterActor::open(&sym_a).unwrap();

            let (in_tx, in_rx) = mpsc::sync_channel::<()>(1);
            let (go_tx, go_rx) = mpsc::sync_channel::<()>(1);
            {
                let ps = p_sym_a.clone();
                let itx = Arc::new(Mutex::new(Some(in_tx)));
                let grx = Arc::new(Mutex::new(Some(go_rx)));
                *AFTER_OPEN_HOOK.lock().unwrap() = Some(Arc::new(move |p| {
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
            let act_timeout = {
                let _limit = crate::ReadDeadline::enter(Instant::now() + Duration::from_millis(25));
                actor.read_logical_for_bot("scope", BOT)
            };
            in_rx.recv_timeout(Duration::from_secs(2)).unwrap();
            assert_eq!(act_timeout.unwrap_err().kind, ActorErrorKind::Busy);
            // MatterActor remains Active -> real alias MUST still be Fenced!
            assert!(matches!(DirectoryReader::open(&real_a), Err(Error::Fenced)));
            go_tx.send(()).unwrap();
            *AFTER_OPEN_HOOK.lock().unwrap() = None;
            assert_eq!(
                actor.read_logical_for_bot("scope", BOT).unwrap().as_deref(),
                Some(logical_a.as_str())
            );
            actor.shutdown();
            POOLS.await_no_retiring();

            // C3: ReadRequest(present == false) survives short-deadline timeout until dropped.
            let missing_root = root.path().join("f3a_missing_req");
            std::fs::create_dir_all(&missing_root).unwrap();
            let mut mstore = MatterStore::new(&missing_root);
            mstore.begin_read_request().unwrap();
            {
                let _limit = crate::ReadDeadline::enter(Instant::now());
                assert!(matches!(
                    mstore.query("scope", MatterQuery::open_matters()),
                    Err(MatterStoreError::Busy)
                ));
            }
            assert_eq!(
                mstore.query("scope", MatterQuery::open_matters()).unwrap(),
                None
            );
            drop(mstore);
            POOLS.await_no_retiring();
        }
    }

    #[test]
    #[cfg(unix)]
    fn r3_f3b_matter_stale_capture_vs_real_replacement_bidirectional_control() {
        let _guard = POOLS_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        POOLS.await_no_retiring();
        *BEFORE_BIND_HOOK.lock().unwrap() = None;
        const BOT: &str = "a9b31a2e-96eb-45cc-959f-c496ed78c292";
        let root = tempfile::tempdir().unwrap();
        let live = root.path().join("live_f3b");
        let next = root.path().join("next_f3b");
        let third = root.path().join("third_f3b");
        let _l1 = seed_matter_root(&live);
        let l2 = seed_matter_root(&next);
        let l3 = seed_matter_root(&third);
        let p_live = live.join(crate::matter::MATTER_DATABASE);

        // Direction 1 (Stale pre-bind capture): T1 captures source1 and pauses; disk replaces
        // source1 -> source2; T2 binds & activates source2; T1 wakes with stale source1 while
        // disk is STILL source2 -> T1 settles only itself and MUST NOT kill reader2!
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
        let (t1_res, reader2) = std::thread::scope(|scope| {
            let t1 = scope.spawn(|| DirectoryReader::open(&live));
            t1_in_rx.recv_timeout(Duration::from_secs(2)).unwrap();
            std::fs::rename(&live, root.path().join("old_f3b_1")).unwrap();
            std::fs::rename(&next, &live).unwrap();
            let r2 = DirectoryReader::open(&live).unwrap();
            t1_go_tx.send(()).unwrap();
            (t1.join().unwrap(), r2)
        });
        *BEFORE_BIND_HOOK.lock().unwrap() = None;
        assert!(matches!(t1_res, Err(Error::Fenced)));
        assert_eq!(
            reader2.lookup(&[("scope", BOT)], false).unwrap()[0]
                .as_ref()
                .unwrap()
                .as_ref()
                .unwrap()
                .0,
            l2
        );

        // Direction 2 (Genuine replacement control): disk now replaces source2 -> source3;
        // reader2 gets Fenced & retires Gen 1, and fresh DirectoryReader::open serves l3!
        std::fs::rename(&live, root.path().join("old_f3b_2")).unwrap();
        std::fs::rename(&third, &live).unwrap();
        assert!(matches!(
            reader2.lookup(&[("scope", BOT)], false),
            Err(Error::Fenced)
        ));
        drop(reader2);
        let reader3 = DirectoryReader::open(&live).unwrap();
        assert_eq!(
            reader3.lookup(&[("scope", BOT)], false).unwrap()[0]
                .as_ref()
                .unwrap()
                .as_ref()
                .unwrap()
                .0,
            l3
        );
        drop(reader3);
        POOLS.await_no_retiring();
    }

    #[test]
    #[cfg(unix)]
    fn r3_matter_cold_first_read_before_deliver_and_before_adopt_expiry_auto_retires() {
        let _guard = POOLS_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        POOLS.await_no_retiring();
        *crate::sqlite_file::read_pool::BEFORE_DELIVER_HOOK
            .lock()
            .unwrap() = None;
        *crate::sqlite_file::read_pool::BEFORE_ADOPT_HOOK
            .lock()
            .unwrap() = None;
        const BOT: &str = "a9b31a2e-96eb-45cc-959f-c496ed78c292";
        let root = tempfile::tempdir().unwrap();

        // (1) Before worker delivery on cold MatterStore read
        {
            let real = root.path().join("mf1_real");
            let sym = root.path().join("mf1_sym");
            let logical = seed_matter_root(&real);
            std::os::unix::fs::symlink(&real, &sym).unwrap();
            let (in_tx, in_rx) = mpsc::sync_channel::<()>(1);
            let (go_tx, go_rx) = mpsc::sync_channel::<()>(1);
            *crate::sqlite_file::read_pool::BEFORE_DELIVER_HOOK
                .lock()
                .unwrap() = Some(Box::new(move || {
                let _ = in_tx.send(());
                let _ = go_rx.recv_timeout(Duration::from_secs(3));
            }));
            let res = std::thread::scope(|scope| {
                let t = scope.spawn(|| {
                    let _limit =
                        crate::ReadDeadline::enter(Instant::now() + Duration::from_millis(30));
                    MatterStore::new(&sym)
                        .with_registration(|_, _| Some(BOT.to_owned()))
                        .require("scope", MatterQuery::registered_logical(BOT))
                });
                in_rx.recv_timeout(Duration::from_secs(2)).unwrap();
                let r = t.join().unwrap();
                go_tx.send(()).unwrap();
                r
            });
            assert!(matches!(res, Err(MatterStoreError::Busy)));
            let reader = DirectoryReader::open(&real).unwrap();
            assert_eq!(
                reader.lookup(&[("scope", BOT)], false).unwrap()[0]
                    .as_ref()
                    .unwrap()
                    .as_ref()
                    .unwrap()
                    .0,
                logical
            );
            drop(reader);
            POOLS.await_no_retiring();
        }

        // (2) Before caller adoption on cold DirectoryReader::open
        {
            let real = root.path().join("mf2_real");
            let sym = root.path().join("mf2_sym");
            let logical = seed_matter_root(&real);
            std::os::unix::fs::symlink(&real, &sym).unwrap();
            let (in_tx, in_rx) = mpsc::sync_channel::<()>(1);
            let (go_tx, go_rx) = mpsc::sync_channel::<()>(1);
            let d = Instant::now() + Duration::from_millis(35);
            *crate::sqlite_file::read_pool::BEFORE_ADOPT_HOOK
                .lock()
                .unwrap() = Some(Box::new(move || {
                let _ = in_tx.send(());
                let _ = go_rx.recv_timeout(Duration::from_secs(3));
            }));
            let res = std::thread::scope(|scope| {
                let t = scope.spawn(|| {
                    let _limit = crate::ReadDeadline::enter(d);
                    DirectoryReader::open(&sym)
                });
                in_rx.recv_timeout(Duration::from_secs(2)).unwrap();
                std::thread::sleep(
                    d.saturating_duration_since(Instant::now()) + Duration::from_millis(5),
                );
                go_tx.send(()).unwrap();
                t.join().unwrap()
            });
            assert!(res.err().unwrap().is_busy());
            let reader = DirectoryReader::open(&real).unwrap();
            assert_eq!(
                reader.lookup(&[("scope", BOT)], false).unwrap()[0]
                    .as_ref()
                    .unwrap()
                    .as_ref()
                    .unwrap()
                    .0,
                logical
            );
            drop(reader);
            POOLS.await_no_retiring();
        }
    }

    struct MatterProofHookGuard;
    impl Drop for MatterProofHookGuard {
        fn drop(&mut self) {
            *DROP_HOOK_FACTORY.lock().unwrap_or_else(|e| e.into_inner()) = None;
            *BEFORE_BIND_HOOK.lock().unwrap_or_else(|e| e.into_inner()) = None;
            *AFTER_ROUTE_UPGRADE_HOOK
                .lock()
                .unwrap_or_else(|e| e.into_inner()) = None;
            *AFTER_OPEN_HOOK.lock().unwrap_or_else(|e| e.into_inner()) = None;
            *BEFORE_HOLDER_DROP_LOCK_HOOK
                .lock()
                .unwrap_or_else(|e| e.into_inner()) = None;
            *WORKER_ATTEMPT_DROP_HOOK
                .lock()
                .unwrap_or_else(|e| e.into_inner()) = None;
            *BEFORE_BEGIN_ATTEMPT_HOOK
                .lock()
                .unwrap_or_else(|e| e.into_inner()) = None;
            *BEFORE_BEGIN_WORKER_LOCK_HOOK
                .lock()
                .unwrap_or_else(|e| e.into_inner()) = None;
            *AFTER_ROUTE_SLOTS_CHECK_HOOK
                .lock()
                .unwrap_or_else(|e| e.into_inner()) = None;
            *BEFORE_PROMOTE_HOOK
                .lock()
                .unwrap_or_else(|e| e.into_inner()) = None;
            *BEFORE_ROUTE_LOCK_HOOK
                .lock()
                .unwrap_or_else(|e| e.into_inner()) = None;
            *BEFORE_BIND_LOCK_HOOK
                .lock()
                .unwrap_or_else(|e| e.into_inner()) = None;
            *AFTER_PROMOTE_SLOTS_CHECK_HOOK
                .lock()
                .unwrap_or_else(|e| e.into_inner()) = None;
        }
    }

    #[test]
    fn sce1_reverse_drop_order_worker_gap_must_not_kill_live_sibling() {
        let _guard = POOLS_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let _hooks = MatterProofHookGuard;
        POOLS.await_no_retiring();
        const BOT: &str = "a9b31a2e-96eb-45cc-959f-c496ed78c292";
        let root = tempfile::tempdir().unwrap();

        // Part A (S-CE-1a — GENUINELY REACHABLE): BOTH run_with (WaitLedger) AND bounded_hold (DirectoryReader::open).
        for (label, use_bounded) in [
            ("wait_ledger_run_with", false),
            ("directory_reader_bounded", true),
        ] {
            *BEFORE_BIND_HOOK.lock().unwrap() = None;
            *BEFORE_BEGIN_ATTEMPT_HOOK.lock().unwrap() = None;
            *WORKER_ATTEMPT_DROP_HOOK.lock().unwrap() = None;
            let home = root.path().join(format!("sce1_{label}"));
            let logical = seed_matter_root(&home);
            let target = home.join(crate::matter::MATTER_DATABASE);

            let (w1_bind_in_tx, w1_bind_in_rx) = mpsc::sync_channel::<()>(1);
            let (w1_bind_go_tx, w1_bind_go_rx) = mpsc::sync_channel::<()>(1);
            let (w1_drop_in_tx, w1_drop_in_rx) = mpsc::sync_channel::<()>(1);
            let (w1_drop_go_tx, w1_drop_go_rx) = mpsc::sync_channel::<()>(1);
            let (t2_pre_in_tx, t2_pre_in_rx) = mpsc::sync_channel::<()>(1);
            let (t2_pre_go_tx, t2_pre_go_rx) = mpsc::sync_channel::<()>(1);
            let begin_calls = Arc::new(AtomicUsize::new(0));
            let target_id = Arc::new(AtomicUsize::new(0));

            {
                let t = target.clone();
                let itx = Arc::new(Mutex::new(Some(w1_bind_in_tx)));
                let grx = Arc::new(Mutex::new(Some(w1_bind_go_rx)));
                *BEFORE_BIND_HOOK.lock().unwrap() = Some(Arc::new(move |p| {
                    if p == t {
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
                let calls = begin_calls.clone();
                let tid = target_id.clone();
                let itx = Arc::new(Mutex::new(Some(t2_pre_in_tx)));
                let grx = Arc::new(Mutex::new(Some(t2_pre_go_rx)));
                *BEFORE_BEGIN_ATTEMPT_HOOK.lock().unwrap() = Some(Arc::new(move |id| {
                    let seq = calls.fetch_add(1, Ordering::SeqCst);
                    if seq == 0 {
                        tid.store(id as usize, Ordering::SeqCst);
                    } else if id as usize == tid.load(Ordering::SeqCst) {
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
                let tid = target_id.clone();
                let itx = Arc::new(Mutex::new(Some(w1_drop_in_tx)));
                let grx = Arc::new(Mutex::new(Some(w1_drop_go_rx)));
                *WORKER_ATTEMPT_DROP_HOOK.lock().unwrap() = Some(Arc::new(move |id| {
                    if id as usize == tid.load(Ordering::SeqCst) {
                        if let Some(tx) = itx.lock().unwrap().take() {
                            let _ = tx.send(());
                        }
                        if let Some(rx) = grx.lock().unwrap().take() {
                            let _ = rx.recv_timeout(Duration::from_secs(2));
                        }
                    }
                }));
            }

            let d1 = Instant::now() + Duration::from_millis(150);
            let (t1_is_err, obs_strong, obs_active_workers, obs_pending, obs_retiring, t2_ok) =
                std::thread::scope(|scope| {
                    let h1 = home.clone();
                    let t1 = scope.spawn(move || {
                        let _limit = crate::ReadDeadline::enter(d1);
                        if use_bounded {
                            DirectoryReader::open(&h1).is_err()
                        } else {
                            crate::matter::v10::WaitLedger::new(&h1)
                                .armed("scope", None)
                                .is_err()
                        }
                    });
                    w1_bind_in_rx.recv_timeout(Duration::from_secs(2)).unwrap();

                    let h2 = home.clone();
                    let t2 = scope.spawn(move || {
                        let _limit =
                            crate::ReadDeadline::enter(Instant::now() + Duration::from_secs(2));
                        if use_bounded {
                            let r = DirectoryReader::open(&h2)?;
                            let rows = r.lookup(&[("scope", BOT)], false)?;
                            Ok::<bool, Error>(
                                rows[0]
                                    .as_ref()
                                    .ok()
                                    .and_then(|v| v.as_ref())
                                    .map(|v| v.0.as_str())
                                    == Some(logical.as_str()),
                            )
                        } else {
                            crate::matter::v10::WaitLedger::new(&h2)
                                .armed("scope", None)
                                .map(|_| true)
                                .map_err(|_| Error::Fenced)
                        }
                    });
                    t2_pre_in_rx.recv_timeout(Duration::from_secs(2)).unwrap();

                    w1_bind_go_tx.send(()).unwrap();
                    w1_drop_in_rx.recv_timeout(Duration::from_secs(2)).unwrap();

                    let id = target_id.load(Ordering::SeqCst) as u64;
                    let (sc, workers_len, pend_len) = {
                        let reg = POOLS.state.lock().unwrap();
                        let e = reg.entries.get(&id).unwrap();
                        (
                            e.pool.strong_count(),
                            e.active_workers.len(),
                            e.pending_routes.len(),
                        )
                    };
                    let t1_err = t1.join().unwrap();
                    let retiring_after_t1 = POOLS.is_retiring(id);
                    w1_drop_go_tx.send(()).unwrap();
                    t2_pre_go_tx.send(()).unwrap();
                    let t2_res = t2.join().unwrap();
                    (t1_err, sc, workers_len, pend_len, retiring_after_t1, t2_res)
                });
            eprintln!(
                "SCE1_OBS case={label} t1_is_err={t1_is_err} strong_at_gap={obs_strong} active_workers_at_gap={obs_active_workers} pending_routes={obs_pending} retiring_after_t1={obs_retiring} t2_ok={t2_ok:?}"
            );
            assert!(t1_is_err, "T1 expected timeout error on {label}");
            assert_eq!(
                obs_strong, 2,
                "expected exact {{T1 caller, T2 caller}} strong refs"
            );
            assert_eq!(
                obs_active_workers, 1,
                "expected T1 worker active_workers == 1 at drop gap"
            );
            assert_eq!(
                obs_pending, 1,
                "expected T2 pending_routes == 1 at drop gap"
            );
            assert!(
                !obs_retiring && matches!(t2_ok, Ok(true)),
                "S-CE-1 REPRODUCED on {label}: reverse-drop worker gap falsely retired pool and killed live sibling T2 (strong={obs_strong}, active_workers={obs_active_workers}, pending={obs_pending}, retiring={obs_retiring}, t2={t2_ok:?})"
            );
            POOLS.await_no_retiring();
        }

        // Part B (S-CE-1b — GENUINELY REACHABLE): timed-out T1a's late worker still active
        // while normal-error T1b finishes with Err(NotFound) and live sibling T2 holds pending_routes.
        {
            *BEFORE_BIND_HOOK.lock().unwrap() = None;
            *BEFORE_BEGIN_ATTEMPT_HOOK.lock().unwrap() = None;
            *WORKER_ATTEMPT_DROP_HOOK.lock().unwrap() = None;
            *AFTER_OPEN_HOOK.lock().unwrap() = None;
            let home_b = root.path().join("sce1b_late_worker_normal_error");
            let logical_b = seed_matter_root(&home_b);
            let target_b = home_b.join(crate::matter::MATTER_DATABASE);

            let (t1a_in_tx, t1a_in_rx) = mpsc::sync_channel::<()>(1);
            let (t1a_go_tx, t1a_go_rx) = mpsc::sync_channel::<()>(1);
            let (t2_in_tx, t2_in_rx) = mpsc::sync_channel::<()>(1);
            let (t2_go_tx, t2_go_rx) = mpsc::sync_channel::<()>(1);
            let begin_calls = Arc::new(AtomicUsize::new(0));
            let target_id = Arc::new(AtomicUsize::new(0));
            let open_calls = Arc::new(AtomicUsize::new(0));

            {
                let t = target_b.clone();
                let ocalls = open_calls.clone();
                let itx = Arc::new(Mutex::new(Some(t1a_in_tx)));
                let grx = Arc::new(Mutex::new(Some(t1a_go_rx)));
                *AFTER_OPEN_HOOK.lock().unwrap() = Some(Arc::new(move |p| {
                    if p == t && ocalls.fetch_add(1, Ordering::SeqCst) == 0 {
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
                let calls = begin_calls.clone();
                let tid = target_id.clone();
                let itx = Arc::new(Mutex::new(Some(t2_in_tx)));
                let grx = Arc::new(Mutex::new(Some(t2_go_rx)));
                *BEFORE_BEGIN_ATTEMPT_HOOK.lock().unwrap() = Some(Arc::new(move |id| {
                    let seq = calls.fetch_add(1, Ordering::SeqCst);
                    if seq == 0 {
                        tid.store(id as usize, Ordering::SeqCst);
                    } else if seq == 1 && id as usize == tid.load(Ordering::SeqCst) {
                        if let Some(tx) = itx.lock().unwrap().take() {
                            let _ = tx.send(());
                        }
                        if let Some(rx) = grx.lock().unwrap().take() {
                            let _ = rx.recv_timeout(Duration::from_secs(2));
                        }
                    }
                }));
            }

            let (t1a_busy, t1b_not_found, retiring_after_t1b, t2_ok_b) =
                std::thread::scope(|scope| {
                    let h1a = home_b.clone();
                    let t1a = scope.spawn(move || {
                        let _limit =
                            crate::ReadDeadline::enter(Instant::now() + Duration::from_millis(40));
                        matches!(
                            MatterStore::new(&h1a)
                                .with_registration(|_, _| Some(BOT.to_owned()))
                                .require("scope", MatterQuery::registered_logical(BOT)),
                            Err(MatterStoreError::Busy)
                        )
                    });
                    t1a_in_rx.recv_timeout(Duration::from_secs(2)).unwrap();

                    let h2 = home_b.clone();
                    let t2 = scope.spawn(move || {
                        let _limit =
                            crate::ReadDeadline::enter(Instant::now() + Duration::from_secs(2));
                        let r = DirectoryReader::open(&h2)?;
                        let rows = r.lookup(&[("scope", BOT)], false)?;
                        Ok::<bool, Error>(
                            rows[0]
                                .as_ref()
                                .ok()
                                .and_then(|v| v.as_ref())
                                .map(|v| v.0.as_str())
                                == Some(logical_b.as_str()),
                        )
                    });
                    t2_in_rx.recv_timeout(Duration::from_secs(2)).unwrap();

                    let a_busy = t1a.join().unwrap();
                    // T1b runs on parallel slot 2 while T1a's late worker is still in AFTER_OPEN_HOOK
                    // and T2 holds pending_routes, returning a normal NotFound error.
                    let b_res =
                        MatterStore::new(&home_b).query("scope", MatterQuery::get("absent-matter"));
                    let id = target_id.load(Ordering::SeqCst) as u64;
                    let ret = POOLS.is_retiring(id);
                    t2_go_tx.send(()).unwrap();
                    let r2 = t2.join().unwrap();
                    t1a_go_tx.send(()).unwrap();
                    (
                        a_busy,
                        matches!(b_res, Err(MatterStoreError::NotFound)),
                        ret,
                        r2,
                    )
                });
            eprintln!(
                "SCE1_OBS case=sce1b_late_worker_plus_normal_error t1a_busy={t1a_busy} t1b_not_found={t1b_not_found} retiring_after_t1b={retiring_after_t1b} t2_ok={t2_ok_b:?}"
            );
            assert!(t1a_busy && t1b_not_found);
            assert!(!retiring_after_t1b && matches!(t2_ok_b, Ok(true)));
            POOLS.await_no_retiring();
        }

        // Part C (Single-thread normal-reply control): normal single-thread replies drop
        // WorkerToken cleanly without misreporting S-CE-1 or falsely retiring live readers.
        *BEFORE_BIND_HOOK.lock().unwrap() = None;
        *BEFORE_BEGIN_ATTEMPT_HOOK.lock().unwrap() = None;
        *AFTER_OPEN_HOOK.lock().unwrap() = None;
        let single_thread_drops = Arc::new(AtomicUsize::new(0));
        {
            let drops = single_thread_drops.clone();
            *WORKER_ATTEMPT_DROP_HOOK.lock().unwrap() = Some(Arc::new(move |_| {
                drops.fetch_add(1, Ordering::SeqCst);
            }));
        }
        let home_neg = root.path().join("sce1_neg");
        let logical_neg = seed_matter_root(&home_neg);
        let r = DirectoryReader::open(&home_neg).unwrap();
        assert_eq!(
            r.lookup(&[("scope", BOT)], false).unwrap()[0]
                .as_ref()
                .unwrap()
                .as_ref()
                .unwrap()
                .0,
            logical_neg
        );
        assert!(
            crate::matter::v10::WaitLedger::new(&home_neg)
                .armed("scope", None)
                .is_ok()
        );
        assert_eq!(
            MatterStore::new(&home_neg)
                .with_registration(|_, _| Some(BOT.to_owned()))
                .require("scope", MatterQuery::registered_logical(BOT))
                .unwrap(),
            logical_neg
        );
        assert!(single_thread_drops.load(Ordering::SeqCst) >= 3);
        drop(r);
        POOLS.await_no_retiring();
    }

    #[test]
    #[cfg(unix)]
    fn sce2_test_injected_pre_enter_route_drop_double_clone_bounded_f3a_repro() {
        let _guard = POOLS_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let _hooks = MatterProofHookGuard;
        POOLS.await_no_retiring();
        const BOT: &str = "a9b31a2e-96eb-45cc-959f-c496ed78c292";
        let root = tempfile::tempdir().unwrap();

        // Positive Sample [TEST-INJECTED PRECONDITION: drop(RoPool::route(&sym))]:
        // RouteToken::drop immediately returns the dropped route token so pending_routes == 0
        // and sole-caller timeout auto-retires & fences by_physical cleanly on both
        // MatterStore::require and DirectoryReader::open.
        for (label, use_directory) in [
            ("matter_store_require", false),
            ("directory_reader_open", true),
        ] {
            *BEFORE_BIND_HOOK.lock().unwrap() = None;
            *AFTER_OPEN_HOOK.lock().unwrap() = None;
            let real = root.path().join(format!("sce2_{label}_real"));
            let sym = root.path().join(format!("sce2_{label}_sym"));
            let logical = seed_matter_root(&real);
            std::os::unix::fs::symlink(&real, &sym).unwrap();
            let p_sym = sym.join(crate::matter::MATTER_DATABASE);
            let db_key = database_identity(&real.join(crate::matter::MATTER_DATABASE)).unwrap();

            let (in_tx, in_rx) = mpsc::sync_channel::<()>(1);
            let (go_tx, go_rx) = mpsc::sync_channel::<()>(1);
            {
                let ps = p_sym.clone();
                let itx = Arc::new(Mutex::new(Some(in_tx)));
                let grx = Arc::new(Mutex::new(Some(go_rx)));
                let hook: BeforeBindHook = Arc::new(move |p| {
                    if p == ps {
                        if let Some(tx) = itx.lock().unwrap().take() {
                            let _ = tx.send(());
                        }
                        if let Some(rx) = grx.lock().unwrap().take() {
                            let _ = rx.recv_timeout(Duration::from_secs(2));
                        }
                    }
                });
                if use_directory {
                    *BEFORE_BIND_HOOK.lock().unwrap() = Some(hook);
                } else {
                    *AFTER_OPEN_HOOK.lock().unwrap() = Some(hook);
                }
            }

            let (
                sym_err,
                obs_strong,
                obs_active_workers,
                obs_pending,
                obs_is_retiring,
                real_short_err,
            ) = std::thread::scope(|scope| {
                let s = sym.clone();
                let t1 = scope.spawn(move || {
                    let _limit =
                        crate::ReadDeadline::enter(Instant::now() + Duration::from_millis(60));
                    if use_directory {
                        DirectoryReader::open(&s).is_err()
                    } else {
                        MatterStore::new(&s)
                            .with_registration(|_, _| Some(BOT.to_owned()))
                            .require("scope", MatterQuery::registered_logical(BOT))
                            .is_err()
                    }
                });
                in_rx.recv_timeout(Duration::from_secs(2)).unwrap();
                // Test-injected pre-enter route drop: RouteToken::drop immediately clears it.
                drop(RoPool::route(&sym).unwrap());
                let (sc_before, workers_before, pend_before) = {
                    let reg = POOLS.state.lock().unwrap();
                    let id = *reg.by_logical.get(&p_sym).unwrap();
                    let e = reg.entries.get(&id).unwrap();
                    (
                        e.pool.strong_count(),
                        e.active_workers.len(),
                        e.pending_routes.len(),
                    )
                };
                let err = t1.join().unwrap();
                let is_retiring = {
                    let reg = POOLS.state.lock().unwrap();
                    reg.by_logical
                        .get(&p_sym)
                        .and_then(|id| reg.entries.get(id))
                        .is_none_or(|e| matches!(e.phase, Phase::Retiring(_)))
                };
                let real_short = if !use_directory {
                    let _limit =
                        crate::ReadDeadline::enter(Instant::now() + Duration::from_millis(20));
                    DirectoryReader::open(&real).err()
                } else {
                    None
                };
                go_tx.send(()).unwrap();
                (
                    err,
                    sc_before,
                    workers_before,
                    pend_before,
                    is_retiring,
                    real_short,
                )
            });
            eprintln!(
                "SCE2_OBS case={label} sym_err={sym_err} strong_with_caller={obs_strong} active_workers={obs_active_workers} pending_routes={obs_pending} is_retiring_after_t1={obs_is_retiring} real_short={real_short_err:?} db_key={db_key:?}"
            );
            assert!(sym_err);
            assert_eq!(obs_active_workers, 1);
            assert_eq!(
                obs_pending, 0,
                "RouteToken::drop must immediately return pending_routes to 0 on {label}"
            );
            assert!(
                obs_is_retiring,
                "S-CE-2 REPRODUCED on {label}: sole-caller timeout did not auto-retire after dropped route (strong={obs_strong}, active_workers={obs_active_workers}, pending={obs_pending}, real_short={real_short_err:?})"
            );
            if !use_directory {
                assert!(
                    real_short_err.as_ref().is_some_and(|e| e.is_busy()),
                    "S-CE-2 F3a REPRODUCED on {label}: real alias got {real_short_err:?} instead of Busy"
                );
            }
            let r = DirectoryReader::open(&real).unwrap();
            assert_eq!(
                r.lookup(&[("scope", BOT)], false).unwrap()[0]
                    .as_ref()
                    .unwrap()
                    .as_ref()
                    .unwrap()
                    .0,
                logical
            );
            drop(r);
            POOLS.await_no_retiring();
        }
    }

    #[test]
    #[cfg(unix)]
    fn sce3a_missing_db_must_not_promote_sibling_oncelock_source() {
        let _guard = POOLS_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let _hooks = MatterProofHookGuard;
        POOLS.await_no_retiring();
        const BOT: &str = "a9b31a2e-96eb-45cc-959f-c496ed78c292";
        let root = tempfile::tempdir().unwrap();

        // Positive Sample A (GENUINELY REACHABLE via MatterStore::query missing-DB + sibling require):
        let real = root.path().join("sce3a_real");
        let sym = root.path().join("sce3a_sym");
        std::fs::create_dir_all(&real).unwrap();
        std::os::unix::fs::symlink(&real, &sym).unwrap();
        let p_sym = sym.join(crate::matter::MATTER_DATABASE);

        let (t1_prom_in_tx, t1_prom_in_rx) = mpsc::sync_channel::<()>(1);
        let (t1_prom_go_tx, t1_prom_go_rx) = mpsc::sync_channel::<()>(1);
        let (t2_open_in_tx, t2_open_in_rx) = mpsc::sync_channel::<()>(1);
        let (t2_open_go_tx, t2_open_go_rx) = mpsc::sync_channel::<()>(1);
        {
            let ps = p_sym.clone();
            let itx = Arc::new(Mutex::new(Some(t1_prom_in_tx)));
            let grx = Arc::new(Mutex::new(Some(t1_prom_go_rx)));
            *BEFORE_PROMOTE_HOOK.lock().unwrap() = Some(Arc::new(move |p| {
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
            let ps = p_sym.clone();
            let itx = Arc::new(Mutex::new(Some(t2_open_in_tx)));
            let grx = Arc::new(Mutex::new(Some(t2_open_go_rx)));
            *AFTER_OPEN_HOOK.lock().unwrap() = Some(Arc::new(move |p| {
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

        let (t1_res, t2_res, phase_active_after_both_fail, real_err) =
            std::thread::scope(|scope| {
                let s1 = sym.clone();
                let t1 = scope.spawn(move || {
                    MatterStore::new(&s1).query("scope", MatterQuery::open_matters())
                });
                t1_prom_in_rx.recv_timeout(Duration::from_secs(2)).unwrap();

                let _logical = seed_matter_root(&real);
                let s2 = sym.clone();
                let t2 = scope.spawn(move || {
                    let _limit =
                        crate::ReadDeadline::enter(Instant::now() + Duration::from_millis(35));
                    MatterStore::new(&s2)
                        .with_registration(|_, _| Some(BOT.to_owned()))
                        .require("scope", MatterQuery::registered_logical(BOT))
                });
                t2_open_in_rx.recv_timeout(Duration::from_secs(2)).unwrap();
                t1_prom_go_tx.send(()).unwrap();
                let r1 = t1.join().unwrap();
                let r2 = t2.join().unwrap();
                let active_after = {
                    let reg = POOLS.state.lock().unwrap();
                    reg.by_logical
                        .get(&p_sym)
                        .and_then(|id| reg.entries.get(id))
                        .is_some_and(|e| matches!(e.phase, Phase::Active(_)))
                };
                let real_short = {
                    let _limit =
                        crate::ReadDeadline::enter(Instant::now() + Duration::from_millis(20));
                    DirectoryReader::open(&real).err()
                };
                t2_open_go_tx.send(()).unwrap();
                (r1, r2, active_after, real_short)
            });
        eprintln!(
            "SCE3A_OBS part=query t1_res={t1_res:?} t2_res={t2_res:?} phase_active_after_both_fail={phase_active_after_both_fail} real_err={real_err:?}"
        );
        assert!(t1_res.is_err() && t2_res.is_err());
        assert!(
            !phase_active_after_both_fail,
            "S-CE-3a REPRODUCED (query): missing-DB T1 promoted Active(src) even though BOTH T1 ({t1_res:?}) and T2 ({t2_res:?}) failed! real_err={real_err:?}"
        );
        assert!(
            real_err.as_ref().is_some_and(|e| e.is_busy()),
            "S-CE-3a F3a REPRODUCED: real alias got {real_err:?} instead of Busy"
        );
        POOLS.await_no_retiring();

        // Positive Sample B (MatterStore::begin_read_request missing-DB must reject when sibling binds DB):
        *BEFORE_PROMOTE_HOOK.lock().unwrap() = None;
        *AFTER_OPEN_HOOK.lock().unwrap() = None;
        let real_b = root.path().join("sce3a_b_real");
        let sym_b = root.path().join("sce3a_b_sym");
        std::fs::create_dir_all(&real_b).unwrap();
        std::os::unix::fs::symlink(&real_b, &sym_b).unwrap();
        let p_sym_b = sym_b.join(crate::matter::MATTER_DATABASE);
        let (b1_in_tx, b1_in_rx) = mpsc::sync_channel::<()>(1);
        let (b1_go_tx, b1_go_rx) = mpsc::sync_channel::<()>(1);
        let (b2_in_tx, b2_in_rx) = mpsc::sync_channel::<()>(1);
        let (b2_go_tx, b2_go_rx) = mpsc::sync_channel::<()>(1);
        {
            let ps = p_sym_b.clone();
            let itx = Arc::new(Mutex::new(Some(b1_in_tx)));
            let grx = Arc::new(Mutex::new(Some(b1_go_rx)));
            *BEFORE_PROMOTE_HOOK.lock().unwrap() = Some(Arc::new(move |p| {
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
            let ps = p_sym_b.clone();
            let itx = Arc::new(Mutex::new(Some(b2_in_tx)));
            let grx = Arc::new(Mutex::new(Some(b2_go_rx)));
            *AFTER_OPEN_HOOK.lock().unwrap() = Some(Arc::new(move |p| {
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
        let (req_ok, active_b) = std::thread::scope(|scope| {
            let s1 = sym_b.clone();
            let t1 = scope.spawn(move || {
                let mut ms = MatterStore::new(&s1);
                let r = ms.begin_read_request();
                (r.is_ok(), ms)
            });
            b1_in_rx.recv_timeout(Duration::from_secs(2)).unwrap();
            let _ = seed_matter_root(&real_b);
            let s2 = sym_b.clone();
            let t2 = scope.spawn(move || {
                let _limit = crate::ReadDeadline::enter(Instant::now() + Duration::from_millis(35));
                MatterStore::new(&s2)
                    .with_registration(|_, _| Some(BOT.to_owned()))
                    .require("scope", MatterQuery::registered_logical(BOT))
            });
            b2_in_rx.recv_timeout(Duration::from_secs(2)).unwrap();
            b1_go_tx.send(()).unwrap();
            let (ok, ms_held) = t1.join().unwrap();
            let _ = t2.join().unwrap();
            let active = {
                let reg = POOLS.state.lock().unwrap();
                reg.by_logical
                    .get(&p_sym_b)
                    .and_then(|id| reg.entries.get(id))
                    .is_some_and(|e| matches!(e.phase, Phase::Active(_)))
            };
            b2_go_tx.send(()).unwrap();
            drop(ms_held);
            (ok, active)
        });
        eprintln!("SCE3A_OBS part=begin_read_request req_ok={req_ok} active_b={active_b}");
        assert!(
            !req_ok && !active_b,
            "S-CE-3a REPRODUCED (begin_read_request): missing-DB ReadRequest succeeded or promoted Active(src) after sibling bound DB (req_ok={req_ok}, active_b={active_b})"
        );
        POOLS.await_no_retiring();

        // Negative Control: missing-DB query finishes before DB exists -> never becomes Active.
        *BEFORE_PROMOTE_HOOK.lock().unwrap() = None;
        *AFTER_OPEN_HOOK.lock().unwrap() = None;
        let neg = root.path().join("sce3a_neg");
        std::fs::create_dir_all(&neg).unwrap();
        assert!(
            MatterStore::new(&neg)
                .query("scope", MatterQuery::open_matters())
                .unwrap()
                .is_none()
        );
        POOLS.await_no_retiring();
    }

    #[test]
    #[cfg(unix)]
    fn sce3b_released_missing_read_request_must_not_leave_sticky_admitted_holder() {
        let _guard = POOLS_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let _hooks = MatterProofHookGuard;
        POOLS.await_no_retiring();
        const BOT: &str = "a9b31a2e-96eb-45cc-959f-c496ed78c292";
        let root = tempfile::tempdir().unwrap();
        let real = root.path().join("sce3b_real");
        let sym = root.path().join("sce3b_sym");
        std::fs::create_dir_all(&real).unwrap();
        std::os::unix::fs::symlink(&real, &sym).unwrap();
        let p_sym = sym.join(crate::matter::MATTER_DATABASE);

        // 1. T1 opens ReadRequest(present=false) -> owns a long-lived HolderHandle while Reserving.
        let mut store1 = MatterStore::new(&sym);
        store1.begin_read_request().unwrap();
        let id = *POOLS.state.lock().unwrap().by_logical.get(&p_sym).unwrap();

        // 2. T2 routes to the SAME pool id via real MatterStore::require and pauses before enter_attempt.
        let (t2_pre_in_tx, t2_pre_in_rx) = mpsc::sync_channel::<()>(1);
        let (t2_pre_go_tx, t2_pre_go_rx) = mpsc::sync_channel::<()>(1);
        let (t2_open_in_tx, t2_open_in_rx) = mpsc::sync_channel::<()>(1);
        let (t2_open_go_tx, t2_open_go_rx) = mpsc::sync_channel::<()>(1);
        {
            let itx = Arc::new(Mutex::new(Some(t2_pre_in_tx)));
            let grx = Arc::new(Mutex::new(Some(t2_pre_go_rx)));
            *BEFORE_BEGIN_ATTEMPT_HOOK.lock().unwrap() = Some(Arc::new(move |seen| {
                if seen == id {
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
            let ps = p_sym.clone();
            let itx = Arc::new(Mutex::new(Some(t2_open_in_tx)));
            let grx = Arc::new(Mutex::new(Some(t2_open_go_rx)));
            *AFTER_OPEN_HOOK.lock().unwrap() = Some(Arc::new(move |p| {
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

        let (t2_res, retiring_after_t2, real_short_err) = std::thread::scope(|scope| {
            let s2 = sym.clone();
            let t2 = scope.spawn(move || {
                let _limit =
                    crate::ReadDeadline::enter(Instant::now() + Duration::from_millis(200));
                MatterStore::new(&s2)
                    .with_registration(|_, _| Some(BOT.to_owned()))
                    .require("scope", MatterQuery::registered_logical(BOT))
            });
            t2_pre_in_rx.recv_timeout(Duration::from_secs(2)).unwrap();
            // 3. Long-lived holder store1 drops -> HolderHandle::drop removes its token while T2 keeps pool alive.
            drop(store1);
            // 4. DB is created; release T2 -> binds reserved_source, pauses in AFTER_OPEN_HOOK, times out Busy as SOLE caller!
            let _logical = seed_matter_root(&real);
            t2_pre_go_tx.send(()).unwrap();
            t2_open_in_rx.recv_timeout(Duration::from_secs(2)).unwrap();
            let r2 = t2.join().unwrap();
            let retiring = POOLS.is_retiring(id);
            let real_short = {
                let _limit = crate::ReadDeadline::enter(Instant::now() + Duration::from_millis(20));
                DirectoryReader::open(&real).err()
            };
            t2_open_go_tx.send(()).unwrap();
            (r2, retiring, real_short)
        });
        eprintln!(
            "SCE3B_OBS id={id} t2_res={t2_res:?} retiring_after_t2={retiring_after_t2} real_short={real_short_err:?}"
        );
        assert!(matches!(t2_res, Err(MatterStoreError::Busy)));
        assert!(
            retiring_after_t2 && real_short_err.as_ref().is_some_and(|e| e.is_busy()),
            "S-CE-3b REPRODUCED: dropped ReadRequest(present=false) left stale holder ownership and blocked sole-caller auto-retirement! retiring={retiring_after_t2}, real_short={real_short_err:?}"
        );
        POOLS.await_no_retiring();

        // Negative Control: while ReadRequest(present=false) stays ALIVE, short timeout must NOT strip it.
        *BEFORE_BEGIN_ATTEMPT_HOOK.lock().unwrap() = None;
        *AFTER_OPEN_HOOK.lock().unwrap() = None;
        let neg = root.path().join("sce3b_neg");
        std::fs::create_dir_all(&neg).unwrap();
        let mut live_req = MatterStore::new(&neg);
        live_req.begin_read_request().unwrap();
        {
            let _limit = crate::ReadDeadline::enter(Instant::now());
            assert!(matches!(
                live_req.query("scope", MatterQuery::open_matters()),
                Err(MatterStoreError::Busy)
            ));
        }
        assert!(
            live_req
                .query("scope", MatterQuery::open_matters())
                .unwrap()
                .is_none()
        );
        drop(live_req);
        POOLS.await_no_retiring();
    }

    #[test]
    fn sce5_4_matter_route_until_post_lock_expiry_must_not_insert_entry() {
        let _guard = POOLS_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let _hooks = MatterProofHookGuard;
        POOLS.await_no_retiring();
        let root = tempfile::tempdir().unwrap();
        let home = root.path().join("sce5_4_home");
        let _ = seed_matter_root(&home);
        let target = home.join(crate::matter::MATTER_DATABASE);

        let d = Instant::now() + Duration::from_millis(20);
        let entered_after_deadline = Arc::new(AtomicBool::new(false));
        {
            let t = target.clone();
            *BEFORE_ROUTE_LOCK_HOOK.lock().unwrap() = Some(Arc::new(move |p| {
                if p == t {
                    let left = d.saturating_duration_since(Instant::now());
                    std::thread::sleep(left + Duration::from_millis(5));
                }
            }));
        }
        {
            let flag = entered_after_deadline.clone();
            *BEFORE_BEGIN_ATTEMPT_HOOK.lock().unwrap() = Some(Arc::new(move |_| {
                flag.store(true, Ordering::SeqCst);
            }));
        }
        let res = {
            let _limit = crate::ReadDeadline::enter(d);
            DirectoryReader::open(&home)
        };
        let mutated = entered_after_deadline.load(Ordering::SeqCst);
        eprintln!(
            "SCE5_4_OBS res={:?} mutated_after_deadline={mutated}",
            res.as_ref().err()
        );
        assert!(res.err().unwrap().is_busy());
        assert!(
            !mutated,
            "S-CE-5.4 REPRODUCED: RoPool::route_until allocated/inserted a Reserving PoolEntry AFTER deadline expired before POOLS.state lock"
        );
        POOLS.await_no_retiring();

        // Negative Control: already expired before route_until -> zero mutation.
        *BEFORE_ROUTE_LOCK_HOOK.lock().unwrap() = None;
        entered_after_deadline.store(false, Ordering::SeqCst);
        let neg = {
            let _limit = crate::ReadDeadline::enter(Instant::now());
            DirectoryReader::open(&home)
        };
        assert!(neg.err().unwrap().is_busy());
        assert!(!entered_after_deadline.load(Ordering::SeqCst));
    }

    #[test]
    fn sce5_5_matter_bind_until_post_lock_expiry_must_not_bind_source() {
        let _guard = POOLS_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let _hooks = MatterProofHookGuard;
        POOLS.await_no_retiring();
        const BOT: &str = "a9b31a2e-96eb-45cc-959f-c496ed78c292";
        let root = tempfile::tempdir().unwrap();
        let home = root.path().join("sce5_5_home");
        let _ = seed_matter_root(&home);
        let target = home.join(crate::matter::MATTER_DATABASE);
        let db_key = database_identity(&target).unwrap();

        let d = Instant::now() + Duration::from_millis(25);
        let bound_after_deadline = Arc::new(AtomicBool::new(false));
        {
            let t = target.clone();
            *BEFORE_BIND_LOCK_HOOK.lock().unwrap() = Some(Arc::new(move |p| {
                if p == t {
                    let left = d.saturating_duration_since(Instant::now());
                    std::thread::sleep(left + Duration::from_millis(5));
                }
            }));
        }
        {
            let t = target.clone();
            let flag = bound_after_deadline.clone();
            *AFTER_OPEN_HOOK.lock().unwrap() = Some(Arc::new(move |p| {
                if p == t
                    && POOLS
                        .state
                        .lock()
                        .unwrap()
                        .by_physical
                        .contains_key(&db_key)
                {
                    flag.store(true, Ordering::SeqCst);
                }
            }));
        }
        let res = {
            let _limit = crate::ReadDeadline::enter(d);
            MatterStore::new(&home)
                .with_registration(|_, _| Some(BOT.to_owned()))
                .require("scope", MatterQuery::registered_logical(BOT))
        };
        let bound = bound_after_deadline.load(Ordering::SeqCst);
        eprintln!("SCE5_5_OBS res={res:?} bound_after_deadline={bound}");
        assert!(matches!(res, Err(MatterStoreError::Busy)));
        assert!(
            !bound,
            "S-CE-5.5 REPRODUCED: RoPool::bind_until bound self.source and by_physical AFTER deadline expired before POOLS.state lock"
        );
        POOLS.await_no_retiring();
    }

    #[test]
    fn sce5_3b_matter_promote_active_post_nested_lock_expiry_must_not_promote() {
        let _guard = POOLS_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let _hooks = MatterProofHookGuard;
        POOLS.await_no_retiring();
        let caller = std::thread::current().id();
        let root = tempfile::tempdir().unwrap();
        let home = root.path().join("sce5_3b_home");
        let _ = seed_matter_root(&home);
        let target = home.join(crate::matter::MATTER_DATABASE);

        // Case 1 (Cold DirectoryReader::open): pure monotonic deadline crossing (<= 30ms cap,
        // ZERO inter-thread wait under lock) right after nested slots.check() succeeds in
        // POOLS.admit_attempt. Must reject without promoting and reap to 0 entries.
        *AFTER_PROMOTE_SLOTS_CHECK_HOOK.lock().unwrap() = Some(Arc::new(move |_id, deadline| {
            let left = deadline
                .saturating_duration_since(Instant::now())
                .min(Duration::from_millis(30));
            std::thread::sleep(left + Duration::from_millis(3));
        }));

        let d = Instant::now() + Duration::from_millis(25);
        let res = {
            let _limit = crate::ReadDeadline::enter(d);
            DirectoryReader::open(&home)
        };
        let became_active = {
            let reg = POOLS.state.lock().unwrap();
            reg.by_logical
                .get(&target)
                .and_then(|id| reg.entries.get(id))
                .is_some_and(|e| matches!(e.phase, Phase::Active(_)))
        };
        eprintln!(
            "SCE5_3B_OBS case=cold_open ok={} became_active={became_active}",
            res.is_ok()
        );
        assert!(
            res.is_err() && !became_active,
            "S-CE-5.3b REPRODUCED: POOLS.admit_attempt promoted Active and returned Ok AFTER deadline expired across nested slots.check() lock"
        );
        POOLS.await_no_retiring();
        assert_eq!(POOLS.stats(), (0, 0, 0, 0));

        // Case 2 (Cold MatterStore::query with real SQLite Reader opened on worker):
        // expiry in admit_attempt must retire and dispose Reader on worker (0 caller drops, 1 worker drop).
        let caller_drops = Arc::new(AtomicUsize::new(0));
        let worker_drops = Arc::new(AtomicUsize::new(0));
        {
            let t = target.clone();
            let cd = caller_drops.clone();
            let wd = worker_drops.clone();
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
        let q_res = {
            let _limit = crate::ReadDeadline::enter(Instant::now() + Duration::from_millis(25));
            MatterStore::new(&home).query("scope", MatterQuery::open_matters())
        };
        assert!(matches!(q_res, Err(MatterStoreError::Busy)));
        POOLS.await_no_retiring();
        assert_eq!(POOLS.stats(), (0, 0, 0, 0));
        assert_eq!(caller_drops.load(Ordering::SeqCst), 0);
        assert_eq!(worker_drops.load(Ordering::SeqCst), 1);

        // Case 3 (Warm Phase::Active post-nested-lock expiry): MUST reject Busy WITHOUT
        // retiring the live Active pool or dropping its holder.
        *DROP_HOOK_FACTORY.lock().unwrap() = None;
        *AFTER_PROMOTE_SLOTS_CHECK_HOOK.lock().unwrap() = None;
        let held = DirectoryReader::open(&home).unwrap();
        let active_id = *POOLS.state.lock().unwrap().by_logical.get(&target).unwrap();
        assert!(matches!(
            POOLS
                .state
                .lock()
                .unwrap()
                .entries
                .get(&active_id)
                .unwrap()
                .phase,
            Phase::Active(_)
        ));
        *AFTER_PROMOTE_SLOTS_CHECK_HOOK.lock().unwrap() = Some(Arc::new(move |id, deadline| {
            if id == active_id {
                let left = deadline
                    .saturating_duration_since(Instant::now())
                    .min(Duration::from_millis(30));
                std::thread::sleep(left + Duration::from_millis(3));
            }
        }));
        let warm_err = {
            let _limit = crate::ReadDeadline::enter(Instant::now() + Duration::from_millis(25));
            DirectoryReader::open(&home).err()
        };
        assert!(warm_err.as_ref().is_some_and(|e| e.is_busy()));
        {
            let reg = POOLS.state.lock().unwrap();
            assert_eq!(reg.by_logical.get(&target).copied(), Some(active_id));
            assert!(matches!(
                reg.entries.get(&active_id).unwrap().phase,
                Phase::Active(_)
            ));
        }
        *AFTER_PROMOTE_SLOTS_CHECK_HOOK.lock().unwrap() = None;
        // Case 4 (Non-expired positive control): follow-up open reuses same Active pool cleanly.
        let held2 = DirectoryReader::open(&home).unwrap();
        assert_eq!(
            POOLS.state.lock().unwrap().by_logical.get(&target).copied(),
            Some(active_id)
        );
        drop(held2);
        drop(held);
        POOLS.await_no_retiring();
        assert_eq!(POOLS.stats(), (0, 0, 0, 0));
    }

    #[test]
    fn sce2b_reused_read_request_must_not_steal_live_pending_route_and_holder_lifecycle() {
        let _guard = POOLS_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let _hooks = MatterProofHookGuard;
        POOLS.await_no_retiring();
        const BOT: &str = "a9b31a2e-96eb-45cc-959f-c496ed78c292";
        let root = tempfile::tempdir().unwrap();

        // Part 1 (Core S-CE-2b — GENUINELY REACHABLE, ZERO artificial drop(RoPool::route)):
        // Missing DB -> ReadRequest(present=false) held -> legitimate pending route T2 pauses
        // before enter_attempt -> reused store1.query() returns -> T2's pending_routes MUST stay 1 ->
        // DB created -> T2 completes losslessly -> reused store1_clone rejects Unavailable.
        {
            *BEFORE_BEGIN_ATTEMPT_HOOK.lock().unwrap() = None;
            let home1 = root.path().join("sce2b_core");
            std::fs::create_dir_all(&home1).unwrap();
            let p1 = home1.join(crate::matter::MATTER_DATABASE);

            let mut store1 = MatterStore::new(&home1);
            store1.begin_read_request().unwrap();
            let store1_clone = store1.clone();
            let id1 = *POOLS.state.lock().unwrap().by_logical.get(&p1).unwrap();

            let (t2_in_tx, t2_in_rx) = mpsc::sync_channel::<()>(1);
            let (t2_go_tx, t2_go_rx) = mpsc::sync_channel::<()>(1);
            let calls = Arc::new(AtomicUsize::new(0));
            {
                let itx = Arc::new(Mutex::new(Some(t2_in_tx)));
                let grx = Arc::new(Mutex::new(Some(t2_go_rx)));
                let calls = calls.clone();
                *BEFORE_BEGIN_ATTEMPT_HOOK.lock().unwrap() = Some(Arc::new(move |seen| {
                    if seen == id1 && calls.fetch_add(1, Ordering::SeqCst) == 0 {
                        if let Some(tx) = itx.lock().unwrap().take() {
                            let _ = tx.send(());
                        }
                        if let Some(rx) = grx.lock().unwrap().take() {
                            let _ = rx.recv_timeout(Duration::from_secs(2));
                        }
                    }
                }));
            }

            let (
                pending_before_reused,
                reused_ok,
                pending_after_reused,
                t2_matches,
                after_create_unavailable,
            ) = std::thread::scope(|scope| {
                let h2 = home1.clone();
                let t2 = scope.spawn(move || {
                    let _limit =
                        crate::ReadDeadline::enter(Instant::now() + Duration::from_secs(2));
                    let reader = DirectoryReader::open(&h2)?;
                    let rows = reader.lookup(&[("scope", BOT)], false)?;
                    let got = rows[0]
                        .as_ref()
                        .ok()
                        .and_then(|v| v.as_ref())
                        .map(|v| v.0.clone());
                    Ok::<(DirectoryReader, Option<String>), Error>((reader, got))
                });
                t2_in_rx.recv_timeout(Duration::from_secs(2)).unwrap();
                let pend_before = POOLS
                    .state
                    .lock()
                    .unwrap()
                    .entries
                    .get(&id1)
                    .unwrap()
                    .pending_routes
                    .len();

                let reused = store1.query("scope", MatterQuery::open_matters());
                let pend_after = POOLS
                    .state
                    .lock()
                    .unwrap()
                    .entries
                    .get(&id1)
                    .unwrap()
                    .pending_routes
                    .len();

                let logical1 = seed_matter_root(&home1);
                t2_go_tx.send(()).unwrap();
                let t2_res = t2.join().unwrap();
                let after_create = store1_clone.query("scope", MatterQuery::open_matters());

                let t2_ok = match t2_res {
                    Ok((reader, got)) => {
                        let matched = got.as_deref() == Some(logical1.as_str());
                        drop(reader);
                        matched
                    }
                    Err(_) => false,
                };
                drop(store1);
                drop(store1_clone);
                (
                    pend_before,
                    reused.as_ref().is_ok_and(|v| v.is_none()),
                    pend_after,
                    t2_ok,
                    matches!(after_create, Err(MatterStoreError::Unavailable)),
                )
            });
            *BEFORE_BEGIN_ATTEMPT_HOOK.lock().unwrap() = None;
            POOLS.await_no_retiring();
            eprintln!(
                "SCE2B_OBS part=core pending_before_reused={pending_before_reused} pending_after_reused={pending_after_reused} reused_ok={reused_ok} t2_matches={t2_matches} after_create_unavailable={after_create_unavailable}"
            );
            assert_eq!(pending_before_reused, 1);
            assert!(
                reused_ok,
                "reused missing ReadRequest query must return Ok(None)"
            );
            assert!(
                t2_matches,
                "live pending sibling T2 must complete losslessly after DB creation"
            );
            assert!(
                after_create_unavailable,
                "reused missing ReadRequest clone must reject Unavailable once DB is created"
            );
            assert_eq!(
                pending_after_reused, 1,
                "S-CE-2b REPRODUCED: reused ReadRequest(present=false) stole live pending sibling T2's pending count ({pending_before_reused} -> {pending_after_reused})"
            );
        }

        // Part 2 (Reverse timing A + reused timeout/cancel + last-clone release while T2 pending):
        {
            *BEFORE_BEGIN_ATTEMPT_HOOK.lock().unwrap() = None;
            let home2 = root.path().join("sce2b_rev_timeout_last_clone");
            std::fs::create_dir_all(&home2).unwrap();
            let p2 = home2.join(crate::matter::MATTER_DATABASE);

            let mut store2 = MatterStore::new(&home2);
            store2.begin_read_request().unwrap();
            let store2_clone = store2.clone();
            let id2 = *POOLS.state.lock().unwrap().by_logical.get(&p2).unwrap();

            let (t2_in_tx, t2_in_rx) = mpsc::sync_channel::<()>(1);
            let (t2_go_tx, t2_go_rx) = mpsc::sync_channel::<()>(1);
            let calls = Arc::new(AtomicUsize::new(0));
            {
                let itx = Arc::new(Mutex::new(Some(t2_in_tx)));
                let grx = Arc::new(Mutex::new(Some(t2_go_rx)));
                let calls = calls.clone();
                *BEFORE_BEGIN_ATTEMPT_HOOK.lock().unwrap() = Some(Arc::new(move |seen| {
                    if seen == id2 {
                        let seq = calls.fetch_add(1, Ordering::SeqCst);
                        if seq == 0 {
                            if let Some(tx) = itx.lock().unwrap().take() {
                                let _ = tx.send(());
                            }
                            if let Some(rx) = grx.lock().unwrap().take() {
                                let _ = rx.recv_timeout(Duration::from_secs(2));
                            }
                        } else if seq == 1 {
                            std::thread::sleep(Duration::from_millis(25));
                        }
                    }
                }));
            }

            let (reused_busy, pending_after_timeout, retiring_after_last_clone, t2_ok) =
                std::thread::scope(|scope| {
                    let h2 = home2.clone();
                    let t2 = scope.spawn(move || {
                        let _limit =
                            crate::ReadDeadline::enter(Instant::now() + Duration::from_secs(2));
                        MatterStore::new(&h2)
                            .with_registration(|_, _| Some(BOT.to_owned()))
                            .require("scope", MatterQuery::registered_logical(BOT))
                    });
                    t2_in_rx.recv_timeout(Duration::from_secs(2)).unwrap();

                    let reused_timeout = {
                        let _limit =
                            crate::ReadDeadline::enter(Instant::now() + Duration::from_millis(20));
                        store2.query("scope", MatterQuery::open_matters())
                    };
                    let pend_after = POOLS
                        .state
                        .lock()
                        .unwrap()
                        .entries
                        .get(&id2)
                        .map_or(0, |e| e.pending_routes.len());
                    drop(store2);
                    drop(store2_clone);
                    let retiring = POOLS.is_retiring(id2);
                    let logical2 = seed_matter_root(&home2);
                    t2_go_tx.send(()).unwrap();
                    let t2_res = t2.join().unwrap();
                    (
                        matches!(reused_timeout, Err(MatterStoreError::Busy)),
                        pend_after,
                        retiring,
                        t2_res.as_deref().ok() == Some(logical2.as_str()),
                    )
                });
            *BEFORE_BEGIN_ATTEMPT_HOOK.lock().unwrap() = None;
            POOLS.await_no_retiring();
            eprintln!(
                "SCE2B_OBS part=reverse_reused_timeout_last_clone reused_busy={reused_busy} pending_after_timeout={pending_after_timeout} retiring_after_last_clone={retiring_after_last_clone} t2_ok={t2_ok}"
            );
            assert!(reused_busy);
            assert_eq!(pending_after_timeout, 1);
            assert!(!retiring_after_last_clone);
            assert!(t2_ok);

            // Standalone last-clone release without sibling: first clone keeps entry alive, last clone reaps cleanly.
            let home2_alone = root.path().join("sce2b_last_clone_alone");
            std::fs::create_dir_all(&home2_alone).unwrap();
            let p2_alone = home2_alone.join(crate::matter::MATTER_DATABASE);
            let mut s1 = MatterStore::new(&home2_alone);
            s1.begin_read_request().unwrap();
            let s2 = s1.clone();
            drop(s1);
            assert!(
                POOLS
                    .state
                    .lock()
                    .unwrap()
                    .by_logical
                    .contains_key(&p2_alone)
            );
            drop(s2);
            POOLS.await_no_retiring();
            assert!(
                !POOLS
                    .state
                    .lock()
                    .unwrap()
                    .by_logical
                    .contains_key(&p2_alone)
            );
        }

        // Part 3 (Reverse timing B: sibling T2 enters and times out Busy FIRST while ReadRequest
        // + clone remain alive -> ReadRequest stays intact until its last clone drops).
        {
            *BEFORE_BEGIN_ATTEMPT_HOOK.lock().unwrap() = None;
            let home3 = root.path().join("sce2b_rev_sibling_timeout");
            std::fs::create_dir_all(&home3).unwrap();
            let p3 = home3.join(crate::matter::MATTER_DATABASE);

            let mut store3 = MatterStore::new(&home3);
            store3.begin_read_request().unwrap();
            let store3_clone = store3.clone();
            let id3 = *POOLS.state.lock().unwrap().by_logical.get(&p3).unwrap();

            let calls = Arc::new(AtomicUsize::new(0));
            {
                let calls = calls.clone();
                *BEFORE_BEGIN_ATTEMPT_HOOK.lock().unwrap() = Some(Arc::new(move |seen| {
                    if seen == id3 && calls.fetch_add(1, Ordering::SeqCst) == 0 {
                        std::thread::sleep(Duration::from_millis(25));
                    }
                }));
            }
            let t2_res = {
                let _limit = crate::ReadDeadline::enter(Instant::now() + Duration::from_millis(20));
                MatterStore::new(&home3).query("scope", MatterQuery::open_matters())
            };
            *BEFORE_BEGIN_ATTEMPT_HOOK.lock().unwrap() = None;
            assert!(matches!(t2_res, Err(MatterStoreError::Busy)));
            assert!(!POOLS.is_retiring(id3));
            assert!(
                store3_clone
                    .query("scope", MatterQuery::open_matters())
                    .unwrap()
                    .is_none()
            );
            drop(store3);
            assert!(
                store3_clone
                    .query("scope", MatterQuery::open_matters())
                    .unwrap()
                    .is_none()
            );
            drop(store3_clone);
            POOLS.await_no_retiring();
            let lingering = POOLS.state.lock().unwrap().by_logical.contains_key(&p3);
            eprintln!("SCE2B_OBS part=reverse_sibling_timeout lingering={lingering}");
            assert!(!lingering);
        }

        // Part 2b (C15 real IN-POOL worker timeout after entering slots.execute + explicit
        // slot Request::cancel while long-lived ReadRequest / DirectoryReader holder is live).
        {
            *BEFORE_BEGIN_ATTEMPT_HOOK.lock().unwrap() = None;
            *AFTER_OPEN_HOOK.lock().unwrap() = None;
            let home2b = root.path().join("sce2b_in_pool_timeout_and_cancel");
            let l2b = seed_matter_root(&home2b);
            let p2b = home2b.join(crate::matter::MATTER_DATABASE);

            let mut store2b =
                MatterStore::new(&home2b).with_registration(|_, _| Some(BOT.to_owned()));
            store2b.begin_read_request().unwrap();
            let store2b_clone = store2b.clone();
            let id2b = *POOLS.state.lock().unwrap().by_logical.get(&p2b).unwrap();

            let (w_in_tx, w_in_rx) = mpsc::sync_channel::<()>(1);
            let (w_go_tx, w_go_rx) = mpsc::sync_channel::<()>(1);
            {
                let target = p2b.clone();
                let itx = Arc::new(Mutex::new(Some(w_in_tx)));
                let grx = Arc::new(Mutex::new(Some(w_go_rx)));
                *AFTER_OPEN_HOOK.lock().unwrap() = Some(Arc::new(move |p| {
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
            let worker_timeout_res = std::thread::scope(|scope| {
                let h = home2b.clone();
                let t = scope.spawn(move || {
                    let _limit =
                        crate::ReadDeadline::enter(Instant::now() + Duration::from_millis(20));
                    MatterStore::new(&h).query("scope", MatterQuery::open_matters())
                });
                // Deterministically wait until the worker thread actually entered with_reader().
                w_in_rx.recv_timeout(Duration::from_secs(2)).unwrap();
                let res = t.join().unwrap();
                w_go_tx.send(()).unwrap();
                res
            });
            *AFTER_OPEN_HOOK.lock().unwrap() = None;
            assert!(matches!(worker_timeout_res, Err(MatterStoreError::Busy)));
            assert!(!POOLS.is_retiring(id2b));
            assert_eq!(
                store2b_clone
                    .require("scope", MatterQuery::registered_logical(BOT))
                    .unwrap(),
                l2b
            );

            // Explicit slot Request::cancel while holder is live must not disturb holder ownership.
            let pool2b = POOLS
                .state
                .lock()
                .unwrap()
                .entries
                .get(&id2b)
                .unwrap()
                .pool
                .upgrade()
                .unwrap();
            pool2b.await_return();
            let d_cancel = Instant::now() + Duration::from_secs(2);
            let held_slots: Vec<_> = (0..RO_POOL_SIZE)
                .map(|_| pool2b.slots.request(d_cancel).unwrap().wait().unwrap())
                .collect();
            let queued = pool2b.slots.request(d_cancel).unwrap();
            std::thread::scope(|scope| {
                let t_wait = scope.spawn(|| queued.wait());
                queued.cancel();
                assert!(matches!(t_wait.join().unwrap(), Err(Failure::Cancelled)));
            });
            drop(queued);
            drop(held_slots);
            drop(pool2b);
            assert!(!POOLS.is_retiring(id2b));
            assert_eq!(
                store2b
                    .require("scope", MatterQuery::registered_logical(BOT))
                    .unwrap(),
                l2b
            );
            drop(store2b);
            drop(store2b_clone);
            POOLS.await_no_retiring();
            assert!(!POOLS.state.lock().unwrap().by_logical.contains_key(&p2b));
        }

        // Part 4 (Same-path generation replacement: Gen 1 ReadRequest dropped late AFTER Gen 2
        // activates at the exact same logical path MUST NOT harm Gen 2).
        #[cfg(unix)]
        {
            *BEFORE_BEGIN_ATTEMPT_HOOK.lock().unwrap() = None;
            let live = root.path().join("sce2b_same_path_live");
            let next = root.path().join("sce2b_same_path_next");
            std::fs::create_dir_all(&live).unwrap();
            let l2 = seed_matter_root(&next);
            let p_live = live.join(crate::matter::MATTER_DATABASE);

            let mut store_g1 = MatterStore::new(&live);
            store_g1.begin_read_request().unwrap();
            let gen1_id = *POOLS.state.lock().unwrap().by_logical.get(&p_live).unwrap();
            let l1 = seed_matter_root(&live);
            let reader_g1 = DirectoryReader::open(&live).unwrap();
            assert_eq!(
                reader_g1.lookup(&[("scope", BOT)], false).unwrap()[0]
                    .as_ref()
                    .unwrap()
                    .as_ref()
                    .unwrap()
                    .0,
                l1
            );

            std::fs::rename(&live, root.path().join("sce2b_same_path_old")).unwrap();
            std::fs::rename(&next, &live).unwrap();
            assert!(matches!(
                reader_g1.lookup(&[("scope", BOT)], false),
                Err(Error::Fenced)
            ));

            let mut store_g2 =
                MatterStore::new(&live).with_registration(|_, _| Some(BOT.to_owned()));
            store_g2.begin_read_request().unwrap();
            let gen2_id = *POOLS.state.lock().unwrap().by_logical.get(&p_live).unwrap();
            assert_ne!(gen2_id, gen1_id);
            let reader_g2 = DirectoryReader::open(&live).unwrap();

            // Late release of Gen 1 ReadRequest and Gen 1 DirectoryReader must leave Gen 2 intact.
            drop(store_g1);
            drop(reader_g1);
            POOLS.await_no_retiring();

            let cur_id = POOLS.state.lock().unwrap().by_logical.get(&p_live).copied();
            let g2_require = store_g2
                .require("scope", MatterQuery::registered_logical(BOT))
                .unwrap();
            let g2_lookup = reader_g2.lookup(&[("scope", BOT)], false).unwrap()[0]
                .as_ref()
                .unwrap()
                .as_ref()
                .unwrap()
                .0
                .clone();
            eprintln!(
                "SCE2B_OBS part=same_path_replacement gen1_id={gen1_id} gen2_id={gen2_id} cur_id={cur_id:?}"
            );
            assert_eq!(cur_id, Some(gen2_id));
            assert_eq!(g2_require, l2);
            assert_eq!(g2_lookup, l2);
            drop(store_g2);
            drop(reader_g2);
            POOLS.await_no_retiring();
        }

        // Part 4b (C15: late Gen 1 last-holder drop WHILE Gen 1 is STILL Phase::Retiring inside
        // POOLS.state.entries — blocked in Gen 1 Reader::drop — while Gen 2 is Active on same path).
        #[cfg(unix)]
        {
            *BEFORE_BEGIN_ATTEMPT_HOOK.lock().unwrap() = None;
            *DROP_HOOK_FACTORY.lock().unwrap() = None;
            let live = root.path().join("sce2b_retiring_live");
            let next = root.path().join("sce2b_retiring_next");
            std::fs::create_dir_all(&live).unwrap();
            let l2 = seed_matter_root(&next);
            let p_live = live.join(crate::matter::MATTER_DATABASE);

            let (g1_drop_in_tx, g1_drop_in_rx) = mpsc::sync_channel::<()>(1);
            let (g1_drop_go_tx, g1_drop_go_rx) = mpsc::sync_channel::<()>(1);
            {
                let target = p_live.clone();
                let itx = Arc::new(Mutex::new(Some(g1_drop_in_tx)));
                let grx = Arc::new(Mutex::new(Some(g1_drop_go_rx)));
                *DROP_HOOK_FACTORY.lock().unwrap() = Some(Box::new(move |p| {
                    if p == target {
                        let tx = itx.lock().unwrap().take()?;
                        let rx = grx.lock().unwrap().take()?;
                        Some(Box::new(move || {
                            let _ = tx.send(());
                            let _ = rx.recv_timeout(Duration::from_secs(3));
                        }))
                    } else {
                        None
                    }
                }));
            }

            let mut store_g1 = MatterStore::new(&live);
            store_g1.begin_read_request().unwrap();
            let gen1_id = *POOLS.state.lock().unwrap().by_logical.get(&p_live).unwrap();
            let l1 = seed_matter_root(&live);
            let reader_g1 = DirectoryReader::open(&live).unwrap();
            assert_eq!(
                reader_g1.lookup(&[("scope", BOT)], false).unwrap()[0]
                    .as_ref()
                    .unwrap()
                    .as_ref()
                    .unwrap()
                    .0,
                l1
            );

            // Replace directory on same logical path -> Gen 1 lookup fences, retires Gen 1, and
            // closes Gen 1's slots so Gen 1's worker pauses inside Reader::drop (keeping Gen 1
            // Phase::Retiring inside POOLS.state.entries).
            std::fs::rename(&live, root.path().join("sce2b_retiring_old")).unwrap();
            std::fs::rename(&next, &live).unwrap();
            assert!(matches!(
                reader_g1.lookup(&[("scope", BOT)], false),
                Err(Error::Fenced)
            ));
            g1_drop_in_rx.recv_timeout(Duration::from_secs(2)).unwrap();
            *DROP_HOOK_FACTORY.lock().unwrap() = None;

            // Activate Gen 2 on the exact same logical path while Gen 1 is STILL Retiring in entries.
            let mut store_g2 =
                MatterStore::new(&live).with_registration(|_, _| Some(BOT.to_owned()));
            store_g2.begin_read_request().unwrap();
            let gen2_id = *POOLS.state.lock().unwrap().by_logical.get(&p_live).unwrap();
            assert_ne!(gen2_id, gen1_id);
            let reader_g2 = DirectoryReader::open(&live).unwrap();
            {
                let reg = POOLS.state.lock().unwrap();
                assert!(matches!(
                    reg.entries.get(&gen1_id).unwrap().phase,
                    Phase::Retiring(Some(_))
                ));
                assert_eq!(reg.by_logical.get(&p_live).copied(), Some(gen2_id));
            }

            // Drop Gen 1's last holders WHILE Gen 1 is STILL Phase::Retiring in POOLS.state.entries.
            drop(store_g1);
            drop(reader_g1);
            {
                let reg = POOLS.state.lock().unwrap();
                let g1_entry = reg
                    .entries
                    .get(&gen1_id)
                    .expect("Gen 1 still Retiring until Reader::drop finishes");
                assert!(matches!(g1_entry.phase, Phase::Retiring(Some(_))));
                assert!(g1_entry.long_lived_holders.is_empty());
                assert_eq!(reg.by_logical.get(&p_live).copied(), Some(gen2_id));
                assert!(matches!(
                    reg.entries.get(&gen2_id).unwrap().phase,
                    Phase::Active(_)
                ));
            }
            assert_eq!(
                store_g2
                    .require("scope", MatterQuery::registered_logical(BOT))
                    .unwrap(),
                l2
            );
            assert_eq!(
                reader_g2.lookup(&[("scope", BOT)], false).unwrap()[0]
                    .as_ref()
                    .unwrap()
                    .as_ref()
                    .unwrap()
                    .0,
                l2
            );

            // Release Gen 1 Reader::drop -> Gen 1 reaps cleanly while Gen 2 stays Active and valid.
            g1_drop_go_tx.send(()).unwrap();
            POOLS.await_no_retiring();
            {
                let reg = POOLS.state.lock().unwrap();
                assert!(!reg.entries.contains_key(&gen1_id));
                assert_eq!(reg.by_logical.get(&p_live).copied(), Some(gen2_id));
            }
            assert_eq!(
                store_g2
                    .require("scope", MatterQuery::registered_logical(BOT))
                    .unwrap(),
                l2
            );
            drop(store_g2);
            drop(reader_g2);
            POOLS.await_no_retiring();
            assert_eq!(POOLS.stats(), (0, 0, 0, 0));
        }
    }

    #[test]
    fn r5_f08_matter_enter_attempt_and_holder_post_lock_deadlines_and_warm_vs_cold_expiry() {
        let _guard = POOLS_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let _hooks = MatterProofHookGuard;
        POOLS.await_no_retiring();
        const BOT: &str = "a9b31a2e-96eb-45cc-959f-c496ed78c292";
        let root = tempfile::tempdir().unwrap();
        let home = root.path().join("r5_f08_matter_home");
        let logical = seed_matter_root(&home);
        let target = home.join(crate::matter::MATTER_DATABASE);

        // Part A: Cold Reserving expiry before POOLS.state lock in enter_attempt must drop
        // pending_routes, insert zero active_callers, and retire & reap cleanly.
        *BEFORE_BEGIN_ATTEMPT_HOOK.lock().unwrap() = Some(Arc::new(|_| {
            std::thread::sleep(Duration::from_millis(25));
        }));
        let cold_err = {
            let _limit = crate::ReadDeadline::enter(Instant::now() + Duration::from_millis(15));
            DirectoryReader::open(&home).err()
        };
        assert!(cold_err.as_ref().is_some_and(|e| e.is_busy()));
        POOLS.await_no_retiring();
        assert_eq!(POOLS.stats(), (0, 0, 0, 0));

        // Part B: Warm Active expiry in enter_attempt, enter_from_holder, and begin_worker must
        // reject Busy without inserting active_callers/active_workers and keep Active intact.
        *BEFORE_BEGIN_ATTEMPT_HOOK.lock().unwrap() = None;
        let reader = DirectoryReader::open(&home).unwrap();
        let active_id = *POOLS.state.lock().unwrap().by_logical.get(&target).unwrap();

        // B1: enter_attempt on warm Active
        *BEFORE_BEGIN_ATTEMPT_HOOK.lock().unwrap() = Some(Arc::new(move |id| {
            if id == active_id {
                std::thread::sleep(Duration::from_millis(25));
            }
        }));
        let b1 = {
            let _limit = crate::ReadDeadline::enter(Instant::now() + Duration::from_millis(15));
            DirectoryReader::open(&home).err()
        };
        assert!(b1.as_ref().is_some_and(|e| e.is_busy()));
        // B2: enter_from_holder on warm Active
        let b2 = {
            let _limit = crate::ReadDeadline::enter(Instant::now() + Duration::from_millis(15));
            reader.lookup(&[("scope", BOT)], false)
        };
        assert!(b2.err().as_ref().is_some_and(|e| e.is_busy()));
        *BEFORE_BEGIN_ATTEMPT_HOOK.lock().unwrap() = None;

        // B3: begin_worker on warm Active
        *BEFORE_BEGIN_WORKER_LOCK_HOOK.lock().unwrap() = Some(Arc::new(move |id, deadline| {
            if id == active_id {
                let left = deadline
                    .saturating_duration_since(Instant::now())
                    .min(Duration::from_millis(30));
                std::thread::sleep(left + Duration::from_millis(3));
            }
        }));
        let b3 = {
            let _limit = crate::ReadDeadline::enter(Instant::now() + Duration::from_millis(15));
            reader.lookup(&[("scope", BOT)], false)
        };
        assert!(b3.err().as_ref().is_some_and(|e| e.is_busy()));
        *BEFORE_BEGIN_WORKER_LOCK_HOOK.lock().unwrap() = None;

        // Part C: Warm Active expiry across nested pool.slots.check() in RoPool::route_until
        // must preserve the healthy Active entry with zero pending_routes mutation.
        *AFTER_ROUTE_SLOTS_CHECK_HOOK.lock().unwrap() = Some(Arc::new(move |id, deadline| {
            if id == active_id {
                let left = deadline
                    .saturating_duration_since(Instant::now())
                    .min(Duration::from_millis(30));
                std::thread::sleep(left + Duration::from_millis(3));
            }
        }));
        let c1 = {
            let _limit = crate::ReadDeadline::enter(Instant::now() + Duration::from_millis(15));
            DirectoryReader::open(&home).err()
        };
        assert!(c1.as_ref().is_some_and(|e| e.is_busy()));
        *AFTER_ROUTE_SLOTS_CHECK_HOOK.lock().unwrap() = None;

        {
            let reg = POOLS.state.lock().unwrap();
            let entry = reg.entries.get(&active_id).unwrap();
            assert!(matches!(entry.phase, Phase::Active(_)));
            assert!(entry.pending_routes.is_empty());
            assert!(entry.active_callers.is_empty());
            assert!(entry.active_workers.is_empty());
        }
        assert_eq!(
            reader.lookup(&[("scope", BOT)], false).unwrap()[0]
                .as_ref()
                .unwrap()
                .as_ref()
                .unwrap()
                .0,
            logical
        );
        drop(reader);
        POOLS.await_no_retiring();
        assert_eq!(POOLS.stats(), (0, 0, 0, 0));

        // Part D: TokenSet overflow shrink control.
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

    fn check_matter_readers_production_invariants(src: &str) -> Result<(), String> {
        let prod = extract_production_code(src);
        for forbidden in [
            "strong_count",
            "pending_enters",
            "in_flight_workers",
            "admitted_holder",
            "saturating_sub",
            "self.source.get().copied()",
            "cfg!(test)",
            "pub struct ",
            "pub enum ",
        ] {
            if prod.contains(forbidden) {
                return Err(format!(
                    "readers.rs production code must not contain {forbidden}"
                ));
            }
        }
        for required in [
            "fn enter_attempt(",
            "fn enter_from_holder(",
            "fn begin_worker(",
            "fn verify_registered_hot(",
            "fn verify_writer_source(",
            "self.overflow.shrink_to_fit()",
            "pub(in crate::matter) struct RoPool",
            "pub(in crate::matter) struct HeldPool",
        ] {
            if !prod.contains(required) {
                return Err(format!(
                    "readers.rs production code missing required invariant: {required}"
                ));
            }
        }
        for private_type in [
            "struct RouteToken",
            "struct CallerToken",
            "struct WorkerToken",
            "struct HolderHandle",
            "struct PoolEntry",
            "struct RoPoolRegistryState",
            "struct RoPoolRegistry",
        ] {
            if has_pub_visibility_before(&prod, private_type)? {
                return Err(format!(
                    "linear/internal type `{private_type}` must remain module-private"
                ));
            }
        }
        Ok(())
    }

    #[test]
    fn r4_matter_token_structural_constraints() {
        // Compile-time negative (!Clone, !Copy) and positive (Clone/Send) ownership checks.
        trait AmbiguousIfImpl<A> {
            fn check() {}
        }
        impl<T: ?Sized> AmbiguousIfImpl<()> for T {}
        impl<T: ?Sized + Clone> AmbiguousIfImpl<u8> for T {}
        impl<T: ?Sized + Copy> AmbiguousIfImpl<u16> for T {}
        fn assert_send<T: Send>() {}
        fn assert_clone_send<T: Clone + Send>() {}

        // Linear/non-cloneable route & attempt tokens, loan handle, directory reader, and receipt:
        <RoutedPool as AmbiguousIfImpl<_>>::check();
        <RouteToken as AmbiguousIfImpl<_>>::check();
        <CallerToken as AmbiguousIfImpl<_>>::check();
        <WorkerToken as AmbiguousIfImpl<_>>::check();
        <HolderHandle as AmbiguousIfImpl<_>>::check();
        <Loan<'static> as AmbiguousIfImpl<_>>::check();
        <DirectoryReader as AmbiguousIfImpl<_>>::check();
        <crate::matter::ReadReceipt as AmbiguousIfImpl<_>>::check();
        // Positive controls: HeldPool (shared holder ref) & MatterStore (owns ReadRequest) are Clone+Send.
        <HeldPool as AmbiguousIfImpl<u8>>::check();
        assert_clone_send::<HeldPool>();
        assert_clone_send::<MatterStore>();
        assert_send::<RoutedPool>();
        assert_send::<RouteToken>();
        assert_send::<CallerToken>();
        assert_send::<WorkerToken>();
        assert_send::<HolderHandle>();
        assert_send::<DirectoryReader>();
        assert_send::<crate::matter::ReadReceipt>();

        // Production-source regression gate via full Rust lexer (LF + CRLF, no split truncation).
        let src = include_str!("readers.rs");
        let crlf = src.replace('\n', "\r\n");
        let prod_lf = extract_production_code(src);
        let prod_crlf = extract_production_code(&crlf);
        assert_eq!(prod_lf, prod_crlf);
        check_matter_readers_production_invariants(src).unwrap();
        check_matter_readers_production_invariants(&crlf).unwrap();

        // Pre-test #[cfg(test)] / #[cfg(all(test, unix))], nested comments, and raw strings must
        // be stripped cleanly without false positives.
        let clean_prefix = r##"
#[cfg(test)]
fn pre_test_only() { let _ = strong_count(); let _ = pending_enters; }
#[cfg(all(test, unix))]
mod pre_unix_test { fn f() { let _ = self.source.get().copied(); } }
/* outer /* nested in_flight_workers admitted_holder */ still comment */
// line strong_count saturating_sub
fn r5_comment_string_control() { let _ = "strong_count cfg!(test)"; let _ = r#"pub struct CallerToken"#; }
"##;
        check_matter_readers_production_invariants(&format!("{clean_prefix}\n{src}")).unwrap();

        // Reverse-injection negative samples MUST all fail loudly.
        assert!(
            check_matter_readers_production_invariants(&format!(
                "{src}\nfn r5_post_test_prod() {{ let _ = strong_count(); }}"
            ))
            .is_err()
        );
        assert!(
            check_matter_readers_production_invariants(&format!(
                "#[cfg(not(test))]\nfn r5_not_test_prod() {{ let _ = pending_enters; }}\n{src}"
            ))
            .is_err()
        );
        let comment_only_positive = src.replace(
            "self.overflow.shrink_to_fit()",
            "/* self.overflow.shrink_to_fit() */ let _ = \"self.overflow.shrink_to_fit()\"",
        );
        assert!(check_matter_readers_production_invariants(&comment_only_positive).is_err());
        let leaked_vis = src.replace("struct CallerToken {", "pub(crate) struct CallerToken {");
        assert!(check_matter_readers_production_invariants(&leaked_vis).is_err());
    }

    #[test]
    fn r5_f02_ic3a_bind_until_and_verify_source_cold_hot_reap_replace_reopen_matrix() {
        let _guard = POOLS_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let _hooks = MatterProofHookGuard;
        POOLS.await_no_retiring();
        const BOT: &str = "a9b31a2e-96eb-45cc-959f-c496ed78c292";
        let root = tempfile::tempdir().unwrap();
        let home = root.path().join("f02_ic3a_live");
        let _ = seed_matter_root(&home);
        let db_path = home.join(crate::matter::MATTER_DATABASE);

        // 1. Still-valid control + IC3a (manual close with 0 workers -> synchronous reap while
        //    HeldPool stays alive -> verify_source/verify MUST reject Shutdown, never Ok).
        let held0 = RoPool::existing(&home).unwrap();
        assert_eq!(held0.verify_source(), Ok(()));
        assert_eq!(held0.verify(), Ok(()));
        assert_eq!(POOLS.stats(), (1, 1, 1, 0));
        held0.close();
        assert_eq!(POOLS.stats(), (0, 0, 0, 0));
        assert_eq!(
            held0.verify_source().unwrap_err().kind,
            ActorErrorKind::Shutdown
        );
        assert_eq!(held0.verify().unwrap_err().kind, ActorErrorKind::Shutdown);

        // 2. New pool on same path while reaped old ref `held0` is still alive: old ref remains
        //    rejected Shutdown and MUST NOT disturb the new active pool.
        let held_new = RoPool::existing(&home).unwrap();
        assert_ne!(held_new.id, held0.id);
        assert_eq!(
            held0.verify_source().unwrap_err().kind,
            ActorErrorKind::Shutdown
        );
        assert_eq!(held_new.verify_source(), Ok(()));
        assert_eq!(
            POOLS
                .state
                .lock()
                .unwrap()
                .by_logical
                .get(&db_path)
                .copied(),
            Some(held_new.id)
        );
        drop(held0);
        drop(held_new);
        POOLS.await_no_retiring();

        // 3. Closed un-reaped (Phase::Retiring still in entries) -> then post-reap old ref after
        //    last-worker exit: BOTH MUST reject Shutdown.
        let (drop_in_tx, drop_in_rx) = mpsc::sync_channel::<()>(1);
        let (drop_go_tx, drop_go_rx) = mpsc::sync_channel::<()>(1);
        {
            let target = db_path.clone();
            let itx = Arc::new(Mutex::new(Some(drop_in_tx)));
            let grx = Arc::new(Mutex::new(Some(drop_go_rx)));
            *DROP_HOOK_FACTORY.lock().unwrap() = Some(Box::new(move |p| {
                if p == target {
                    let tx = itx.lock().unwrap().take()?;
                    let rx = grx.lock().unwrap().take()?;
                    Some(Box::new(move || {
                        let _ = tx.send(());
                        let _ = rx.recv_timeout(Duration::from_secs(3));
                    }))
                } else {
                    None
                }
            }));
        }
        let reader1 = DirectoryReader::open(&home).unwrap();
        let _ = reader1.lookup(&[("scope", BOT)], false).unwrap();
        let held1 = RoPool::existing(&home).unwrap();
        held1.close();
        drop_in_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert!(POOLS.is_retiring(held1.id));
        assert_eq!(
            held1.verify_source().unwrap_err().kind,
            ActorErrorKind::Shutdown
        );
        drop_go_tx.send(()).unwrap();
        POOLS.await_no_retiring();
        assert!(!POOLS.state.lock().unwrap().entries.contains_key(&held1.id));
        assert_eq!(
            held1.verify_source().unwrap_err().kind,
            ActorErrorKind::Shutdown
        );
        drop(held1);
        drop(reader1);
        *DROP_HOOK_FACTORY.lock().unwrap() = None;
        POOLS.await_no_retiring();

        // 4. Cold pool (self.source unset): closed/reaped rejects Shutdown without binding;
        //    live cold pool on missing file rejects Fenced (matter_source_changed).
        let d = Instant::now() + Duration::from_secs(2);
        let routed_cold = RoPool::route_until(&home, d).unwrap();
        assert!(!routed_cold.pool.bound());
        routed_cold.pool.close();
        assert_eq!(POOLS.stats(), (0, 0, 0, 0));
        assert_eq!(
            routed_cold.pool.verify_source().unwrap_err().kind,
            ActorErrorKind::Shutdown
        );
        assert!(!routed_cold.pool.bound());
        drop(routed_cold);
        POOLS.await_no_retiring();

        let empty_home = root.path().join("f02_cold_missing_file");
        std::fs::create_dir_all(&empty_home).unwrap();
        let routed_missing = RoPool::route_until(&empty_home, d).unwrap();
        assert_eq!(
            routed_missing.pool.verify_source().unwrap_err().kind,
            ActorErrorKind::Fenced
        );
        drop(routed_missing);
        POOLS.await_no_retiring();

        // 5. Worker-unwind closed slots while entry stays Phase::Active (held Slot blocks reap):
        //    hot bind_until MUST catch slots.check() == Closed and reject Shutdown.
        let held_unwind = RoPool::existing(&home).unwrap();
        let held_slot = held_unwind.slots.request(d).unwrap().wait().unwrap();
        held_unwind.slots.close();
        assert!(matches!(
            POOLS
                .state
                .lock()
                .unwrap()
                .entries
                .get(&held_unwind.id)
                .unwrap()
                .phase,
            Phase::Active(_)
        ));
        assert_eq!(
            held_unwind.verify_source().unwrap_err().kind,
            ActorErrorKind::Shutdown
        );
        drop(held_slot);
        drop(held_unwind);
        POOLS.await_no_retiring();

        // 6. Same-name file replacement on Unix: live pool fences (Fenced) on first check, then
        //    new pool activates cleanly on same path while old pool stays Shutdown.
        #[cfg(unix)]
        {
            let next = root.path().join("f02_ic3a_next");
            let _ = seed_matter_root(&next);
            let held_old = RoPool::existing(&home).unwrap();
            assert_eq!(held_old.verify_source(), Ok(()));
            std::fs::rename(&home, root.path().join("f02_ic3a_old")).unwrap();
            std::fs::rename(&next, &home).unwrap();
            assert_eq!(
                held_old.verify_source().unwrap_err().kind,
                ActorErrorKind::Fenced
            );
            assert_eq!(
                held_old.verify_source().unwrap_err().kind,
                ActorErrorKind::Shutdown
            );
            let held_gen2 = RoPool::existing(&home).unwrap();
            assert_ne!(held_gen2.id, held_old.id);
            assert_eq!(held_gen2.verify_source(), Ok(()));
            assert_eq!(
                held_old.verify_source().unwrap_err().kind,
                ActorErrorKind::Shutdown
            );
            assert_eq!(held_gen2.verify_source(), Ok(()));
            drop(held_old);
            drop(held_gen2);
            POOLS.await_no_retiring();
        }
        assert_eq!(POOLS.stats(), (0, 0, 0, 0));
    }
}

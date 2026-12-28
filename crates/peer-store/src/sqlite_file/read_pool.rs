//! A slot covers opening, an outstanding loan and disposal. Only a successful
//! caller may return its reader for reuse. Readers live exclusively in the
//! worker-owned backend so calling threads never drop SQLite handles.
use std::{
    cell::RefCell,
    collections::VecDeque,
    sync::{
        Arc, Condvar, Mutex, MutexGuard,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Failure {
    Closed,
    Busy,
    Cancelled,
}

// Used both when work finishes and when its recipient can actually adopt it.
// A wakeup is not a reservation for success at the earlier instant.
pub(crate) fn remaining(until: Instant, now: Instant) -> Option<Duration> {
    until.checked_duration_since(now).filter(|d| !d.is_zero())
}

type Job = Box<dyn FnOnce() + Send>;
type ShrinkFn<T> = fn(&T);
type ReapCallback = Box<dyn FnOnce() + Send>;

static NEXT_POOL_ID: AtomicU64 = AtomicU64::new(1);

// Track active pool ancestry on worker threads to reject same-pool or cyclic
// cross-pool nested waits immediately while allowing acyclic cross-pool reads.
#[derive(Clone, Default)]
struct Ancestors {
    inline: [u64; 4],
    inline_len: usize,
    overflow: Vec<u64>,
}

impl Ancestors {
    fn contains(&self, id: u64) -> bool {
        self.inline[..self.inline_len].contains(&id) || self.overflow.contains(&id)
    }

    fn push(&mut self, id: u64) {
        if self.inline_len < self.inline.len() {
            self.inline[self.inline_len] = id;
            self.inline_len += 1;
        } else {
            self.overflow.push(id);
        }
    }
}

thread_local! {
    static ACTIVE_POOLS: RefCell<Ancestors> = const {
        RefCell::new(Ancestors {
            inline: [0; 4],
            inline_len: 0,
            overflow: Vec::new(),
        })
    };
}

fn current_ancestors() -> Ancestors {
    ACTIVE_POOLS.with(|a| a.borrow().clone())
}

fn is_nested(pool_id: u64) -> bool {
    ACTIVE_POOLS.with(|a| a.borrow().contains(pool_id))
}

struct NestGuard {
    previous: Ancestors,
}

impl NestGuard {
    fn enter(mut ancestors: Ancestors, pool_id: u64) -> Self {
        ancestors.push(pool_id);
        let previous = ACTIVE_POOLS.with(|a| std::mem::replace(&mut *a.borrow_mut(), ancestors));
        Self { previous }
    }
}

impl Drop for NestGuard {
    fn drop(&mut self) {
        ACTIVE_POOLS.with(|a| {
            *a.borrow_mut() = std::mem::take(&mut self.previous);
        });
    }
}

pub(crate) struct Pool<T: Send + 'static> {
    inner: Arc<PoolInner<T>>,
}

struct PoolInner<T: Send + 'static> {
    id: u64,
    capacity: usize,
    shrink: Option<ShrinkFn<T>>,
    state: Mutex<State<T>>,
    ready: Condvar,
    work_ready: Condvar,
}

struct State<T> {
    idle: VecDeque<T>,
    jobs: VecDeque<Job>,
    // Includes openings, queued jobs, active loans, and active shrinks.
    occupied: usize,
    // Readers currently being dropped outside the mutex on worker threads.
    disposing: usize,
    closed: bool,
    shrink_remaining: usize,
    fg_waiters: VecDeque<(usize, Instant)>,
    bg_waiters: VecDeque<(usize, Instant)>,
    next: usize,
    // Confirmed live worker threads currently owning a WorkerGuard.
    workers: usize,
    // In-flight thread spawn reservations between `ensure_worker` admission
    // and either `WorkerGuard` handoff or failed-spawn rollback.
    spawning: usize,
    on_reaped: Option<ReapCallback>,
}

pub(crate) struct Request<'a, T: Send + 'static> {
    pool: &'a Arc<Pool<T>>,
    ticket: usize,
    background: bool,
    deadline: Instant,
}

/// Pure-integer calling-thread reservation; never holds or drops `T`.
struct Permit<T: Send + 'static> {
    inner: Arc<PoolInner<T>>,
    consumed: bool,
}

/// Worker-side execution slot owning the physical reader `T`.
pub(crate) struct Slot<T: Send + 'static> {
    inner: Arc<PoolInner<T>>,
    pub(crate) reader: Option<T>,
    returned: bool,
}

fn prune_expired<T>(s: &mut State<T>, now: Instant) -> bool {
    let before = s.fg_waiters.len() + s.bg_waiters.len();
    s.fg_waiters.retain(|&(_, d)| remaining(d, now).is_some());
    s.bg_waiters.retain(|&(_, d)| remaining(d, now).is_some());
    s.fg_waiters.len() + s.bg_waiters.len() != before
}

fn remove_ticket<T>(s: &mut State<T>, background: bool, ticket: usize) -> bool {
    let queue = if background {
        &mut s.bg_waiters
    } else {
        &mut s.fg_waiters
    };
    if let Some(pos) = queue.iter().position(|entry| entry.0 == ticket) {
        queue.remove(pos);
        true
    } else {
        false
    }
}

fn take_reap_if_ready<T>(s: &mut State<T>) -> Option<ReapCallback> {
    if s.closed
        && s.idle.is_empty()
        && s.jobs.is_empty()
        && s.occupied == 0
        && s.disposing == 0
        && s.workers == 0
        && s.spawning == 0
    {
        s.on_reaped.take()
    } else {
        None
    }
}

impl<T: Send + 'static> PoolInner<T> {
    fn lock(&self) -> MutexGuard<'_, State<T>> {
        self.state.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn check(&self) -> Result<(), Failure> {
        if self.lock().closed {
            Err(Failure::Closed)
        } else {
            Ok(())
        }
    }

    fn drain_jobs_outside_lock(&self) {
        loop {
            enum DrainJob {
                Job(Job),
                Done(Option<ReapCallback>),
            }
            let item = {
                let mut s = self.lock();
                if let Some(job) = s.jobs.pop_front() {
                    DrainJob::Job(job)
                } else {
                    DrainJob::Done(take_reap_if_ready(&mut s))
                }
            };
            match item {
                DrainJob::Job(job) => {
                    // Drop unexecuted jobs (releasing captured `Permit`s and worker
                    // tokens) strictly outside the lock; jobs never hold `T`.
                    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
                        drop(job);
                    }));
                }
                DrainJob::Done(reap) => {
                    if let Some(cb) = reap {
                        cb();
                    }
                    break;
                }
            }
        }
    }

    fn begin_close(&self) {
        let (drain_jobs, reap, notify) = {
            let mut s = self.lock();
            let notify = if !s.closed {
                s.closed = true;
                s.shrink_remaining = 0;
                true
            } else {
                false
            };
            let no_executors = s.workers == 0 && s.spawning == 0;
            // Every reader in `idle` is owned by the live worker set; live
            // workers never exit while leaving `idle` non-empty, so calling
            // threads never drop `T` synchronously.
            debug_assert!(!no_executors || s.idle.is_empty());
            if no_executors && !s.jobs.is_empty() {
                (true, None, notify)
            } else {
                (false, take_reap_if_ready(&mut s), notify)
            }
        };
        if notify {
            self.ready.notify_all();
            self.work_ready.notify_all();
        }
        if drain_jobs {
            self.drain_jobs_outside_lock();
        } else if let Some(cb) = reap {
            cb();
        }
    }

    fn settle_failed_spawn(&self) {
        let (drain_jobs, notify_ready, notify_work, reap_now) = {
            let mut s = self.lock();
            debug_assert!(s.spawning > 0);
            s.spawning -= 1;
            if s.workers > 0 {
                // At least one confirmed live worker remains; never close a
                // healthy pool because a supplemental spawn failed.
                let wake_work = !s.jobs.is_empty() || (s.closed && !s.idle.is_empty());
                (false, false, wake_work, None)
            } else if s.spawning > 0 {
                // Another spawn reservation is still in flight; defer terminal
                // cleanup and reap until it settles.
                (false, false, false, None)
            } else {
                // Zero live workers and zero remaining spawn reservations.
                // Live workers never exit while leaving `s.idle` non-empty.
                debug_assert!(s.idle.is_empty());
                if !s.jobs.is_empty() {
                    let closed_now = if !s.closed {
                        s.closed = true;
                        s.shrink_remaining = 0;
                        true
                    } else {
                        false
                    };
                    (true, closed_now, closed_now, None)
                } else {
                    (false, false, false, take_reap_if_ready(&mut s))
                }
            }
        };
        if notify_ready {
            self.ready.notify_all();
        }
        if notify_work {
            self.work_ready.notify_all();
        }
        if drain_jobs {
            self.drain_jobs_outside_lock();
        } else if let Some(cb) = reap_now {
            cb();
        }
    }
}

/// Linear non-cloneable thread-spawn reservation. Must settle exactly once:
/// either handed off into `WorkerGuard` on the newly spawned worker thread,
/// or rolled back via `Drop` on spawn failure / unwind.
#[must_use]
struct SpawnReservation<T: Send + 'static> {
    inner: Arc<PoolInner<T>>,
    armed: bool,
}

impl<T: Send + 'static> SpawnReservation<T> {
    fn into_worker_guard(mut self) -> WorkerGuard<T> {
        self.armed = false;
        let inner = self.inner.clone();
        {
            let mut s = inner.lock();
            debug_assert!(s.spawning > 0);
            s.spawning -= 1;
            s.workers += 1;
        }
        WorkerGuard { inner }
    }
}

impl<T: Send + 'static> Drop for SpawnReservation<T> {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        self.armed = false;
        self.inner.settle_failed_spawn();
    }
}

struct DisposeGuard<'a, T: Send + 'static> {
    inner: &'a PoolInner<T>,
    trigger_reap: bool,
}

impl<T: Send + 'static> Drop for DisposeGuard<'_, T> {
    fn drop(&mut self) {
        let reap = {
            let mut s = self.inner.lock();
            s.disposing -= 1;
            if self.trigger_reap {
                take_reap_if_ready(&mut s)
            } else {
                None
            }
        };
        self.inner.ready.notify_all();
        if let Some(cb) = reap {
            cb();
        }
    }
}

struct WorkerGuard<T: Send + 'static> {
    inner: Arc<PoolInner<T>>,
}

impl<T: Send + 'static> Drop for WorkerGuard<T> {
    fn drop(&mut self) {
        let (is_last_drainer, notify_ready, notify_work) = {
            let mut s = self.inner.lock();
            if s.workers > 1 {
                // Decrement immediately under the same lock so concurrent worker
                // unwinds cannot both observe `workers > 1` and skip final drain.
                s.workers -= 1;
                let wake_work = !s.jobs.is_empty() || (s.closed && !s.idle.is_empty());
                (false, false, wake_work)
            } else {
                // Single-lock verdict: close the pool before releasing the lock
                // so no new job can enqueue after the last worker begins draining.
                let closed_now = if !s.closed {
                    s.closed = true;
                    s.shrink_remaining = 0;
                    true
                } else {
                    false
                };
                (true, closed_now, closed_now)
            }
        };
        if notify_ready {
            self.inner.ready.notify_all();
        }
        if notify_work {
            self.inner.work_ready.notify_all();
        }
        if !is_last_drainer {
            return;
        }
        #[cfg(test)]
        {
            let hook = WORKER_GUARD_AFTER_CLOSE_HOOK
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .take();
            if let Some(f) = hook {
                f();
            }
        }
        loop {
            enum DrainItem<T> {
                Job(Job),
                Idle(T),
                Done(Option<ReapCallback>),
            }
            let item = {
                let mut s = self.inner.lock();
                if let Some(job) = s.jobs.pop_front() {
                    DrainItem::Job(job)
                } else if let Some(reader) = s.idle.pop_front() {
                    s.disposing += 1;
                    DrainItem::Idle(reader)
                } else {
                    s.workers -= 1;
                    DrainItem::Done(take_reap_if_ready(&mut s))
                }
            };
            match item {
                DrainItem::Job(job) => {
                    // Drop unexecuted jobs (releasing captured `Permit`s and worker
                    // tokens) strictly outside the lock without running on a closed pool.
                    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
                        drop(job);
                    }));
                }
                DrainItem::Idle(reader) => {
                    let _dispose = DisposeGuard {
                        inner: &self.inner,
                        trigger_reap: false,
                    };
                    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
                        drop(reader);
                    }));
                }
                DrainItem::Done(reap) => {
                    if let Some(cb) = reap {
                        cb();
                    }
                    break;
                }
            }
        }
    }
}

impl<T: Send + 'static> Drop for Pool<T> {
    fn drop(&mut self) {
        self.inner.begin_close();
    }
}

impl<T: Send + 'static> Pool<T> {
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn new(capacity: usize) -> Arc<Self> {
        Self::with_hooks(capacity, None, None)
    }

    pub(crate) fn with_hooks(
        capacity: usize,
        shrink: Option<ShrinkFn<T>>,
        on_reaped: Option<ReapCallback>,
    ) -> Arc<Self> {
        Arc::new(Self {
            inner: Arc::new(PoolInner {
                id: NEXT_POOL_ID.fetch_add(1, Ordering::Relaxed),
                capacity,
                shrink,
                state: Mutex::new(State {
                    idle: VecDeque::with_capacity(capacity),
                    jobs: VecDeque::with_capacity(capacity),
                    occupied: 0,
                    disposing: 0,
                    closed: false,
                    shrink_remaining: 0,
                    fg_waiters: VecDeque::with_capacity(2 * capacity),
                    bg_waiters: VecDeque::with_capacity(2 * capacity),
                    next: 0,
                    workers: 0,
                    spawning: 0,
                    on_reaped,
                }),
                ready: Condvar::new(),
                work_ready: Condvar::new(),
            }),
        })
    }

    pub(crate) fn request(self: &Arc<Self>, deadline: Instant) -> Result<Request<'_, T>, Failure> {
        if is_nested(self.inner.id) {
            return Err(Failure::Busy);
        }
        let entered = Instant::now();
        let wait_limit = deadline.min(entered + Duration::from_millis(50));
        if remaining(wait_limit, entered).is_none() {
            return Err(Failure::Busy);
        }
        #[cfg(test)]
        {
            let hook = BEFORE_REQUEST_LOCK_HOOK
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .take();
            if let Some(f) = hook {
                f();
            }
        }
        let (result, pruned) = {
            let mut s = self.inner.lock();
            if s.closed {
                (Err(Failure::Closed), false)
            } else {
                let now = Instant::now();
                let pruned = prune_expired(&mut s, now);
                if remaining(wait_limit, now).is_none()
                    || s.fg_waiters.len() + s.bg_waiters.len() >= 2 * self.inner.capacity
                {
                    (Err(Failure::Busy), pruned)
                } else {
                    let background = crate::ReadDeadline::is_background();
                    let active = s.occupied + s.disposing;
                    if background && (active + 1 >= self.inner.capacity || !s.fg_waiters.is_empty())
                    {
                        (Err(Failure::Busy), pruned)
                    } else {
                        let ticket = s.next;
                        s.next = s.next.wrapping_add(1);
                        // Same priority class is strictly FIFO by arrival order; deadline only
                        // trims wait time and drops expired entries.
                        if background {
                            s.bg_waiters.push_back((ticket, wait_limit));
                        } else {
                            s.fg_waiters.push_back((ticket, wait_limit));
                        }
                        (
                            Ok(Request {
                                pool: self,
                                ticket,
                                deadline: wait_limit,
                                background,
                            }),
                            pruned,
                        )
                    }
                }
            }
        };
        if pruned {
            self.inner.ready.notify_all();
        }
        result
    }

    pub(crate) fn check(&self) -> Result<(), Failure> {
        self.inner.check()
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn is_idle(&self) -> bool {
        let s = self.inner.lock();
        !s.closed
            && s.occupied == 0
            && s.disposing == 0
            && s.spawning == 0
            && s.jobs.is_empty()
            && s.fg_waiters.is_empty()
            && s.bg_waiters.is_empty()
    }

    pub(crate) fn close(&self) {
        self.inner.begin_close();
    }

    /// Ask the pool's own worker thread to shrink idle SQLite page caches
    /// without borrowing or dropping readers on the calling thread.
    pub(crate) fn request_shrink(&self) {
        let notify = {
            let mut s = self.inner.lock();
            if !s.closed
                && !s.idle.is_empty()
                && s.workers > 0
                && s.occupied + s.disposing < self.inner.capacity
                && s.fg_waiters.is_empty()
            {
                s.shrink_remaining = s.idle.len();
                true
            } else {
                false
            }
        };
        if notify {
            self.inner.work_ready.notify_one();
        }
    }

    fn ensure_worker(&self) -> Result<(), Failure> {
        let reservation = {
            let mut state = self.inner.lock();
            if state.closed {
                return Err(Failure::Closed);
            }
            if state.workers >= state.occupied
                || state.workers + state.spawning >= self.inner.capacity
            {
                return Ok(());
            }
            state.spawning += 1;
            SpawnReservation {
                inner: self.inner.clone(),
                armed: true,
            }
        };
        #[cfg(test)]
        {
            let hook = BEFORE_WORKER_SPAWN_HOOK
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone();
            if let Some(f) = hook
                && f(self.inner.id).is_err()
            {
                drop(reservation);
                return Err(Failure::Busy);
            }
        }
        let inner = self.inner.clone();
        let spawn = std::thread::Builder::new()
            .name("peer-sqlite-reader".into())
            .spawn(move || {
                #[cfg(test)]
                {
                    let hook = AFTER_WORKER_SPAWN_BEFORE_HANDOFF_HOOK
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .clone();
                    if let Some(f) = hook {
                        f(inner.id);
                    }
                }
                let _guard = reservation.into_worker_guard();
                loop {
                    enum Action<T> {
                        Run(Job),
                        DropJob(Job),
                        Dispose(T),
                        Shrink(T),
                        Exit,
                    }
                    let action = {
                        let mut s = inner.lock();
                        loop {
                            if s.closed {
                                if let Some(job) = s.jobs.pop_front() {
                                    break Action::DropJob(job);
                                }
                                if let Some(reader) = s.idle.pop_front() {
                                    s.disposing += 1;
                                    break Action::Dispose(reader);
                                }
                                break Action::Exit;
                            }
                            if let Some(job) = s.jobs.pop_front() {
                                break Action::Run(job);
                            }
                            if s.shrink_remaining > 0 {
                                if s.occupied + s.disposing < inner.capacity
                                    && s.fg_waiters.is_empty()
                                    && let Some(reader) = s.idle.pop_front()
                                {
                                    s.shrink_remaining -= 1;
                                    s.occupied += 1;
                                    break Action::Shrink(reader);
                                }
                                s.shrink_remaining = 0;
                            }
                            s = inner.work_ready.wait(s).unwrap_or_else(|e| e.into_inner());
                        }
                    };
                    match action {
                        Action::Run(job) => job(),
                        Action::DropJob(job) => {
                            let _ =
                                std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
                                    drop(job);
                                }));
                        }
                        Action::Dispose(reader) => {
                            let _dispose = DisposeGuard {
                                inner: &inner,
                                trigger_reap: true,
                            };
                            drop(reader);
                        }
                        Action::Shrink(reader) => {
                            if let Some(shrink) = inner.shrink {
                                let _ =
                                    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                                        shrink(&reader)
                                    }));
                            }
                            let (dispose, notify_ready) = {
                                let mut s = inner.lock();
                                if s.closed {
                                    s.occupied -= 1;
                                    s.disposing += 1;
                                    (Some(reader), false)
                                } else {
                                    s.idle.push_back(reader);
                                    s.occupied -= 1;
                                    (None, true)
                                }
                            };
                            if notify_ready {
                                inner.ready.notify_all();
                            }
                            if let Some(reader) = dispose {
                                let _dispose = DisposeGuard {
                                    inner: &inner,
                                    trigger_reap: true,
                                };
                                drop(reader);
                            }
                        }
                        Action::Exit => break,
                    }
                }
            });
        if spawn.is_err() {
            // `Builder::spawn` drops the closure on error, settling
            // `reservation` via `SpawnReservation::drop` exactly once.
            return Err(Failure::Busy);
        }
        Ok(())
    }

    fn try_enqueue(&self, deadline: Instant, job: Job) -> Result<(), Failure> {
        #[cfg(test)]
        if FAIL_NEXT_ENQUEUE.with(|flag| flag.replace(false)) {
            return Err(Failure::Busy);
        }
        let outcome: Result<(), (Failure, Job)> = {
            let mut s = self.inner.lock();
            if s.closed {
                Err((Failure::Closed, job))
            } else if remaining(deadline, Instant::now()).is_none()
                || s.jobs.len() >= self.inner.capacity
            {
                Err((Failure::Busy, job))
            } else {
                s.jobs.push_back(job);
                Ok(())
            }
        };
        match outcome {
            Ok(()) => {
                self.inner.work_ready.notify_one();
                Ok(())
            }
            Err((err, job)) => {
                drop(job);
                Err(err)
            }
        }
    }

    pub(crate) fn execute<R: Send + 'static>(
        self: &Arc<Self>,
        deadline: Instant,
        wait_until: Instant,
        run: impl FnOnce(&mut Slot<T>) -> R + Send + 'static,
    ) -> Result<R, Failure> {
        #[cfg(test)]
        trace("deadline", deadline);
        let ancestors = current_ancestors();
        if ancestors.contains(self.inner.id) {
            return Err(Failure::Busy);
        }
        if remaining(deadline, Instant::now()).is_none() {
            #[cfg(test)]
            trace("decision", Instant::now());
            return Err(Failure::Busy);
        }
        let permit = self.request(wait_until.min(deadline))?.wait_permit()?;
        if remaining(deadline, Instant::now()).is_none() {
            #[cfg(test)]
            trace("decision", Instant::now());
            return Err(Failure::Busy);
        }
        self.ensure_worker()?;
        if remaining(deadline, Instant::now()).is_none() {
            #[cfg(test)]
            trace("decision", Instant::now());
            return Err(Failure::Busy);
        }
        let result = Arc::new(Mutex::new(None));
        let reply = result.clone();
        let inner = self.inner.clone();
        let pool_id = inner.id;
        self.try_enqueue(
            deadline,
            Box::new(move || {
                let _nest = NestGuard::enter(ancestors, pool_id);
                if remaining(deadline, Instant::now()).is_none() || inner.check().is_err() {
                    drop(run);
                    drop(permit);
                    return;
                }
                let mut slot = permit.into_slot();
                let mut value = Some(std::panic::catch_unwind(std::panic::AssertUnwindSafe(
                    || run(&mut slot),
                )));
                #[cfg(test)]
                {
                    let hook = BEFORE_DELIVER_HOOK
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .take();
                    if let Some(f) = hook {
                        f();
                    }
                }
                // Deliver the reply BEFORE dropping an unrecycled slot so slow
                // connection disposal on error/replacement paths never blocks the caller
                // while still keeping `occupied` / `disposing` accounted until drop ends.
                let delivered = {
                    let state = inner.lock();
                    if !state.closed && remaining(deadline, Instant::now()).is_some() {
                        *reply.lock().unwrap_or_else(|e| e.into_inner()) = value.take();
                        true
                    } else {
                        false
                    }
                };
                if delivered {
                    inner.ready.notify_all();
                }
                drop(value);
                drop(slot);
            }),
        )?;
        let mut state = self.inner.lock();
        loop {
            if state.closed {
                return Err(Failure::Closed);
            }
            #[cfg(test)]
            if result.lock().unwrap_or_else(|e| e.into_inner()).is_some() {
                let hook = BEFORE_ADOPT_HOOK
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .take();
                if let Some(f) = hook {
                    drop(state);
                    f();
                    state = self.inner.lock();
                    if state.closed {
                        return Err(Failure::Closed);
                    }
                }
            }
            let Some(left) = remaining(deadline, Instant::now()) else {
                #[cfg(test)]
                trace("decision", Instant::now());
                return Err(Failure::Busy);
            };
            if let Some(answer) = result.lock().unwrap_or_else(|e| e.into_inner()).take() {
                drop(state);
                return Ok(answer.unwrap_or_else(|p| std::panic::resume_unwind(p)));
            }
            #[cfg(test)]
            trace("wait", Instant::now());
            state = self
                .inner
                .ready
                .wait_timeout(state, left)
                .unwrap_or_else(|e| e.into_inner())
                .0;
            #[cfg(test)]
            trace("wake", Instant::now());
        }
    }

    #[cfg(test)]
    pub(crate) fn await_return(&self) {
        let (state, _) = self
            .inner
            .ready
            .wait_timeout_while(self.inner.lock(), Duration::from_secs(2), |s| {
                s.occupied != 0 || s.disposing != 0
            })
            .unwrap();
        assert_eq!(state.occupied, 0);
        assert_eq!(state.disposing, 0);
    }

    #[cfg(test)]
    pub(crate) fn occupied(&self) -> usize {
        let s = self.inner.lock();
        s.occupied + s.disposing
    }

    #[cfg(test)]
    pub(crate) fn counts(&self) -> (usize, usize, usize, usize) {
        let s = self.inner.lock();
        (s.idle.len(), s.occupied, s.disposing, s.workers)
    }

    #[cfg(test)]
    pub(crate) fn spawning(&self) -> usize {
        self.inner.lock().spawning
    }
}

impl<'a, T: Send + 'static> Request<'a, T> {
    fn wait_permit(&self) -> Result<Permit<T>, Failure> {
        let mut s = self.pool.inner.lock();
        loop {
            if s.closed {
                return Err(Failure::Closed);
            }
            let now = Instant::now();
            if prune_expired(&mut s, now) {
                drop(s);
                self.pool.inner.ready.notify_all();
                s = self.pool.inner.lock();
                continue;
            }
            let Some(left) = remaining(self.deadline, now) else {
                remove_ticket(&mut s, self.background, self.ticket);
                drop(s);
                self.pool.inner.ready.notify_all();
                return Err(Failure::Busy);
            };
            let active = s.occupied + s.disposing;
            if self.background {
                if active + 1 >= self.pool.inner.capacity {
                    remove_ticket(&mut s, true, self.ticket);
                    drop(s);
                    self.pool.inner.ready.notify_all();
                    return Err(Failure::Busy);
                }
                if s.fg_waiters.is_empty()
                    && s.bg_waiters.front().map(|entry| entry.0) == Some(self.ticket)
                {
                    s.bg_waiters.pop_front();
                    s.occupied += 1;
                    drop(s);
                    self.pool.inner.ready.notify_all();
                    return Ok(Permit {
                        inner: self.pool.inner.clone(),
                        consumed: false,
                    });
                }
                if !s.bg_waiters.iter().any(|entry| entry.0 == self.ticket) {
                    return Err(Failure::Cancelled);
                }
            } else {
                if s.fg_waiters.front().map(|entry| entry.0) == Some(self.ticket)
                    && active < self.pool.inner.capacity
                {
                    s.fg_waiters.pop_front();
                    s.occupied += 1;
                    drop(s);
                    self.pool.inner.ready.notify_all();
                    return Ok(Permit {
                        inner: self.pool.inner.clone(),
                        consumed: false,
                    });
                }
                if !s.fg_waiters.iter().any(|entry| entry.0 == self.ticket) {
                    return Err(Failure::Cancelled);
                }
            }
            s = self
                .pool
                .inner
                .ready
                .wait_timeout(s, left)
                .unwrap_or_else(|p| p.into_inner())
                .0;
        }
    }

    #[cfg(test)]
    pub(crate) fn wait(&self) -> Result<Slot<T>, Failure> {
        self.wait_permit().map(Permit::into_slot)
    }

    pub(crate) fn cancel(&self) {
        let removed = {
            let mut s = self.pool.inner.lock();
            remove_ticket(&mut s, self.background, self.ticket)
        };
        if removed {
            self.pool.inner.ready.notify_all();
        }
    }
}

impl<T: Send + 'static> Drop for Request<'_, T> {
    fn drop(&mut self) {
        self.cancel();
    }
}

impl<T: Send + 'static> Permit<T> {
    fn into_slot(mut self) -> Slot<T> {
        self.consumed = true;
        let reader = self.inner.lock().idle.pop_front();
        Slot {
            inner: self.inner.clone(),
            reader,
            returned: false,
        }
    }
}

impl<T: Send + 'static> Drop for Permit<T> {
    fn drop(&mut self) {
        if self.consumed {
            return;
        }
        let reap = {
            let mut s = self.inner.lock();
            s.occupied -= 1;
            take_reap_if_ready(&mut s)
        };
        self.inner.ready.notify_all();
        if let Some(cb) = reap {
            cb();
        }
    }
}

impl<T: Send + 'static> Slot<T> {
    // Linearization point for successful delivery relative to close.
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn recycle(&mut self) -> Result<(), Failure> {
        self.recycle_until(None)
    }

    pub(crate) fn recycle_until(&mut self, deadline: Option<Instant>) -> Result<(), Failure> {
        if self.returned {
            return Ok(());
        }
        if deadline.is_some_and(|d| remaining(d, Instant::now()).is_none()) {
            return Err(Failure::Busy);
        }
        let returned_now = {
            let mut s = self.inner.lock();
            if s.closed {
                return Err(Failure::Closed);
            }
            if deadline.is_some_and(|d| remaining(d, Instant::now()).is_none()) {
                return Err(Failure::Busy);
            }
            if let Some(reader) = self.reader.take() {
                s.idle.push_back(reader);
                s.occupied -= 1;
                self.returned = true;
                true
            } else {
                false
            }
        };
        if returned_now {
            self.inner.ready.notify_all();
        }
        Ok(())
    }
}

impl<T: Send + 'static> Drop for Slot<T> {
    fn drop(&mut self) {
        if self.returned {
            return;
        }
        if let Some(reader) = self.reader.take() {
            {
                let mut s = self.inner.lock();
                s.occupied -= 1;
                s.disposing += 1;
            }
            let _dispose = DisposeGuard {
                inner: &self.inner,
                trigger_reap: true,
            };
            drop(reader);
        } else {
            let reap = {
                let mut s = self.inner.lock();
                s.occupied -= 1;
                take_reap_if_ready(&mut s)
            };
            self.inner.ready.notify_all();
            if let Some(cb) = reap {
                cb();
            }
        }
    }
}

#[cfg(test)]
pub(crate) static BEFORE_DELIVER_HOOK: Mutex<Option<Box<dyn FnOnce() + Send>>> = Mutex::new(None);

#[cfg(test)]
pub(crate) static BEFORE_ADOPT_HOOK: Mutex<Option<Box<dyn FnOnce() + Send>>> = Mutex::new(None);

#[cfg(test)]
static WORKER_GUARD_AFTER_CLOSE_HOOK: Mutex<Option<Box<dyn FnOnce() + Send>>> = Mutex::new(None);

#[cfg(test)]
static BEFORE_REQUEST_LOCK_HOOK: Mutex<Option<Box<dyn FnOnce() + Send>>> = Mutex::new(None);

#[cfg(test)]
type SpawnHook = Arc<dyn Fn(u64) -> Result<(), ()> + Send + Sync>;

#[cfg(test)]
static BEFORE_WORKER_SPAWN_HOOK: Mutex<Option<SpawnHook>> = Mutex::new(None);

#[cfg(test)]
type PostSpawnHook = Arc<dyn Fn(u64) + Send + Sync>;

#[cfg(test)]
static AFTER_WORKER_SPAWN_BEFORE_HANDOFF_HOOK: Mutex<Option<PostSpawnHook>> = Mutex::new(None);

#[cfg(test)]
thread_local! {
    pub(crate) static TRACE: RefCell<Vec<(&'static str, Instant)>> = const { RefCell::new(Vec::new()) };
    static FAIL_NEXT_ENQUEUE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

#[cfg(test)]
pub(crate) fn fail_next_enqueue_for_test() {
    FAIL_NEXT_ENQUEUE.with(|flag| flag.set(true));
}

#[cfg(test)]
fn trace(label: &'static str, at: Instant) {
    TRACE.with(|v| v.borrow_mut().push((label, at)));
}

#[cfg(test)]
pub(crate) use tests::{extract_production_code, has_pub_visibility_before};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reply_requires_time_at_completion_and_again_at_adoption() {
        let d = Instant::now() + Duration::from_secs(1);
        let tick = Duration::from_nanos(1);
        for (finish, adopt, success) in [
            (d - tick, d - tick, true),
            (d - tick, d, false),
            (d - tick, d + tick, false),
            (d, d, false),
            (d + tick, d + tick, false),
        ] {
            let ready = remaining(d, finish).is_some();
            let accepted = ready && remaining(d, adopt).is_some();
            assert_eq!(accepted, success);
        }
    }

    #[test]
    fn foreground_keeps_one_slot_and_same_priority_is_strictly_fifo() {
        let pool = Pool::<usize>::new(3);
        let d = Instant::now() + Duration::from_secs(1);
        let _held = {
            let _background = crate::ReadDeadline::background(d);
            // Nested enter must inherit background classification and only shorten deadline.
            let _child = crate::ReadDeadline::enter(d + Duration::from_secs(5));
            assert!(crate::ReadDeadline::is_background());
            let slots = [
                pool.request(d).unwrap().wait().unwrap(),
                pool.request(d).unwrap().wait().unwrap(),
            ];
            // Foreground reservation: background cannot take the last slot.
            assert!(matches!(pool.request(d), Err(Failure::Busy)));
            slots
        };
        assert!(!crate::ReadDeadline::is_background());
        // Same-priority foreground waiters are strictly FIFO: shorter deadline
        // does not jump ahead of an earlier arrival.
        let long = pool.request(d).unwrap();
        let short = pool
            .request(Instant::now() + Duration::from_millis(20))
            .unwrap();
        // While `long` is still at the head, `short` must not overtake it and expires.
        assert!(matches!(short.wait(), Err(Failure::Busy)));
        // `long` remains at the head and obtains the reserved foreground slot.
        let third = long.wait().unwrap();
        drop(third);
    }

    #[test]
    fn same_priority_fifo_prevents_starvation_advances_on_cancel_and_preempts_background() {
        use std::sync::mpsc;

        // 1. Continuous short-deadline arrivals never starve an earlier long waiter.
        let pool = Pool::<usize>::new(2);
        let d_long = Instant::now() + Duration::from_secs(1);
        let s1 = pool.request(d_long).unwrap().wait().unwrap();
        let s2 = pool.request(d_long).unwrap().wait().unwrap();
        let long = pool.request(d_long).unwrap();
        let order = Arc::new(Mutex::new(Vec::<&'static str>::new()));
        std::thread::scope(|scope| {
            let order_long = order.clone();
            let t_long = scope.spawn(move || {
                let slot = long.wait().unwrap();
                order_long.lock().unwrap().push("long");
                slot
            });
            // Keep sending shorter-deadline foreground requests behind `long`.
            for _ in 0..3 {
                let short = pool
                    .request(Instant::now() + Duration::from_millis(5))
                    .unwrap();
                assert!(matches!(short.wait(), Err(Failure::Busy)));
            }
            let trailing_short = pool
                .request(Instant::now() + Duration::from_millis(40))
                .unwrap();
            let order_short = order.clone();
            let t_short = scope.spawn(move || {
                let res = trailing_short.wait();
                if res.is_ok() {
                    order_short.lock().unwrap().push("trailing_short");
                }
                res
            });
            std::thread::sleep(Duration::from_millis(4));
            drop(s1);
            let long_slot = t_long.join().unwrap();
            drop(long_slot);
            assert!(t_short.join().unwrap().is_ok());
        });
        assert_eq!(*order.lock().unwrap(), vec!["long", "trailing_short"]);
        drop(s2);

        // 2. Cancelling or expiring head immediately advances the next FIFO waiter.
        let held1 = pool.request(d_long).unwrap().wait().unwrap();
        let held2 = pool.request(d_long).unwrap().wait().unwrap();
        let head = pool.request(d_long).unwrap();
        let second = pool.request(d_long).unwrap();
        head.cancel();
        let (tx, rx) = mpsc::sync_channel(1);
        std::thread::scope(|scope| {
            scope.spawn(move || {
                let slot = second.wait().unwrap();
                tx.send(()).unwrap();
                drop(slot);
            });
            drop(held1);
            rx.recv_timeout(Duration::from_secs(1)).unwrap();
        });
        drop(held2);

        // 3. Foreground preempts queued background; background-to-background is FIFO
        //    and never borrows the reserved foreground slot.
        let pool3 = Pool::<usize>::new(3);
        let d3 = Instant::now() + Duration::from_secs(1);
        let bg_a = {
            let _bg = crate::ReadDeadline::background(d3);
            pool3.request(d3).unwrap()
        };
        let bg_b = {
            let _bg = crate::ReadDeadline::background(d3);
            pool3.request(d3).unwrap()
        };
        let fg = pool3.request(d3).unwrap();
        // Foreground is admitted ahead of queued background waiters.
        let fg_slot = fg.wait().unwrap();
        // With 1 slot occupied by fg and capacity 3, bg_a can take slot 2 (occupied=2 < 3),
        // leaving slot 3 reserved for foreground; bg_b must then get Busy.
        let bg_a_slot = bg_a.wait().unwrap();
        assert!(matches!(bg_b.wait(), Err(Failure::Busy)));
        drop(bg_a_slot);
        drop(fg_slot);
    }

    #[test]
    fn zero_and_expired_deadlines_reject_without_spawning_or_mutating_queue() {
        let pool = Pool::<usize>::new(3);
        let now = Instant::now();
        for dead in [now, now - Duration::from_millis(1)] {
            assert!(matches!(pool.request(dead), Err(Failure::Busy)));
            assert!(matches!(
                pool.execute(dead, dead, |_| 1usize),
                Err(Failure::Busy)
            ));
            assert_eq!(pool.counts(), (0, 0, 0, 0));
            let s = pool.inner.lock();
            assert!(s.fg_waiters.is_empty() && s.bg_waiters.is_empty());
        }
    }

    #[test]
    fn close_try_enqueue_last_ref_and_shrink_never_drop_readers_on_caller_thread() {
        use std::sync::{
            atomic::{AtomicBool, AtomicUsize},
            mpsc,
        };

        struct Tracked {
            caller: std::thread::ThreadId,
            caller_drops: Arc<AtomicUsize>,
            worker_drops: Arc<AtomicUsize>,
            drop_entered: Option<mpsc::SyncSender<()>>,
            drop_gate: Option<mpsc::Receiver<()>>,
        }

        impl Drop for Tracked {
            fn drop(&mut self) {
                if std::thread::current().id() == self.caller {
                    self.caller_drops.fetch_add(1, Ordering::SeqCst);
                } else {
                    self.worker_drops.fetch_add(1, Ordering::SeqCst);
                }
                if let Some(entered) = self.drop_entered.take() {
                    let _ = entered.send(());
                }
                if let Some(gate) = self.drop_gate.take() {
                    let _ = gate.recv_timeout(Duration::from_secs(3));
                }
            }
        }

        let caller = std::thread::current().id();
        let caller_drops = Arc::new(AtomicUsize::new(0));
        let worker_drops = Arc::new(AtomicUsize::new(0));

        // (a) try_enqueue failure on warmed pool keeps idle reader in backend; 0 caller drops.
        // (b) close() with slow Drop barrier returns immediately; Drop & on_reaped run on worker.
        let reaped = Arc::new(AtomicBool::new(false));
        let (reap_tx, reap_rx) = mpsc::sync_channel(1);
        let reaped_cb = reaped.clone();
        let shrink_tid = Arc::new(Mutex::new(None));
        let (entered_tx, entered_rx) = mpsc::sync_channel(1);
        let (gate_tx, gate_rx) = mpsc::sync_channel(1);

        let pool = Pool::<Tracked>::with_hooks(
            2,
            None,
            Some(Box::new(move || {
                reaped_cb.store(true, Ordering::SeqCst);
                let _ = reap_tx.send(());
            })),
        );
        let d = Instant::now() + Duration::from_secs(2);
        let cd = caller_drops.clone();
        let wd = worker_drops.clone();
        pool.execute(d, d, move |slot| {
            slot.reader = Some(Tracked {
                caller,
                caller_drops: cd,
                worker_drops: wd,
                drop_entered: Some(entered_tx),
                drop_gate: Some(gate_rx),
            });
            slot.recycle().unwrap();
        })
        .unwrap();
        assert_eq!(pool.counts().0, 1);

        fail_next_enqueue_for_test();
        let err = pool.execute(d, d, |_| 1usize).unwrap_err();
        assert_eq!(err, Failure::Busy);
        assert_eq!(caller_drops.load(Ordering::SeqCst), 0);
        assert_eq!(worker_drops.load(Ordering::SeqCst), 0);
        assert_eq!(pool.occupied(), 0);
        assert_eq!(pool.counts().0, 1);

        let t0 = Instant::now();
        pool.close();
        assert!(t0.elapsed() < Duration::from_millis(20));
        entered_rx.recv_timeout(Duration::from_secs(1)).unwrap();
        assert!(!reaped.load(Ordering::SeqCst));
        assert!(pool.occupied() >= 1);
        gate_tx.send(()).unwrap();
        reap_rx.recv_timeout(Duration::from_secs(1)).unwrap();
        assert!(reaped.load(Ordering::SeqCst));
        assert_eq!(caller_drops.load(Ordering::SeqCst), 0);
        assert_eq!(worker_drops.load(Ordering::SeqCst), 1);

        // (c) Dropping the last Arc<Pool<T>> with a blocked reader Drop never blocks caller.
        let (e2_tx, e2_rx) = mpsc::sync_channel(1);
        let (g2_tx, g2_rx) = mpsc::sync_channel(1);
        let (r2_tx, r2_rx) = mpsc::sync_channel(1);
        let pool2 = Pool::<Tracked>::with_hooks(
            2,
            None,
            Some(Box::new(move || {
                let _ = r2_tx.send(());
            })),
        );
        let cd2 = caller_drops.clone();
        let wd2 = worker_drops.clone();
        let d2 = Instant::now() + Duration::from_secs(2);
        pool2
            .execute(d2, d2, move |slot| {
                slot.reader = Some(Tracked {
                    caller,
                    caller_drops: cd2,
                    worker_drops: wd2,
                    drop_entered: Some(e2_tx),
                    drop_gate: Some(g2_rx),
                });
                slot.recycle().unwrap();
            })
            .unwrap();
        let t_drop = Instant::now();
        drop(pool2);
        assert!(t_drop.elapsed() < Duration::from_millis(20));
        e2_rx.recv_timeout(Duration::from_secs(1)).unwrap();
        assert!(r2_rx.try_recv().is_err());
        g2_tx.send(()).unwrap();
        r2_rx.recv_timeout(Duration::from_secs(1)).unwrap();
        assert_eq!(caller_drops.load(Ordering::SeqCst), 0);
        assert_eq!(worker_drops.load(Ordering::SeqCst), 2);

        // (d) request_shrink executes on worker thread, never on caller thread.
        struct ShrinkProbe {
            out: Arc<Mutex<Option<std::thread::ThreadId>>>,
            done: mpsc::SyncSender<()>,
        }
        let (s_tx, s_rx) = mpsc::sync_channel(1);
        let pool3 = Pool::<ShrinkProbe>::with_hooks(
            2,
            Some(|p: &ShrinkProbe| {
                *p.out.lock().unwrap() = Some(std::thread::current().id());
                let _ = p.done.send(());
            }),
            None,
        );
        let st = shrink_tid.clone();
        let d3 = Instant::now() + Duration::from_secs(2);
        pool3
            .execute(d3, d3, move |slot| {
                slot.reader = Some(ShrinkProbe {
                    out: st,
                    done: s_tx,
                });
                slot.recycle().unwrap();
            })
            .unwrap();
        pool3.request_shrink();
        s_rx.recv_timeout(Duration::from_secs(1)).unwrap();
        assert_ne!(shrink_tid.lock().unwrap().unwrap(), caller);
    }

    #[test]
    fn same_pool_and_cyclic_cross_pool_nesting_fail_fast_while_acyclic_succeeds() {
        let a = Pool::<usize>::new(2);
        let b = Pool::<usize>::new(2);
        let d = Instant::now() + Duration::from_secs(2);

        // Direct self-nesting A -> A fails fast with Busy.
        let a_inner = a.clone();
        let t0 = Instant::now();
        let res = a
            .execute(d, d, move |_| a_inner.execute(d, d, |_| 1usize))
            .unwrap();
        assert_eq!(res, Err(Failure::Busy));
        assert!(t0.elapsed() < Duration::from_millis(50));

        // Acyclic cross-pool A -> B succeeds.
        let b_inner = b.clone();
        let ok = a
            .execute(d, d, move |_| b_inner.execute(d, d, |_| 42usize))
            .unwrap();
        assert_eq!(ok, Ok(42));

        // Cyclic cross-pool A -> B -> A fails fast with Busy.
        let a_back = a.clone();
        let b_mid = b.clone();
        let t1 = Instant::now();
        let cyc = a
            .execute(d, d, move |_| {
                b_mid.execute(d, d, move |_| a_back.execute(d, d, |_| 99usize))
            })
            .unwrap();
        assert_eq!(cyc, Ok(Err(Failure::Busy)));
        assert!(t1.elapsed() < Duration::from_millis(50));
    }

    #[test]
    fn cross_root_healthy_pool_advances_while_siblings_are_saturated_or_retiring() {
        use std::sync::mpsc;

        struct BlockingDrop(mpsc::SyncSender<()>, mpsc::Receiver<()>);
        impl Drop for BlockingDrop {
            fn drop(&mut self) {
                let _ = self.0.send(());
                let _ = self.1.recv_timeout(Duration::from_secs(3));
            }
        }

        let saturated = Pool::<usize>::new(2);
        let healthy = Pool::<usize>::new(2);
        let d = Instant::now() + Duration::from_secs(2);
        let _h1 = saturated.request(d).unwrap().wait().unwrap();
        let _h2 = saturated.request(d).unwrap().wait().unwrap();

        let (e_tx, e_rx) = mpsc::sync_channel(1);
        let (g_tx, g_rx) = mpsc::sync_channel(1);
        let retiring = Pool::<BlockingDrop>::new(2);
        retiring
            .execute(d, d, move |slot| {
                slot.reader = Some(BlockingDrop(e_tx, g_rx));
                slot.recycle().unwrap();
            })
            .unwrap();
        retiring.close();
        e_rx.recv_timeout(Duration::from_secs(1)).unwrap();

        // Healthy sibling completes rapidly while saturated is full and retiring is blocked in Drop.
        let t0 = Instant::now();
        let val = healthy
            .execute(d, d, |slot| {
                slot.reader = Some(7);
                slot.recycle().unwrap();
                7usize
            })
            .unwrap();
        assert_eq!(val, 7);
        assert!(t0.elapsed() < Duration::from_millis(50));
        g_tx.send(()).unwrap();
    }

    #[test]
    fn capacity_includes_opening_and_every_exit_returns_its_permit() {
        for n in 2..=4 {
            let pool = Pool::<usize>::new(n);
            let request = || pool.request(Instant::now() + Duration::from_secs(5));
            let mut held: Vec<_> = (0..n).map(|_| request().unwrap().wait().unwrap()).collect();
            let mut queued: Vec<_> = (0..2 * n).map(|_| request().unwrap()).collect();
            assert!(matches!(request(), Err(Failure::Busy)));
            let cancelled = queued.remove(0);
            std::thread::scope(|scope| {
                let waiter = scope.spawn(|| cancelled.wait());
                cancelled.cancel();
                assert!(matches!(waiter.join().unwrap(), Err(Failure::Cancelled)));
            });
            drop(queued);
            let short = pool
                .request(Instant::now() + Duration::from_millis(2))
                .unwrap();
            assert!(matches!(short.wait(), Err(Failure::Busy)));
            assert!(pool.inner.lock().fg_waiters.is_empty());
            let start = Instant::now();
            assert!(matches!(request().unwrap().wait(), Err(Failure::Busy)));
            assert!(start.elapsed() >= Duration::from_millis(45));
            drop(held.pop()); // failed open
            let unwind = std::panic::catch_unwind(|| {
                let mut lease = request().unwrap().wait().unwrap();
                lease.reader = Some(42);
                panic!("synthetic reader unwind")
            });
            assert!(unwind.is_err());
            let mut again = request().unwrap().wait().unwrap();
            assert!(again.reader.is_none());
            again.reader = Some(1);
            again.recycle().unwrap();
            let mut late = request().unwrap().wait().unwrap();
            assert_eq!(late.reader, Some(1));
            std::thread::scope(|scope| {
                let queued = request().unwrap();
                let waiter = scope.spawn(move || queued.wait());
                pool.close();
                pool.close();
                assert!(matches!(waiter.join().unwrap(), Err(Failure::Closed)));
            });
            assert_eq!(late.recycle(), Err(Failure::Closed));
            drop(late);
            drop(held);
            assert!(matches!(request(), Err(Failure::Closed)));
            let state = pool.inner.lock();
            assert_eq!(state.occupied, 0);
            assert!(state.idle.is_empty());
        }
    }

    #[test]
    fn r3_shrink_never_exceeds_capacity_during_permits_and_still_shrinks_when_idle() {
        use std::sync::{
            atomic::{AtomicBool, AtomicUsize},
            mpsc,
        };

        struct ShrinkSpy {
            entered: Option<mpsc::SyncSender<()>>,
            gate: Option<mpsc::Receiver<()>>,
            ran: Arc<AtomicBool>,
        }

        let (entered_tx, entered_rx) = mpsc::sync_channel::<()>(1);
        let (gate_tx, gate_rx) = mpsc::sync_channel::<()>(1);
        let ran = Arc::new(AtomicBool::new(false));
        let max_occupied = Arc::new(AtomicUsize::new(0));

        let pool = Pool::<Mutex<ShrinkSpy>>::with_hooks(
            2,
            Some(|spy: &Mutex<ShrinkSpy>| {
                let mut g = spy.lock().unwrap();
                g.ran.store(true, Ordering::SeqCst);
                if let Some(tx) = g.entered.take() {
                    let _ = tx.send(());
                }
                let rx = g.gate.take();
                drop(g);
                if let Some(rx) = rx {
                    let _ = rx.recv_timeout(Duration::from_secs(2));
                }
            }),
            None,
        );
        let d = Instant::now() + Duration::from_secs(2);
        let ran_clone = ran.clone();
        pool.execute(d, d, move |slot| {
            slot.reader = Some(Mutex::new(ShrinkSpy {
                entered: Some(entered_tx),
                gate: Some(gate_rx),
                ran: ran_clone,
            }));
            slot.recycle().unwrap();
        })
        .unwrap();
        assert_eq!(pool.counts(), (1, 0, 0, 1));

        // Acquire all 2 permits without enqueueing yet -> occupied == 2 == capacity, jobs empty, idle == 1.
        let p1 = pool.request(d).unwrap().wait_permit().unwrap();
        let p2 = pool.request(d).unwrap().wait_permit().unwrap();
        assert_eq!(pool.occupied(), 2);

        // Even if shrink_remaining is explicitly armed before permits drop, worker must NOT exceed capacity.
        pool.request_shrink();
        {
            let mut s = pool.inner.lock();
            s.shrink_remaining = 1;
            pool.inner.work_ready.notify_one();
        }
        let entered_while_full = entered_rx.recv_timeout(Duration::from_millis(80)).is_ok();
        let observed = pool.occupied();
        max_occupied.fetch_max(observed, Ordering::SeqCst);
        assert!(
            !entered_while_full,
            "Action::Shrink ran while pool was at capacity"
        );
        assert!(
            max_occupied.load(Ordering::SeqCst) <= 2,
            "Action::Shrink exceeded pool capacity: {}",
            max_occupied.load(Ordering::SeqCst)
        );
        assert!(!ran.load(Ordering::SeqCst));

        // Release both permits -> subsequent request_shrink executes normally on worker thread.
        drop(p1);
        drop(p2);
        pool.await_return();
        pool.request_shrink();
        entered_rx.recv_timeout(Duration::from_secs(1)).unwrap();
        assert!(pool.occupied() <= 2);
        gate_tx.send(()).unwrap();
        pool.await_return();
        assert!(ran.load(Ordering::SeqCst));
        assert_eq!(pool.counts(), (1, 0, 0, 1));
    }

    #[test]
    fn r3_dispose_guard_preserves_disposing_and_reap_on_reader_drop_unwind() {
        use std::sync::{atomic::AtomicBool, mpsc};

        struct PanicOnDrop;
        impl Drop for PanicOnDrop {
            fn drop(&mut self) {
                panic!("r3_injected_reader_drop_unwind");
            }
        }

        let reaped = Arc::new(AtomicBool::new(false));
        let (reap_tx, reap_rx) = mpsc::sync_channel::<()>(1);
        let reaped_cb = reaped.clone();
        let pool = Pool::<PanicOnDrop>::with_hooks(
            2,
            None,
            Some(Box::new(move || {
                reaped_cb.store(true, Ordering::SeqCst);
                let _ = reap_tx.send(());
            })),
        );
        let d = Instant::now() + Duration::from_secs(2);
        // Leave slot unrecycled so Slot::drop runs drop(PanicOnDrop) outside catch_unwind.
        let val = pool
            .execute(d, d, |slot| {
                slot.reader = Some(PanicOnDrop);
                7usize
            })
            .unwrap();
        assert_eq!(val, 7);
        reap_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert!(reaped.load(Ordering::SeqCst));
        assert_eq!(pool.counts(), (0, 0, 0, 0));
        assert_eq!(pool.check(), Err(Failure::Closed));
    }

    static READ_POOL_HOOK_TEST_LOCK: Mutex<()> = Mutex::new(());

    struct ReadPoolHookGuard;
    impl Drop for ReadPoolHookGuard {
        fn drop(&mut self) {
            *BEFORE_DELIVER_HOOK
                .lock()
                .unwrap_or_else(|e| e.into_inner()) = None;
            *BEFORE_ADOPT_HOOK.lock().unwrap_or_else(|e| e.into_inner()) = None;
            *WORKER_GUARD_AFTER_CLOSE_HOOK
                .lock()
                .unwrap_or_else(|e| e.into_inner()) = None;
            *BEFORE_REQUEST_LOCK_HOOK
                .lock()
                .unwrap_or_else(|e| e.into_inner()) = None;
            *BEFORE_WORKER_SPAWN_HOOK
                .lock()
                .unwrap_or_else(|e| e.into_inner()) = None;
            *AFTER_WORKER_SPAWN_BEFORE_HANDOFF_HOOK
                .lock()
                .unwrap_or_else(|e| e.into_inner()) = None;
        }
    }

    #[test]
    fn sce4_worker_guard_unwind_between_locks_must_not_orphan_enqueued_job() {
        use std::sync::{
            Barrier,
            atomic::{AtomicBool, AtomicUsize},
            mpsc,
        };
        let _lock = READ_POOL_HOOK_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let _hooks = ReadPoolHookGuard;

        struct PanicOnDrop;
        impl Drop for PanicOnDrop {
            fn drop(&mut self) {
                panic!("sce4_injected_reader_drop_unwind");
            }
        }

        // Case A (single-lock close verdict — does NOT depend on the removed two-lock gap):
        // Last worker unwinds from Reader::drop into WorkerGuard::drop, closes the pool under
        // the first lock, and pauses in WORKER_GUARD_AFTER_CLOSE_HOOK before draining.
        // Concurrent execute MUST observe Failure::Closed immediately without enqueueing any job,
        // and releasing the hook drains and invokes on_reaped cleanly.
        let reaped = Arc::new(AtomicBool::new(false));
        let (reap_tx, reap_rx) = mpsc::sync_channel::<()>(1);
        let (gap_in_tx, gap_in_rx) = mpsc::sync_channel::<()>(1);
        let (gap_go_tx, gap_go_rx) = mpsc::sync_channel::<()>(1);
        *WORKER_GUARD_AFTER_CLOSE_HOOK.lock().unwrap() = Some(Box::new(move || {
            let _ = gap_in_tx.send(());
            let _ = gap_go_rx.recv_timeout(Duration::from_secs(2));
        }));
        let reaped_cb = reaped.clone();
        let pool = Pool::<PanicOnDrop>::with_hooks(
            2,
            None,
            Some(Box::new(move || {
                reaped_cb.store(true, Ordering::SeqCst);
                let _ = reap_tx.send(());
            })),
        );
        let d = Instant::now() + Duration::from_secs(2);
        let val = pool
            .execute(d, d, |slot| {
                slot.reader = Some(PanicOnDrop);
                7usize
            })
            .unwrap();
        assert_eq!(val, 7);
        gap_in_rx.recv_timeout(Duration::from_secs(2)).unwrap();

        let (t_new_res, obs_jobs_during_hook, obs_jobs, obs_counts) = std::thread::scope(|scope| {
            let p2 = pool.clone();
            let t_new = scope.spawn(move || {
                let d2 = Instant::now() + Duration::from_millis(200);
                p2.execute(d2, d2, |_| 99usize)
            });
            let res = t_new.join().unwrap();
            let during = {
                let s = pool.inner.lock();
                assert!(
                    s.closed,
                    "WorkerGuard::drop must mark closed before draining"
                );
                s.jobs.len()
            };
            gap_go_tx.send(()).unwrap();
            reap_rx.recv_timeout(Duration::from_secs(2)).unwrap();
            let s = pool.inner.lock();
            (
                res,
                during,
                s.jobs.len(),
                (s.idle.len(), s.occupied, s.disposing, s.workers),
            )
        });
        let reaped_in_time = reaped.load(Ordering::SeqCst);
        eprintln!(
            "SCE4_OBS case=single_lock_close t_new={t_new_res:?} jobs_during_hook={obs_jobs_during_hook} jobs_after={obs_jobs} counts_after={obs_counts:?} reaped={reaped_in_time}"
        );
        assert!(
            matches!(t_new_res, Err(Failure::Closed)),
            "concurrent execute during unwind close must observe Failure::Closed"
        );
        assert_eq!(obs_jobs_during_hook, 0);
        assert!(
            reaped_in_time && obs_jobs == 0 && obs_counts == (0, 0, 0, 0),
            "S-CE-4 REPRODUCED: unwind close orphaned job or lost on_reaped (jobs={obs_jobs}, counts={obs_counts:?}, reaped={reaped_in_time})"
        );

        // Case B (pre-close Permit holder racing with last-worker unwind):
        // on_reaped MUST NOT fire until the pre-close Permit is released, and any enqueue
        // after unwind close MUST fail Failure::Closed and drop its job outside the lock.
        let (reap_b_tx, reap_b_rx) = mpsc::sync_channel::<()>(1);
        let pool_b = Pool::<PanicOnDrop>::with_hooks(
            2,
            None,
            Some(Box::new(move || {
                let _ = reap_b_tx.send(());
            })),
        );
        let pre_permit = pool_b.request(d).unwrap().wait_permit().unwrap();
        let val_b = pool_b
            .execute(d, d, |slot| {
                slot.reader = Some(PanicOnDrop);
                11usize
            })
            .unwrap();
        assert_eq!(val_b, 11);
        let wait_closed = Instant::now() + Duration::from_secs(2);
        while pool_b.check().is_ok() && Instant::now() < wait_closed {
            std::thread::sleep(Duration::from_millis(2));
        }
        assert_eq!(pool_b.check(), Err(Failure::Closed));
        assert!(
            reap_b_rx.recv_timeout(Duration::from_millis(50)).is_err(),
            "on_reaped must wait until pre-close Permit drops"
        );
        assert_eq!(pool_b.try_enqueue(d, Box::new(|| {})), Err(Failure::Closed));
        drop(pre_permit);
        reap_b_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert_eq!(pool_b.counts(), (0, 0, 0, 0));

        // Case C (two workers unwinding simultaneously):
        // Both workers hit Barrier(2) inside Reader::drop panic and enter WorkerGuard::drop
        // concurrently; exactly one becomes last drainer, closes pool, and fires on_reaped.
        struct BarrierPanicOnDrop(Arc<Barrier>);
        impl Drop for BarrierPanicOnDrop {
            fn drop(&mut self) {
                self.0.wait();
                panic!("sce4_concurrent_two_worker_unwind");
            }
        }
        let (reap_c_tx, reap_c_rx) = mpsc::sync_channel::<()>(1);
        let pool_c = Pool::<BarrierPanicOnDrop>::with_hooks(
            2,
            None,
            Some(Box::new(move || {
                let _ = reap_c_tx.send(());
            })),
        );
        let entered_c = Arc::new(Barrier::new(2));
        let panic_c = Arc::new(Barrier::new(2));
        std::thread::scope(|scope| {
            for _ in 0..2 {
                let p = pool_c.clone();
                let ent = entered_c.clone();
                let pan = panic_c.clone();
                scope.spawn(move || {
                    let res = p.execute(d, d, move |slot| {
                        ent.wait();
                        slot.reader = Some(BarrierPanicOnDrop(pan));
                        1usize
                    });
                    assert_eq!(res, Ok(1));
                });
            }
        });
        reap_c_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert_eq!(pool_c.counts(), (0, 0, 0, 0));
        assert_eq!(pool_c.check(), Err(Failure::Closed));

        // Case D (Negative Control): pool.close() before execute -> immediate Closed & clean reap.
        let reaped_neg = Arc::new(AtomicBool::new(false));
        let (rn_tx, rn_rx) = mpsc::sync_channel::<()>(1);
        let rn_cb = reaped_neg.clone();
        let pool_neg = Pool::<usize>::with_hooks(
            2,
            None,
            Some(Box::new(move || {
                rn_cb.store(true, Ordering::SeqCst);
                let _ = rn_tx.send(());
            })),
        );
        pool_neg.close();
        assert_eq!(pool_neg.execute(d, d, |_| 1usize), Err(Failure::Closed));
        rn_rx.recv_timeout(Duration::from_secs(1)).unwrap();
        assert!(reaped_neg.load(Ordering::SeqCst));
        assert_eq!(pool_neg.counts(), (0, 0, 0, 0));

        // Case E (C05 real production DrainItem::Job + DrainItem::Idle coverage):
        // With a single live worker holding 2 idle readers [R_unwinder, R_idle_panic],
        // execute Job 1 on Worker 1 (leaving R_idle_panic in `idle`), enqueue Job 2 (holding
        // Permit + panicking lock-free JobDropSpy) while Worker 1 is deterministically paused
        // inside Job 1, then release Job 1 so Slot::drop unwinds Worker 1 into WorkerGuard::drop.
        // Proves BOTH DrainItem::Job and DrainItem::Idle (with panicking drops & DisposeGuard)
        // execute on the worker thread without deadlock or caller drops and reap exactly once.
        struct CaseEReader {
            caller_tid: std::thread::ThreadId,
            caller_drops: Arc<AtomicUsize>,
            worker_drops: Arc<AtomicUsize>,
            arm_panic: Arc<AtomicBool>,
            dropped_tx: Option<mpsc::SyncSender<()>>,
        }
        impl Drop for CaseEReader {
            fn drop(&mut self) {
                if std::thread::current().id() == self.caller_tid {
                    self.caller_drops.fetch_add(1, Ordering::SeqCst);
                } else {
                    self.worker_drops.fetch_add(1, Ordering::SeqCst);
                }
                if let Some(tx) = self.dropped_tx.take() {
                    let _ = tx.send(());
                }
                if self.arm_panic.load(Ordering::SeqCst) {
                    panic!("sce4_case_e_reader_drop_unwind");
                }
            }
        }
        struct CaseEJobDropSpy {
            pool: Arc<Pool<CaseEReader>>,
            caller_tid: std::thread::ThreadId,
            dropped: Arc<AtomicBool>,
            dropped_on_worker: Arc<AtomicBool>,
            saw_closed_outside_lock: Arc<AtomicBool>,
        }
        impl Drop for CaseEJobDropSpy {
            fn drop(&mut self) {
                if std::thread::current().id() != self.caller_tid {
                    self.dropped_on_worker.store(true, Ordering::SeqCst);
                }
                if self.pool.check() == Err(Failure::Closed) {
                    self.saw_closed_outside_lock.store(true, Ordering::SeqCst);
                }
                self.dropped.store(true, Ordering::SeqCst);
                panic!("sce4_case_e_job_drop_unwind");
            }
        }
        struct CaseEJobPayload {
            _permit: Permit<CaseEReader>,
            _spy: CaseEJobDropSpy,
        }

        let caller_tid = std::thread::current().id();
        let caller_drops_e = Arc::new(AtomicUsize::new(0));
        let worker_drops_e = Arc::new(AtomicUsize::new(0));
        let reap_e_count = Arc::new(AtomicUsize::new(0));
        let (reap_e_tx, reap_e_rx) = mpsc::sync_channel::<()>(1);
        let reap_e_cb = reap_e_count.clone();
        let pool_e = Pool::<CaseEReader>::with_hooks(
            2,
            None,
            Some(Box::new(move || {
                reap_e_cb.fetch_add(1, Ordering::SeqCst);
                let _ = reap_e_tx.send(());
            })),
        );
        let d_e = Instant::now() + Duration::from_secs(3);
        let arm_unwinder = Arc::new(AtomicBool::new(false));
        let arm_idle_panic = Arc::new(AtomicBool::new(true));
        let (idle_dropped_tx, idle_dropped_rx) = mpsc::sync_channel::<()>(1);

        // Warm pool with 1 live worker and 2 idle readers [R_unwinder, R_idle_panic].
        let cd1 = caller_drops_e.clone();
        let wd1 = worker_drops_e.clone();
        let au1 = arm_unwinder.clone();
        pool_e
            .execute(d_e, d_e, move |slot| {
                slot.reader = Some(CaseEReader {
                    caller_tid,
                    caller_drops: cd1,
                    worker_drops: wd1,
                    arm_panic: au1,
                    dropped_tx: None,
                });
                slot.recycle().unwrap();
            })
            .unwrap();
        let mut s_hold = pool_e.request(d_e).unwrap().wait().unwrap();
        let mut s_second = pool_e.request(d_e).unwrap().wait().unwrap();
        assert!(s_hold.reader.is_some());
        assert!(s_second.reader.is_none());
        s_second.reader = Some(CaseEReader {
            caller_tid,
            caller_drops: caller_drops_e.clone(),
            worker_drops: worker_drops_e.clone(),
            arm_panic: arm_idle_panic.clone(),
            dropped_tx: Some(idle_dropped_tx),
        });
        s_hold.recycle().unwrap();
        s_second.recycle().unwrap();
        assert_eq!(pool_e.counts(), (2, 0, 0, 1));

        arm_unwinder.store(true, Ordering::SeqCst);
        let (in_tx, in_rx) = mpsc::sync_channel::<()>(1);
        let (go_tx, go_rx) = mpsc::sync_channel::<()>(1);
        let job2_ran = Arc::new(AtomicBool::new(false));
        let job2_dropped = Arc::new(AtomicBool::new(false));
        let job2_dropped_on_worker = Arc::new(AtomicBool::new(false));
        let job2_saw_closed = Arc::new(AtomicBool::new(false));

        std::thread::scope(|scope| {
            let p1 = pool_e.clone();
            let t1 = scope.spawn(move || {
                p1.execute(d_e, d_e, move |slot| {
                    assert!(slot.reader.is_some());
                    in_tx.send(()).unwrap();
                    go_rx.recv_timeout(Duration::from_secs(2)).unwrap();
                    // Leave slot unrecycled so Slot::drop unwinds Worker 1 after reply delivery.
                    17usize
                })
            });
            in_rx.recv_timeout(Duration::from_secs(2)).unwrap();
            let p2 = pool_e.request(d_e).unwrap().wait_permit().unwrap();
            let payload = CaseEJobPayload {
                _permit: p2,
                _spy: CaseEJobDropSpy {
                    pool: pool_e.clone(),
                    caller_tid,
                    dropped: job2_dropped.clone(),
                    dropped_on_worker: job2_dropped_on_worker.clone(),
                    saw_closed_outside_lock: job2_saw_closed.clone(),
                },
            };
            let job2_ran_cb = job2_ran.clone();
            pool_e
                .try_enqueue(
                    d_e,
                    Box::new(move || {
                        job2_ran_cb.store(true, Ordering::SeqCst);
                        let _keep = payload;
                    }),
                )
                .unwrap();
            {
                let s = pool_e.inner.lock();
                assert_eq!(s.jobs.len(), 1);
                assert_eq!(s.idle.len(), 1);
                assert_eq!(s.workers, 1);
            }
            go_tx.send(()).unwrap();
            assert_eq!(t1.join().unwrap(), Ok(17));
        });

        reap_e_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        idle_dropped_rx
            .recv_timeout(Duration::from_secs(1))
            .unwrap();
        assert!(!job2_ran.load(Ordering::SeqCst));
        assert!(job2_dropped.load(Ordering::SeqCst));
        assert!(job2_dropped_on_worker.load(Ordering::SeqCst));
        assert!(job2_saw_closed.load(Ordering::SeqCst));
        assert_eq!(caller_drops_e.load(Ordering::SeqCst), 0);
        assert_eq!(worker_drops_e.load(Ordering::SeqCst), 2);
        assert_eq!(reap_e_count.load(Ordering::SeqCst), 1);
        assert_eq!(pool_e.counts(), (0, 0, 0, 0));
        assert_eq!(pool_e.spawning(), 0);
        assert_eq!(pool_e.check(), Err(Failure::Closed));
    }

    #[test]
    fn r5_f05_spawn_reservation_unified_lifecycle_and_single_reap() {
        use std::sync::{
            atomic::{AtomicBool, AtomicUsize},
            mpsc,
        };
        let _lock = READ_POOL_HOOK_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let _hooks = ReadPoolHookGuard;
        let d = || Instant::now() + Duration::from_secs(3);

        // 1. Sole spawn reservation failure with non-empty jobs, held Permit, reentrant
        //    outside-lock pool.check()/pool.close() + panicking Job::drop, and single reap.
        struct ReentrantPanicDrop {
            pool: Arc<Pool<usize>>,
            dropped: Arc<AtomicBool>,
            saw_closed: Arc<AtomicBool>,
        }
        impl Drop for ReentrantPanicDrop {
            fn drop(&mut self) {
                if self.pool.check() == Err(Failure::Closed) {
                    self.saw_closed.store(true, Ordering::SeqCst);
                }
                // Reentrant close from inside job drop must neither deadlock nor double-reap.
                self.pool.close();
                self.dropped.store(true, Ordering::SeqCst);
                panic!("r5_f05_reentrant_job_drop_panic");
            }
        }
        struct FlagDrop(Arc<AtomicBool>);
        impl Drop for FlagDrop {
            fn drop(&mut self) {
                self.0.store(true, Ordering::SeqCst);
            }
        }
        struct HeldJobPayload {
            _permit: Permit<usize>,
            _drop: ReentrantPanicDrop,
        }

        let reap1 = Arc::new(AtomicUsize::new(0));
        let (reap1_tx, reap1_rx) = mpsc::sync_channel::<()>(2);
        let reap1_cb = reap1.clone();
        let pool1 = Pool::<usize>::with_hooks(
            2,
            None,
            Some(Box::new(move || {
                reap1_cb.fetch_add(1, Ordering::SeqCst);
                let _ = reap1_tx.send(());
            })),
        );
        let target1 = pool1.inner.id;
        let p1_ext = pool1.request(d()).unwrap().wait_permit().unwrap();
        let p1_job = pool1.request(d()).unwrap().wait_permit().unwrap();
        let j1_dropped = Arc::new(AtomicBool::new(false));
        let j1_saw_closed = Arc::new(AtomicBool::new(false));
        let j2_dropped = Arc::new(AtomicBool::new(false));
        let payload1 = HeldJobPayload {
            _permit: p1_job,
            _drop: ReentrantPanicDrop {
                pool: pool1.clone(),
                dropped: j1_dropped.clone(),
                saw_closed: j1_saw_closed.clone(),
            },
        };
        let j2_flag = FlagDrop(j2_dropped.clone());
        pool1
            .try_enqueue(
                d(),
                Box::new(move || {
                    let _keep = payload1;
                }),
            )
            .unwrap();
        pool1
            .try_enqueue(
                d(),
                Box::new(move || {
                    let _keep = j2_flag;
                }),
            )
            .unwrap();
        let seen_spawning1 = Arc::new(AtomicUsize::new(0));
        let seen_spawning1_cb = seen_spawning1.clone();
        let pool1_probe = pool1.clone();
        *BEFORE_WORKER_SPAWN_HOOK.lock().unwrap() = Some(Arc::new(move |id| {
            if id == target1 {
                seen_spawning1_cb.store(pool1_probe.spawning(), Ordering::SeqCst);
                return Err(());
            }
            Ok(())
        }));
        assert_eq!(pool1.ensure_worker(), Err(Failure::Busy));
        *BEFORE_WORKER_SPAWN_HOOK.lock().unwrap() = None;
        assert_eq!(seen_spawning1.load(Ordering::SeqCst), 1);
        assert_eq!(pool1.check(), Err(Failure::Closed));
        assert!(j1_dropped.load(Ordering::SeqCst));
        assert!(j1_saw_closed.load(Ordering::SeqCst));
        assert!(j2_dropped.load(Ordering::SeqCst));
        assert_eq!(pool1.spawning(), 0);
        assert_eq!(pool1.counts(), (0, 1, 0, 0));
        assert_eq!(reap1.load(Ordering::SeqCst), 0);
        assert!(reap1_rx.try_recv().is_err());
        drop(p1_ext);
        reap1_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert_eq!(reap1.load(Ordering::SeqCst), 1);
        assert_eq!(pool1.counts(), (0, 0, 0, 0));

        // 1b. Sole spawn reservation panic on newly spawned thread BEFORE into_worker_guard().
        let reap1b = Arc::new(AtomicUsize::new(0));
        let (reap1b_tx, reap1b_rx) = mpsc::sync_channel::<()>(2);
        let reap1b_cb = reap1b.clone();
        let pool1b = Pool::<usize>::with_hooks(
            2,
            None,
            Some(Box::new(move || {
                reap1b_cb.fetch_add(1, Ordering::SeqCst);
                let _ = reap1b_tx.send(());
            })),
        );
        let target1b = pool1b.inner.id;
        let (in1b_tx, in1b_rx) = mpsc::sync_channel::<()>(1);
        let (go1b_tx, go1b_rx) = mpsc::sync_channel::<()>(1);
        let go1b_rx = Mutex::new(Some(go1b_rx));
        *AFTER_WORKER_SPAWN_BEFORE_HANDOFF_HOOK.lock().unwrap() = Some(Arc::new(move |id| {
            if id == target1b {
                let _ = in1b_tx.send(());
                if let Some(rx) = go1b_rx.lock().unwrap().take() {
                    let _ = rx.recv_timeout(Duration::from_secs(2));
                }
                panic!("r5_f05_pre_handoff_worker_panic");
            }
        }));
        let p1b = pool1b.request(d()).unwrap().wait_permit().unwrap();
        pool1b.ensure_worker().unwrap();
        in1b_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert_eq!(pool1b.spawning(), 1);
        assert_eq!(pool1b.counts().3, 0);
        let j1b_dropped = Arc::new(AtomicBool::new(false));
        let j1b_flag = FlagDrop(j1b_dropped.clone());
        pool1b
            .try_enqueue(
                d(),
                Box::new(move || {
                    let _keep = (p1b, j1b_flag);
                }),
            )
            .unwrap();
        go1b_tx.send(()).unwrap();
        reap1b_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        *AFTER_WORKER_SPAWN_BEFORE_HANDOFF_HOOK.lock().unwrap() = None;
        assert!(j1b_dropped.load(Ordering::SeqCst));
        assert_eq!(reap1b.load(Ordering::SeqCst), 1);
        assert_eq!(pool1b.counts(), (0, 0, 0, 0));
        assert_eq!(pool1b.spawning(), 0);
        assert_eq!(pool1b.check(), Err(Failure::Closed));

        // 2. Two concurrent spawn reservations, one succeeds and one fails (BOTH orders):
        //    Order A: Reservation 2 fails BEFORE Reservation 1 hands off (no premature close).
        //    Order B: Reservation 1 hands off FIRST (live worker exists), then Reservation 2 fails.
        for fail_first in [true, false] {
            let reap2 = Arc::new(AtomicUsize::new(0));
            let (reap2_tx, reap2_rx) = mpsc::sync_channel::<()>(2);
            let reap2_cb = reap2.clone();
            let pool2 = Pool::<usize>::with_hooks(
                2,
                None,
                Some(Box::new(move || {
                    reap2_cb.fetch_add(1, Ordering::SeqCst);
                    let _ = reap2_tx.send(());
                })),
            );
            let target2 = pool2.inner.id;
            let p2a = pool2.request(d()).unwrap().wait_permit().unwrap();
            let p2b = pool2.request(d()).unwrap().wait_permit().unwrap();
            let seq = AtomicUsize::new(0);
            let (r1_in_tx, r1_in_rx) = mpsc::sync_channel::<()>(1);
            let (r1_go_tx, r1_go_rx) = mpsc::sync_channel::<()>(1);
            let (r2_in_tx, r2_in_rx) = mpsc::sync_channel::<()>(1);
            let (r2_go_tx, r2_go_rx) = mpsc::sync_channel::<()>(1);
            let r1_go_rx = Mutex::new(Some(r1_go_rx));
            let r2_go_rx = Mutex::new(Some(r2_go_rx));
            *BEFORE_WORKER_SPAWN_HOOK.lock().unwrap() = Some(Arc::new(move |id| {
                if id != target2 {
                    return Ok(());
                }
                match seq.fetch_add(1, Ordering::SeqCst) {
                    0 => {
                        let _ = r1_in_tx.send(());
                        if let Some(rx) = r1_go_rx.lock().unwrap().take() {
                            let _ = rx.recv_timeout(Duration::from_secs(2));
                        }
                        Ok(())
                    }
                    _ => {
                        let _ = r2_in_tx.send(());
                        if let Some(rx) = r2_go_rx.lock().unwrap().take() {
                            let _ = rx.recv_timeout(Duration::from_secs(2));
                        }
                        Err(())
                    }
                }
            }));

            std::thread::scope(|scope| {
                let pa = pool2.clone();
                let t1 = scope.spawn(move || pa.ensure_worker());
                r1_in_rx.recv_timeout(Duration::from_secs(2)).unwrap();
                assert_eq!(pool2.spawning(), 1);

                let pb = pool2.clone();
                let t2 = scope.spawn(move || pb.ensure_worker());
                r2_in_rx.recv_timeout(Duration::from_secs(2)).unwrap();
                assert_eq!(pool2.spawning(), 2);

                let (job_done_tx, job_done_rx) = mpsc::sync_channel::<()>(1);
                if fail_first {
                    r2_go_tx.send(()).unwrap();
                    assert_eq!(t2.join().unwrap(), Err(Failure::Busy));
                    assert_eq!(pool2.spawning(), 1);
                    assert_eq!(pool2.check(), Ok(()));
                    assert_eq!(reap2.load(Ordering::SeqCst), 0);
                    pool2
                        .try_enqueue(
                            d(),
                            Box::new(move || {
                                let _ = job_done_tx.send(());
                            }),
                        )
                        .unwrap();
                    r1_go_tx.send(()).unwrap();
                    assert_eq!(t1.join().unwrap(), Ok(()));
                    job_done_rx.recv_timeout(Duration::from_secs(2)).unwrap();
                } else {
                    r1_go_tx.send(()).unwrap();
                    assert_eq!(t1.join().unwrap(), Ok(()));
                    pool2
                        .try_enqueue(
                            d(),
                            Box::new(move || {
                                let _ = job_done_tx.send(());
                            }),
                        )
                        .unwrap();
                    job_done_rx.recv_timeout(Duration::from_secs(2)).unwrap();
                    assert_eq!(pool2.counts().3, 1);
                    assert_eq!(pool2.spawning(), 1);
                    r2_go_tx.send(()).unwrap();
                    assert_eq!(t2.join().unwrap(), Err(Failure::Busy));
                }
            });
            *BEFORE_WORKER_SPAWN_HOOK.lock().unwrap() = None;
            assert_eq!(pool2.check(), Ok(()));
            assert_eq!(pool2.spawning(), 0);
            assert_eq!(pool2.counts().3, 1);
            drop(p2a);
            drop(p2b);
            assert_eq!(pool2.execute(d(), d(), |_| 55usize), Ok(55));
            pool2.close();
            reap2_rx.recv_timeout(Duration::from_secs(2)).unwrap();
            assert_eq!(reap2.load(Ordering::SeqCst), 1);
            assert_eq!(pool2.counts(), (0, 0, 0, 0));
        }

        // 3. Live worker unwind with non-empty idle racing with concurrent spawn failure + Permit:
        //    Worker drains idle (0 caller drops, 2 worker drops), reap waits for BOTH failed
        //    spawn reservation and held Permit, then fires exactly once.
        struct TrackedIdle {
            caller_tid: std::thread::ThreadId,
            caller_drops: Arc<AtomicUsize>,
            worker_drops: Arc<AtomicUsize>,
            arm_panic: Arc<AtomicBool>,
            dropped_tx: Option<mpsc::SyncSender<()>>,
        }
        impl Drop for TrackedIdle {
            fn drop(&mut self) {
                if std::thread::current().id() == self.caller_tid {
                    self.caller_drops.fetch_add(1, Ordering::SeqCst);
                } else {
                    self.worker_drops.fetch_add(1, Ordering::SeqCst);
                }
                if let Some(tx) = self.dropped_tx.take() {
                    let _ = tx.send(());
                }
                if self.arm_panic.load(Ordering::SeqCst) {
                    panic!("r5_f05_live_worker_unwind");
                }
            }
        }
        let caller_tid = std::thread::current().id();
        let caller_drops3 = Arc::new(AtomicUsize::new(0));
        let worker_drops3 = Arc::new(AtomicUsize::new(0));
        let reap3 = Arc::new(AtomicUsize::new(0));
        let (reap3_tx, reap3_rx) = mpsc::sync_channel::<()>(2);
        let reap3_cb = reap3.clone();
        let pool3 = Pool::<TrackedIdle>::with_hooks(
            2,
            None,
            Some(Box::new(move || {
                reap3_cb.fetch_add(1, Ordering::SeqCst);
                let _ = reap3_tx.send(());
            })),
        );
        let target3 = pool3.inner.id;
        let arm3 = Arc::new(AtomicBool::new(false));
        let (idle3_tx, idle3_rx) = mpsc::sync_channel::<()>(1);
        let cd3 = caller_drops3.clone();
        let wd3 = worker_drops3.clone();
        let a3 = arm3.clone();
        pool3
            .execute(d(), d(), move |slot| {
                slot.reader = Some(TrackedIdle {
                    caller_tid,
                    caller_drops: cd3,
                    worker_drops: wd3,
                    arm_panic: a3,
                    dropped_tx: None,
                });
                slot.recycle().unwrap();
            })
            .unwrap();
        let mut s3a = pool3.request(d()).unwrap().wait().unwrap();
        let mut s3b = pool3.request(d()).unwrap().wait().unwrap();
        s3b.reader = Some(TrackedIdle {
            caller_tid,
            caller_drops: caller_drops3.clone(),
            worker_drops: worker_drops3.clone(),
            arm_panic: Arc::new(AtomicBool::new(false)),
            dropped_tx: Some(idle3_tx),
        });
        s3a.recycle().unwrap();
        s3b.recycle().unwrap();
        assert_eq!(pool3.counts(), (2, 0, 0, 1));

        arm3.store(true, Ordering::SeqCst);
        let (run3_in_tx, run3_in_rx) = mpsc::sync_channel::<()>(1);
        let (run3_go_tx, run3_go_rx) = mpsc::sync_channel::<()>(1);
        let (sp3_in_tx, sp3_in_rx) = mpsc::sync_channel::<()>(1);
        let (sp3_go_tx, sp3_go_rx) = mpsc::sync_channel::<()>(1);
        let sp3_go_rx = Mutex::new(Some(sp3_go_rx));
        *BEFORE_WORKER_SPAWN_HOOK.lock().unwrap() = Some(Arc::new(move |id| {
            if id == target3 {
                let _ = sp3_in_tx.send(());
                if let Some(rx) = sp3_go_rx.lock().unwrap().take() {
                    let _ = rx.recv_timeout(Duration::from_secs(2));
                }
                return Err(());
            }
            Ok(())
        }));
        std::thread::scope(|scope| {
            let p_run = pool3.clone();
            let t_run = scope.spawn(move || {
                p_run.execute(d(), d(), move |slot| {
                    assert!(slot.reader.is_some());
                    run3_in_tx.send(()).unwrap();
                    run3_go_rx.recv_timeout(Duration::from_secs(2)).unwrap();
                    // Unrecycled -> unwinds Worker 1 after delivering 9usize.
                    9usize
                })
            });
            run3_in_rx.recv_timeout(Duration::from_secs(2)).unwrap();
            let p3_hold = pool3.request(d()).unwrap().wait_permit().unwrap();
            let p_sp = pool3.clone();
            let t_sp = scope.spawn(move || p_sp.ensure_worker());
            sp3_in_rx.recv_timeout(Duration::from_secs(2)).unwrap();
            assert_eq!(pool3.spawning(), 1);
            assert_eq!(pool3.counts().3, 1);

            run3_go_tx.send(()).unwrap();
            assert_eq!(t_run.join().unwrap(), Ok(9));
            idle3_rx.recv_timeout(Duration::from_secs(2)).unwrap();
            assert_eq!(pool3.check(), Err(Failure::Closed));
            assert_eq!(reap3.load(Ordering::SeqCst), 0);
            assert_eq!(caller_drops3.load(Ordering::SeqCst), 0);
            assert_eq!(worker_drops3.load(Ordering::SeqCst), 2);

            sp3_go_tx.send(()).unwrap();
            assert_eq!(t_sp.join().unwrap(), Err(Failure::Busy));
            assert_eq!(pool3.spawning(), 0);
            assert_eq!(reap3.load(Ordering::SeqCst), 0);

            drop(p3_hold);
        });
        *BEFORE_WORKER_SPAWN_HOOK.lock().unwrap() = None;
        reap3_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert_eq!(reap3.load(Ordering::SeqCst), 1);
        assert_eq!(caller_drops3.load(Ordering::SeqCst), 0);
        assert_eq!(worker_drops3.load(Ordering::SeqCst), 2);
        assert_eq!(pool3.counts(), (0, 0, 0, 0));

        // 4a. close() racing with spawn reservation BEFORE Builder::spawn (then spawn fails).
        let reap4a = Arc::new(AtomicUsize::new(0));
        let (reap4a_tx, reap4a_rx) = mpsc::sync_channel::<()>(2);
        let reap4a_cb = reap4a.clone();
        let pool4a = Pool::<usize>::with_hooks(
            2,
            None,
            Some(Box::new(move || {
                reap4a_cb.fetch_add(1, Ordering::SeqCst);
                let _ = reap4a_tx.send(());
            })),
        );
        let target4a = pool4a.inner.id;
        let (in4a_tx, in4a_rx) = mpsc::sync_channel::<()>(1);
        let (go4a_tx, go4a_rx) = mpsc::sync_channel::<()>(1);
        let go4a_rx = Mutex::new(Some(go4a_rx));
        *BEFORE_WORKER_SPAWN_HOOK.lock().unwrap() = Some(Arc::new(move |id| {
            if id == target4a {
                let _ = in4a_tx.send(());
                if let Some(rx) = go4a_rx.lock().unwrap().take() {
                    let _ = rx.recv_timeout(Duration::from_secs(2));
                }
                return Err(());
            }
            Ok(())
        }));
        std::thread::scope(|scope| {
            let p4a = pool4a.request(d()).unwrap().wait_permit().unwrap();
            let p_sp = pool4a.clone();
            let t_sp = scope.spawn(move || p_sp.ensure_worker());
            in4a_rx.recv_timeout(Duration::from_secs(2)).unwrap();
            pool4a.close();
            assert_eq!(reap4a.load(Ordering::SeqCst), 0);
            drop(p4a);
            assert_eq!(reap4a.load(Ordering::SeqCst), 0);
            go4a_tx.send(()).unwrap();
            assert_eq!(t_sp.join().unwrap(), Err(Failure::Busy));
        });
        *BEFORE_WORKER_SPAWN_HOOK.lock().unwrap() = None;
        reap4a_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert_eq!(reap4a.load(Ordering::SeqCst), 1);
        assert_eq!(pool4a.counts(), (0, 0, 0, 0));
        assert_eq!(pool4a.spawning(), 0);

        // 4b. close() racing AFTER Builder::spawn, BEFORE into_worker_guard() handoff, with a
        //     queued job: worker hands off, drops unexecuted job via Action::DropJob, reaps once.
        let reap4b = Arc::new(AtomicUsize::new(0));
        let (reap4b_tx, reap4b_rx) = mpsc::sync_channel::<()>(2);
        let reap4b_cb = reap4b.clone();
        let pool4b = Pool::<usize>::with_hooks(
            2,
            None,
            Some(Box::new(move || {
                reap4b_cb.fetch_add(1, Ordering::SeqCst);
                let _ = reap4b_tx.send(());
            })),
        );
        let target4b = pool4b.inner.id;
        let (in4b_tx, in4b_rx) = mpsc::sync_channel::<()>(1);
        let (go4b_tx, go4b_rx) = mpsc::sync_channel::<()>(1);
        let go4b_rx = Mutex::new(Some(go4b_rx));
        *AFTER_WORKER_SPAWN_BEFORE_HANDOFF_HOOK.lock().unwrap() = Some(Arc::new(move |id| {
            if id == target4b {
                let _ = in4b_tx.send(());
                if let Some(rx) = go4b_rx.lock().unwrap().take() {
                    let _ = rx.recv_timeout(Duration::from_secs(2));
                }
            }
        }));
        let p4b = pool4b.request(d()).unwrap().wait_permit().unwrap();
        pool4b.ensure_worker().unwrap();
        in4b_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        let j4b_ran = Arc::new(AtomicBool::new(false));
        let j4b_dropped = Arc::new(AtomicBool::new(false));
        let j4b_ran_cb = j4b_ran.clone();
        let j4b_flag = FlagDrop(j4b_dropped.clone());
        pool4b
            .try_enqueue(
                d(),
                Box::new(move || {
                    j4b_ran_cb.store(true, Ordering::SeqCst);
                    let _keep = (p4b, j4b_flag);
                }),
            )
            .unwrap();
        pool4b.close();
        assert_eq!(reap4b.load(Ordering::SeqCst), 0);
        assert!(!j4b_dropped.load(Ordering::SeqCst));
        go4b_tx.send(()).unwrap();
        reap4b_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        *AFTER_WORKER_SPAWN_BEFORE_HANDOFF_HOOK.lock().unwrap() = None;
        assert!(!j4b_ran.load(Ordering::SeqCst));
        assert!(j4b_dropped.load(Ordering::SeqCst));
        assert_eq!(reap4b.load(Ordering::SeqCst), 1);
        assert_eq!(pool4b.counts(), (0, 0, 0, 0));
        assert_eq!(pool4b.spawning(), 0);

        // 5. Queued Request cancellation and timeout while a spawn reservation is in flight.
        let reap5 = Arc::new(AtomicUsize::new(0));
        let (reap5_tx, reap5_rx) = mpsc::sync_channel::<()>(2);
        let reap5_cb = reap5.clone();
        let pool5 = Pool::<usize>::with_hooks(
            2,
            None,
            Some(Box::new(move || {
                reap5_cb.fetch_add(1, Ordering::SeqCst);
                let _ = reap5_tx.send(());
            })),
        );
        let target5 = pool5.inner.id;
        let (in5_tx, in5_rx) = mpsc::sync_channel::<()>(1);
        let (go5_tx, go5_rx) = mpsc::sync_channel::<()>(1);
        let go5_rx = Mutex::new(Some(go5_rx));
        *BEFORE_WORKER_SPAWN_HOOK.lock().unwrap() = Some(Arc::new(move |id| {
            if id == target5 {
                let _ = in5_tx.send(());
                if let Some(rx) = go5_rx.lock().unwrap().take() {
                    let _ = rx.recv_timeout(Duration::from_secs(2));
                }
                return Err(());
            }
            Ok(())
        }));
        let p5a = pool5.request(d()).unwrap().wait_permit().unwrap();
        let p5b = pool5.request(d()).unwrap().wait_permit().unwrap();
        let req_cancel = pool5.request(d()).unwrap();
        let req_timeout = pool5
            .request(Instant::now() + Duration::from_millis(15))
            .unwrap();
        std::thread::scope(|scope| {
            let p_sp = pool5.clone();
            let t_sp = scope.spawn(move || p_sp.ensure_worker());
            in5_rx.recv_timeout(Duration::from_secs(2)).unwrap();
            assert_eq!(pool5.spawning(), 1);

            let t_cancel = scope.spawn(|| req_cancel.wait());
            req_cancel.cancel();
            assert!(matches!(t_cancel.join().unwrap(), Err(Failure::Cancelled)));
            assert!(matches!(req_timeout.wait(), Err(Failure::Busy)));
            assert!(pool5.inner.lock().fg_waiters.is_empty());
            assert_eq!(reap5.load(Ordering::SeqCst), 0);

            pool5.close();
            go5_tx.send(()).unwrap();
            assert_eq!(t_sp.join().unwrap(), Err(Failure::Busy));
        });
        drop(req_timeout);
        drop(req_cancel);
        drop(p5a);
        drop(p5b);
        *BEFORE_WORKER_SPAWN_HOOK.lock().unwrap() = None;
        reap5_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert_eq!(reap5.load(Ordering::SeqCst), 1);
        assert_eq!(pool5.counts(), (0, 0, 0, 0));
        assert_eq!(pool5.spawning(), 0);
    }

    #[test]
    fn sce5_6_read_pool_request_post_lock_expiry_must_not_enqueue_expired_waiter() {
        let _lock = READ_POOL_HOOK_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let _hooks = ReadPoolHookGuard;
        let pool = Pool::<usize>::new(2);
        let d = Instant::now() + Duration::from_millis(20);
        *BEFORE_REQUEST_LOCK_HOOK.lock().unwrap() = Some(Box::new(move || {
            let left = d.saturating_duration_since(Instant::now());
            std::thread::sleep(left + Duration::from_millis(5));
        }));

        let req = pool.request(d);
        let req_is_busy = matches!(req, Err(Failure::Busy));
        let fg_len_after = pool.inner.lock().fg_waiters.len();
        let bg_blocked = {
            let _bg = crate::ReadDeadline::background(Instant::now() + Duration::from_secs(1));
            pool.request(Instant::now() + Duration::from_secs(1))
                .is_err()
        };
        drop(req);
        eprintln!(
            "SCE5_6_OBS req_is_busy={req_is_busy} fg_len_after={fg_len_after} bg_blocked={bg_blocked}"
        );
        assert!(req_is_busy);
        assert_eq!(
            fg_len_after, 0,
            "S-CE-5.6 REPRODUCED: Pool::request enqueued an already-expired foreground waiter after pre-lock expiry (bg_blocked={bg_blocked})"
        );
        assert!(!bg_blocked);

        // Non-reset check: even with a 5s caller deadline, if pre-lock wait exceeds the
        // initial 50ms request sub-budget, Pool::request MUST fail Busy instead of resetting 50ms.
        let d_long = Instant::now() + Duration::from_secs(5);
        *BEFORE_REQUEST_LOCK_HOOK.lock().unwrap() = Some(Box::new(move || {
            std::thread::sleep(Duration::from_millis(55));
        }));
        assert!(matches!(pool.request(d_long), Err(Failure::Busy)));
        assert_eq!(pool.inner.lock().fg_waiters.len(), 0);

        // Negative Control: already expired before Pool::request -> Err(Failure::Busy), fg_waiters empty.
        assert!(matches!(pool.request(Instant::now()), Err(Failure::Busy)));
        assert_eq!(pool.inner.lock().fg_waiters.len(), 0);
    }

    pub(crate) fn extract_production_code(src: &str) -> String {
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
                return if &norm[toks[0].start..toks[0].end] == "test" {
                    Some(false)
                } else {
                    None
                };
            }
            if toks[0].kind == TokKind::Ident
                && toks.get(1).map(|t| &t.kind) == Some(&TokKind::Punct('('))
                && skip_balanced(toks, 1, '(', ')') == toks.len()
            {
                let name = &norm[toks[0].start..toks[0].end];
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

        fn tok_str<'a>(norm: &'a str, tok: &Tok) -> &'a str {
            &norm[tok.start..tok.end]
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
                    // A macro definition has an identifier between ! and
                    // the delimiter. Stop at its own matching delimiter.
                    if m < toks.len()
                        && toks[m].kind == TokKind::Ident
                        && tok_str(norm, &toks[m - 2]) == "macro_rules"
                    {
                        m += 1;
                    }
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
        'tokens: while idx < toks.len() {
            // An inner cfg applies to the enclosing block, not to its first item.
            if toks[idx].kind == TokKind::Punct('{') {
                let mut attr = idx + 1;
                while attr + 2 < toks.len()
                    && toks[attr].kind == TokKind::Punct('#')
                    && toks[attr + 1].kind == TokKind::Punct('!')
                    && toks[attr + 2].kind == TokKind::Punct('[')
                {
                    let after = skip_balanced(&toks, attr + 2, '[', ']');
                    if is_test_only_attr(&toks[attr + 3..after - 1]) {
                        attr = skip_balanced(&toks, idx, '{', '}');
                        kept.extend([idx, attr - 1]);
                        idx = attr;
                        continue 'tokens;
                    }
                    attr = after;
                }
            }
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

    pub(crate) fn has_pub_visibility_before(prod: &str, decl: &str) -> Result<bool, String> {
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

    fn check_read_pool_production_invariants(src: &str) -> Result<(), String> {
        let prod = extract_production_code(src);
        for required in [
            "let (is_last_drainer, notify_ready, notify_work)",
            "if remaining(wait_limit, now).is_none()",
            "struct SpawnReservation<",
            "s.spawning == 0",
            "pub(crate) struct Pool<",
            "pub(crate) struct Request<",
            "pub(crate) struct Slot<",
        ] {
            if !prod.contains(required) {
                return Err(format!("missing required production invariant: {required}"));
            }
        }
        let normalized = prod.split_whitespace().collect::<Vec<_>>().join(" ");
        let compact = normalized.replace(' ', "");
        for forbidden in ["strong_count", "cfg!(test)", "pub struct ", "pub enum "] {
            if normalized.contains(forbidden) || compact.contains(forbidden) {
                return Err(format!("forbidden production token found: {forbidden}"));
            }
        }
        for private_type in [
            "struct Permit",
            "struct SpawnReservation",
            "struct WorkerGuard",
            "struct DisposeGuard",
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
    fn r4_read_pool_structural_constraints() {
        // Compile-time negative (!Clone, !Copy) and positive (Send) ownership checks.
        trait AmbiguousIfImpl<A> {
            fn check() {}
        }
        impl<T: ?Sized> AmbiguousIfImpl<()> for T {}
        impl<T: ?Sized + Clone> AmbiguousIfImpl<u8> for T {}
        impl<T: ?Sized + Copy> AmbiguousIfImpl<u16> for T {}
        fn assert_send<T: Send>() {}

        <Permit<usize> as AmbiguousIfImpl<_>>::check();
        <Slot<usize> as AmbiguousIfImpl<_>>::check();
        <Request<'static, usize> as AmbiguousIfImpl<_>>::check();
        <WorkerGuard<usize> as AmbiguousIfImpl<_>>::check();
        <DisposeGuard<'static, usize> as AmbiguousIfImpl<_>>::check();
        <SpawnReservation<usize> as AmbiguousIfImpl<_>>::check();
        assert_send::<Permit<usize>>();
        assert_send::<Slot<usize>>();
        assert_send::<Request<'static, usize>>();
        assert_send::<WorkerGuard<usize>>();
        assert_send::<DisposeGuard<'static, usize>>();
        assert_send::<SpawnReservation<usize>>();

        // Production-source regression gate via full Rust lexer (LF + CRLF, no split truncation).
        let src = include_str!("read_pool.rs");
        let crlf = src.replace('\n', "\r\n");
        let prod_lf = extract_production_code(src);
        let prod_crlf = extract_production_code(&crlf);
        assert_eq!(prod_lf, prod_crlf);
        check_read_pool_production_invariants(src).unwrap();
        check_read_pool_production_invariants(&crlf).unwrap();

        // Pre-test #[cfg(test)] / #[cfg(all(test, unix))], nested comments, and raw strings must
        // be stripped cleanly without false positives.
        let clean_prefix = r##"
#[cfg(test)]
fn pre_test_only() { let _ = strong_count(); if cfg!(test) {} }
#[cfg(all(test, unix))]
mod pre_unix_test { fn f() { strong_count(); } }
/* outer /* nested strong_count cfg!(test) */ still comment */
// line strong_count cfg!(test)
fn r5_comment_string_control() { let _ = "strong_count cfg!(test)"; let _ = r#"pub struct Permit"#; }
"##;
        check_read_pool_production_invariants(&format!("{clean_prefix}\n{src}")).unwrap();

        // Reverse-injection negative samples MUST all fail loudly.
        assert!(
            check_read_pool_production_invariants(&format!(
                "{src}\nfn r5_post_test_prod() {{ let _ = strong_count(); }}"
            ))
            .is_err()
        );
        assert!(
            check_read_pool_production_invariants(&format!(
                "{src}\nfn r5_post_test_cfg() {{ if cfg!(test) {{}} }}"
            ))
            .is_err()
        );
        assert!(
            check_read_pool_production_invariants(&format!(
                "#[cfg(not(test))]\nfn r5_not_test_prod() {{ let _ = strong_count(); }}\n{src}"
            ))
            .is_err()
        );
        let comment_only_positive = src.replace(
            "let (is_last_drainer, notify_ready, notify_work)",
            "/* let (is_last_drainer, notify_ready, notify_work) */ let _ = \"let (is_last_drainer, notify_ready, notify_work)\"; let (d, r, w)",
        );
        assert!(check_read_pool_production_invariants(&comment_only_positive).is_err());
        let leaked_vis = src.replace(
            "struct SpawnReservation<",
            "pub(crate) struct SpawnReservation<",
        );
        assert!(check_read_pool_production_invariants(&leaked_vis).is_err());
    }

    #[test]
    fn r5_accept_ce5a_read_pool_lexer_bypass_macro_rules_whitespace_and_inner_attr() {
        let src = include_str!("read_pool.rs");
        let macro_bypass = format!(
            "{src}\n#[cfg(test)]\nmacro_rules! r5_dummy {{ () => {{ 1 }}; }}\nfn r5_swallowed_prod() {{ let _ = strong_count(); }}\n"
        );
        assert!(
            check_read_pool_production_invariants(&macro_bypass).is_err(),
            "G2-BUG-3 REPRODUCED: #[cfg(test)] macro_rules! caused lexer to swallow following production strong_count()"
        );
        let ws_bypass = format!("{src}\nfn r5_ws_bypass() {{ if cfg!( test ) {{}} }}\n");
        assert!(
            check_read_pool_production_invariants(&ws_bypass).is_err(),
            "G2-BUG-3 REPRODUCED: whitespace-split `cfg!( test )` bypassed read_pool structural gate"
        );
        let inner_attr = format!(
            "mod r5_inner_test {{ #![cfg(test)] fn t() {{ let _ = strong_count(); }} }}\n{src}"
        );
        assert!(
            check_read_pool_production_invariants(&inner_attr).is_ok(),
            "G2-BUG-3 REPRODUCED: inner #![cfg(test)] triggered false positive in read_pool structural gate"
        );
    }
}

//! A slot covers opening, an outstanding loan and disposal. Only a successful
//! caller may return its reader for reuse. SQLite and user code run unlocked.
use std::{
    collections::VecDeque,
    sync::{Arc, Condvar, Mutex, MutexGuard, mpsc},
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
fn remaining(until: Instant, now: Instant) -> Option<Duration> {
    until.checked_duration_since(now).filter(|d| !d.is_zero())
}

type Job = Box<dyn FnOnce() + Send>;

pub(crate) struct Pool<T> {
    send: mpsc::SyncSender<Job>,
    receive: Arc<Mutex<mpsc::Receiver<Job>>>,
    capacity: usize,
    state: Mutex<State<T>>,
    ready: Condvar,
}

struct State<T> {
    idle: VecDeque<T>,
    // Includes openings and readers being discarded outside the mutex.
    occupied: usize,
    closed: bool,
    waiters: VecDeque<(usize, Instant)>,
    next: usize,
    workers: usize,
}

pub(crate) struct Request<'a, T> {
    pool: &'a Arc<Pool<T>>,
    ticket: usize,
    background: bool,
    deadline: Instant,
}

pub(crate) struct Slot<T> {
    pool: Arc<Pool<T>>,
    pub(crate) reader: Option<T>,
    returned: bool,
}

impl<T> Pool<T> {
    pub(crate) fn new(capacity: usize) -> Arc<Self> {
        let (send, receive) = mpsc::sync_channel(capacity);
        Arc::new(Self {
            send,
            receive: Arc::new(Mutex::new(receive)),
            capacity,
            state: Mutex::new(State {
                idle: VecDeque::with_capacity(capacity),
                occupied: 0,
                closed: false,
                waiters: VecDeque::with_capacity(2 * capacity),
                next: 0,
                workers: 0,
            }),
            ready: Condvar::new(),
        })
    }

    fn lock(&self) -> MutexGuard<'_, State<T>> {
        self.state.lock().unwrap_or_else(|p| p.into_inner())
    }

    pub(crate) fn request(self: &Arc<Self>, deadline: Instant) -> Result<Request<'_, T>, Failure> {
        let mut s = self.lock();
        if s.closed {
            return Err(Failure::Closed);
        }
        if s.waiters.len() == 2 * self.capacity || Instant::now() >= deadline {
            return Err(Failure::Busy);
        }
        let background = crate::ReadDeadline::is_background();
        if background && (s.occupied + 1 >= self.capacity || !s.waiters.is_empty()) {
            return Err(Failure::Busy);
        }
        let deadline = deadline.min(Instant::now() + Duration::from_millis(50));
        let ticket = s.next;
        s.next = s.next.wrapping_add(1);
        let pos = s.waiters.partition_point(|(_, d)| *d <= deadline);
        s.waiters.insert(pos, (ticket, deadline));
        Ok(Request {
            pool: self,
            ticket,
            deadline,
            background,
        })
    }

    pub(crate) fn check(&self) -> Result<(), Failure> {
        if self.lock().closed {
            Err(Failure::Closed)
        } else {
            Ok(())
        }
    }

    pub(crate) fn drained(&self) -> bool {
        let s = self.lock();
        s.closed && s.occupied == 0
    }

    pub(crate) fn close(&self) {
        let idle = {
            let mut s = self.lock();
            if s.closed {
                return;
            }
            s.closed = true;
            self.ready.notify_all();
            s.occupied += s.idle.len();
            std::mem::take(&mut s.idle)
        };
        let count = idle.len();
        drop(idle);
        self.lock().occupied -= count;
    }

    pub(crate) fn visit_idle(self: &Arc<Self>, mut visit: impl FnMut(&T)) {
        let mut slots = Vec::new();
        {
            let mut s = self.lock();
            while let Some(reader) = s.idle.pop_front() {
                s.occupied += 1;
                slots.push(Slot {
                    returned: false,
                    pool: self.clone(),
                    reader: Some(reader),
                });
            }
        }
        for slot in slots {
            visit(slot.reader.as_ref().unwrap());
            let _ = slot.recycle();
        }
    }
}

impl<'a, T> Request<'a, T> {
    pub(crate) fn wait(&self) -> Result<Slot<T>, Failure> {
        let mut s = self.pool.lock();
        loop {
            if s.closed {
                return Err(Failure::Closed);
            }
            let Some(left) = remaining(self.deadline, Instant::now()) else {
                drop(s);
                self.cancel();
                return Err(Failure::Busy);
            };
            if self.background && s.occupied + 1 >= self.pool.capacity {
                drop(s);
                self.cancel();
                return Err(Failure::Busy);
            }
            if s.waiters.front().map(|entry| entry.0) == Some(self.ticket)
                && s.occupied < self.pool.capacity
            {
                s.waiters.pop_front();
                s.occupied += 1;
                self.pool.ready.notify_all();
                return Ok(Slot {
                    returned: false,
                    pool: self.pool.clone(),
                    reader: s.idle.pop_front(),
                });
            }
            if !s.waiters.iter().any(|entry| entry.0 == self.ticket) {
                return Err(Failure::Cancelled);
            }
            s = self
                .pool
                .ready
                .wait_timeout(s, left)
                .unwrap_or_else(|p| p.into_inner())
                .0;
        }
    }

    pub(crate) fn cancel(&self) {
        let mut s = self.pool.lock();
        if let Some(pos) = s.waiters.iter().position(|entry| entry.0 == self.ticket) {
            s.waiters.remove(pos);
            self.pool.ready.notify_all();
        }
    }
}

impl<T> Drop for Request<'_, T> {
    fn drop(&mut self) {
        self.cancel();
    }
}

impl<T> Slot<T> {
    // Linearization point for successful delivery relative to close.
    pub(crate) fn recycle(self) -> Result<(), Failure> {
        self.recycle_until(None)
    }
    pub(crate) fn recycle_until(mut self, deadline: Option<Instant>) -> Result<(), Failure> {
        let mut s = self.pool.lock();
        if s.closed {
            return Err(Failure::Closed);
        }
        if deadline.is_some_and(|d| Instant::now() >= d) {
            return Err(Failure::Busy);
        }
        if let Some(reader) = self.reader.take() {
            s.idle.push_back(reader);
            s.occupied -= 1;
            self.returned = true;
            self.pool.ready.notify_all();
        }
        Ok(())
    }
}

impl<T> Drop for Slot<T> {
    fn drop(&mut self) {
        if self.returned {
            return;
        }
        drop(self.reader.take());
        let mut s = self.pool.lock();
        s.occupied -= 1;
        self.pool.ready.notify_all();
    }
}

// The queue above admits exactly one slot per job. The bounded mailbox only
// transfers those slots. It is never used for admission or a second wait.
impl<T: Send + 'static> Pool<T> {
    fn ensure_worker(&self) -> Result<(), Failure> {
        {
            let mut state = self.lock();
            if state.closed {
                return Err(Failure::Closed);
            }
            if state.workers >= state.occupied {
                return Ok(());
            }
            state.workers += 1;
        }
        // Keep only the receiver while idle. Dropping the last pool sender
        // wakes the workers even if no further jobs arrive.
        let receive = self.receive.clone();
        let spawn = std::thread::Builder::new()
            .name("peer-sqlite-reader".into())
            .spawn(move || {
                loop {
                    let next = receive.lock().unwrap_or_else(|e| e.into_inner()).recv();
                    let Ok(job) = next else { break };
                    job();
                }
            });
        if spawn.is_err() {
            self.lock().workers -= 1;
            return Err(Failure::Busy);
        }
        Ok(())
    }

    pub(crate) fn execute<R: Send + 'static>(
        self: &Arc<Self>,
        deadline: Instant,
        wait_until: Instant,
        run: impl FnOnce(Slot<T>) -> R + Send + 'static,
    ) -> Result<R, Failure> {
        #[cfg(test)]
        trace("deadline", deadline);
        let slot = self.request(wait_until.min(deadline))?.wait()?;
        self.ensure_worker()?;
        let result = Arc::new(Mutex::new(None));
        let reply = result.clone();
        let pool = self.clone();
        self.send
            .try_send(Box::new(move || {
                if Instant::now() >= deadline || pool.check().is_err() {
                    return;
                }
                let value = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| run(slot)));
                let state = pool.lock();
                if !state.closed && remaining(deadline, Instant::now()).is_some() {
                    *reply.lock().unwrap_or_else(|e| e.into_inner()) = Some(value);
                    pool.ready.notify_all();
                }
            }))
            .map_err(|_| Failure::Busy)?;
        let mut state = self.lock();
        loop {
            if state.closed {
                return Err(Failure::Closed);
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
            .ready
            .wait_timeout_while(self.lock(), Duration::from_secs(2), |s| s.occupied != 0)
            .unwrap();
        assert_eq!(state.occupied, 0);
    }
    #[cfg(test)]
    pub(crate) fn occupied(&self) -> usize {
        self.lock().occupied
    }
}

#[cfg(test)]
thread_local! {
    pub(crate) static TRACE: std::cell::RefCell<Vec<(&'static str, Instant)>>=const {std::cell::RefCell::new(Vec::new())};
}
#[cfg(test)]
fn trace(label: &'static str, at: Instant) {
    TRACE.with(|v| v.borrow_mut().push((label, at)));
}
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
    fn foreground_keeps_one_slot_and_shorter_waits_pass_longer_ones() {
        let pool = Pool::<usize>::new(3);
        let d = Instant::now() + Duration::from_secs(1);
        let _held = {
            let _background = crate::ReadDeadline::background(d);
            let _child = crate::ReadDeadline::enter(d);
            let slots = [
                pool.request(d).unwrap().wait().unwrap(),
                pool.request(d).unwrap().wait().unwrap(),
            ];
            assert!(matches!(pool.request(d), Err(Failure::Busy)));
            slots
        };
        let long = pool.request(d).unwrap();
        let short = pool
            .request(Instant::now() + Duration::from_millis(30))
            .unwrap();
        let third = short.wait().unwrap();
        drop(third);
        assert!(long.wait().is_ok());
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
            assert!(pool.lock().waiters.is_empty());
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
            let late = request().unwrap().wait().unwrap();
            assert_eq!(late.reader, Some(1));
            std::thread::scope(|scope| {
                let queued = request().unwrap();
                let waiter = scope.spawn(move || queued.wait());
                pool.close();
                pool.close();
                assert!(matches!(waiter.join().unwrap(), Err(Failure::Closed)));
            });
            assert_eq!(late.recycle(), Err(Failure::Closed));
            drop(held);
            assert!(matches!(request(), Err(Failure::Closed)));
            let state = pool.lock();
            assert_eq!(state.occupied, 0);
            assert!(state.idle.is_empty());
        }
    }
}

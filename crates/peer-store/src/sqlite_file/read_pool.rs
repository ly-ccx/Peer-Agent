//! A slot covers opening, an outstanding loan and disposal. Only a successful
//! caller may return its reader for reuse. SQLite and user code run unlocked.
use std::{
    collections::VecDeque,
    sync::{Condvar, Mutex, MutexGuard},
    time::{Duration, Instant},
};

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Failure {
    Closed,
    Busy,
    Cancelled,
}

pub(crate) struct Pool<T> {
    capacity: usize,
    state: Mutex<State<T>>,
    ready: Condvar,
}

struct State<T> {
    idle: VecDeque<T>,
    // Includes openings and readers being discarded outside the mutex.
    occupied: usize,
    closed: bool,
    waiters: VecDeque<usize>,
    next: usize,
}

pub(crate) struct Request<'a, T> {
    pool: &'a Pool<T>,
    ticket: usize,
    deadline: Instant,
}

pub(crate) struct Slot<'a, T> {
    pool: &'a Pool<T>,
    pub(crate) reader: Option<T>,
    returned: bool,
}

impl<T> Pool<T> {
    pub(crate) fn new(capacity: usize) -> Self {
        Self {
            capacity,
            state: Mutex::new(State {
                idle: VecDeque::with_capacity(capacity),
                occupied: 0,
                closed: false,
                waiters: VecDeque::with_capacity(2 * capacity),
                next: 0,
            }),
            ready: Condvar::new(),
        }
    }

    fn lock(&self) -> MutexGuard<'_, State<T>> {
        self.state.lock().unwrap_or_else(|p| p.into_inner())
    }

    pub(crate) fn request(&self, deadline: Instant) -> Result<Request<'_, T>, Failure> {
        let mut s = self.lock();
        if s.closed {
            return Err(Failure::Closed);
        }
        if s.waiters.len() == 2 * self.capacity || Instant::now() >= deadline {
            return Err(Failure::Busy);
        }
        let ticket = s.next;
        s.next = s.next.wrapping_add(1);
        s.waiters.push_back(ticket);
        Ok(Request {
            pool: self,
            ticket,
            deadline: deadline.min(Instant::now() + Duration::from_millis(50)),
        })
    }

    pub(crate) fn check(&self) -> Result<(), Failure> {
        if self.lock().closed {
            Err(Failure::Closed)
        } else {
            Ok(())
        }
    }

    pub(crate) fn close(&self) {
        let idle = {
            let mut s = self.lock();
            s.closed = true;
            self.ready.notify_all();
            std::mem::take(&mut s.idle)
        };
        drop(idle);
    }

    pub(crate) fn visit_idle(&self, mut visit: impl FnMut(&T)) {
        let mut slots = Vec::new();
        {
            let mut s = self.lock();
            while let Some(reader) = s.idle.pop_front() {
                s.occupied += 1;
                slots.push(Slot {
                    returned: false,
                    pool: self,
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
    pub(crate) fn wait(&self) -> Result<Slot<'a, T>, Failure> {
        let mut s = self.pool.lock();
        loop {
            if s.closed {
                return Err(Failure::Closed);
            }
            let Some(left) = self.deadline.checked_duration_since(Instant::now()) else {
                return Err(Failure::Busy);
            };
            if s.waiters.front().copied() == Some(self.ticket) && s.occupied < self.pool.capacity {
                s.waiters.pop_front();
                s.occupied += 1;
                self.pool.ready.notify_all();
                return Ok(Slot {
                    returned: false,
                    pool: self.pool,
                    reader: s.idle.pop_front(),
                });
            }
            if !s.waiters.contains(&self.ticket) {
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
        if let Some(pos) = s.waiters.iter().position(|id| *id == self.ticket) {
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

impl<T> Slot<'_, T> {
    // Linearization point for successful delivery relative to close.
    pub(crate) fn recycle(mut self) -> Result<(), Failure> {
        let mut s = self.pool.lock();
        if s.closed {
            return Err(Failure::Closed);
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

impl<T> Drop for Slot<'_, T> {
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

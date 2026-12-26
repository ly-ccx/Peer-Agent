//! A synchronous entry may only shorten an enclosing read's absolute limit.
//! No result, identity, permission or connection is thread-local. Across an
//! executor boundary the owner explicitly moves the absolute Instant.
use std::{
    cell::Cell,
    marker::PhantomData,
    rc::Rc,
    time::{Duration, Instant},
};

thread_local! { static BACKGROUND:Cell<bool>=const{Cell::new(false)}; static LIMIT:Cell<Option<Instant>>=const{ Cell::new(None) }; }

#[must_use]
pub struct ReadDeadline {
    previous: Option<Instant>,
    was_background: bool,
    _thread: PhantomData<Rc<()>>,
}
impl ReadDeadline {
    pub fn enter(until: Instant) -> Self {
        let until = Self::restrict(until);
        Self {
            previous: LIMIT.replace(Some(until)),
            was_background: BACKGROUND.get(),
            _thread: PhantomData,
        }
    }
    /// Ancillary refreshes cannot borrow the last foreground slot.
    pub fn background(until: Instant) -> Self {
        let guard = Self::enter(until);
        BACKGROUND.set(true);
        guard
    }
    pub(crate) fn is_background() -> bool {
        BACKGROUND.get()
    }
    pub fn restrict(until: Instant) -> Instant {
        LIMIT.get().map_or(until, |parent| parent.min(until))
    }
    pub fn after(time: Duration) -> Instant {
        Self::restrict(Instant::now() + time)
    }
    pub fn expired() -> bool {
        LIMIT.get().is_some_and(|until| Instant::now() >= until)
    }
}
impl Drop for ReadDeadline {
    fn drop(&mut self) {
        BACKGROUND.set(self.was_background);
        LIMIT.set(self.previous)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn nested_work_only_shortens_and_restores_on_exit() {
        let d = Instant::now() + Duration::from_secs(1);
        let _outer = ReadDeadline::enter(d);
        {
            let _inner = ReadDeadline::enter(Instant::now());
            assert!(ReadDeadline::expired());
            assert!(ReadDeadline::after(Duration::from_secs(5)) < d);
        }
        assert_eq!(ReadDeadline::after(Duration::from_secs(5)), d);
    }
}

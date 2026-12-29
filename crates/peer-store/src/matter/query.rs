//! Owned, closed read operations. A page pins the source, never a transaction
//! or a writer. A new operation gets a fresh snapshot even on the same page.
mod detail;
mod handoff;
mod inventory;
mod list;
pub use detail::DetailSnapshot;
mod messages;
mod pending;
mod plans;
mod review;
mod runs;
use super::*;
use crate::ReadDeadline;
use MatterStoreError as E;
use peer_protocol::memory::MemoryRef;
pub(super) use pending::Pending;
pub use review::ReviewSnapshot;
use std::{sync::Arc, time::Instant};
use v10::actor::{ActorError, ActorErrorKind, HeldPool, Loan, RoPool, RoutedPool};

fn unavailable(error: ActorError) -> E {
    match error.kind {
        ActorErrorKind::Busy | ActorErrorKind::Locked => E::Busy,
        ActorErrorKind::Schema(found) => E::Schema {
            found,
            supported: 10,
        },
        _ => E::Unavailable,
    }
}

#[derive(Clone)]
pub(super) struct ReadRequest {
    pool: HeldPool,
    pub(super) present: bool,
    pub(super) deadline: Instant,
}

enum RouteTarget {
    Held(HeldPool),
    Routed(RoutedPool),
}

impl RouteTarget {
    fn bounded_hold<T: Send + 'static, X: Send + 'static>(
        self,
        deadline: Instant,
        run: impl FnOnce(&mut Loan<'_>) -> Result<T, X> + Send + 'static,
    ) -> Result<Result<(T, HeldPool), X>, ActorError> {
        match self {
            Self::Held(pool) => pool.bounded_hold(deadline, run),
            Self::Routed(pool) => pool.bounded_hold(deadline, run),
        }
    }
}
fn budget() -> MatterStoreResult<()> {
    if ReadDeadline::expired() {
        return Err(E::Busy);
    }
    Ok(())
}
type Principal = Option<(Option<String>, Option<crate::files::FileIdentity>)>;
type MemoryCheck<X> = fn(&Path, &[MemoryRef]) -> Result<(), X>;

impl MatterStore {
    fn root(&self) -> MatterStoreResult<&Path> {
        self.path.parent().and_then(Path::parent).ok_or(E::Invalid)
    }

    fn present(&self, loan: &mut Loan<'_>) -> MatterStoreResult<bool> {
        budget()?;
        if database_identity(&self.path)?.is_none() {
            loan.confirm_missing().map_err(unavailable)?;
            return Ok(false);
        }
        self.admitted_path()?;
        loan.verify_source().map_err(unavailable)?;
        Ok(true)
    }

    fn route(&self) -> MatterStoreResult<(RouteTarget, Instant)> {
        let deadline = self.read_request.as_ref().map_or_else(
            || ReadDeadline::after(Duration::from_secs(5)),
            |r| ReadDeadline::restrict(r.deadline),
        );
        if Instant::now() >= deadline {
            return Err(E::Busy);
        }
        let target = match &self.read_request {
            Some(request) => RouteTarget::Held(request.pool.clone()),
            None => RouteTarget::Routed(
                RoPool::route_until(self.root()?, deadline).map_err(unavailable)?,
            ),
        };
        Ok((target, deadline))
    }
    pub fn begin_read_request(&mut self) -> MatterStoreResult<()> {
        self.read_request = Some(self.read_source()?);
        Ok(())
    }
    pub(super) fn read_source(&self) -> MatterStoreResult<ReadRequest> {
        let (target, deadline) = self.route()?;
        let store = self.clone();
        let (present, pool) = target
            .bounded_hold(deadline, move |loan| {
                store.present(loan).and_then(|present| {
                    if store
                        .read_request
                        .as_ref()
                        .is_some_and(|request| request.present != present)
                    {
                        return Err(E::Unavailable);
                    }
                    Ok(present)
                })
            })
            .map_err(unavailable)??;
        Ok(ReadRequest {
            pool,
            present,
            deadline,
        })
    }
    pub fn query<T: Send + 'static>(
        &self,
        scope: &str,
        query: MatterQuery<T>,
    ) -> MatterStoreResult<Option<T>> {
        self.execute::<T, E>(scope, query, None)
            .map(|(value, _)| value)
    }
    pub fn require<T: Send + 'static>(
        &self,
        scope: &str,
        query: MatterQuery<T>,
    ) -> MatterStoreResult<T> {
        self.query(scope, query)?.ok_or(E::NotFound)
    }

    /// Host governance sees only existing references and their home. No
    /// connection, application result or mutable state passes to this check.
    pub fn query_with_memory<T: Send + 'static, X: From<E> + Send + 'static>(
        &self,
        scope: &str,
        query: MatterQuery<T>,
        admit: MemoryCheck<X>,
    ) -> Result<Option<T>, X> {
        self.execute(scope, query, Some(admit))
            .map(|(value, _)| value)
    }
    /// Preserve this same in-flight dependency across an external projection.
    /// The receipt conveys neither a grant nor a fresh read of other media.
    pub fn project_with_memory<T: Send + 'static, X: From<E> + Send + 'static>(
        &self,
        scope: &str,
        query: MatterQuery<T>,
        admit: MemoryCheck<X>,
    ) -> Result<(Option<T>, ReadReceipt), X> {
        self.execute(scope, query, Some(admit))
    }

    fn principal(&self, scope: &str) -> MatterStoreResult<Principal> {
        let Some(lookup) = self.registration else {
            return Ok(None);
        };
        let home = self.root()?;
        if !crate::valid_id(scope, true) {
            return Err(E::Invalid);
        }
        let path = home.join("projects").join(scope).join("profile.json");
        let identity = || crate::files::raw_identity(&path).map_err(|_| E::Unavailable);
        let before = identity()?;
        let bot = lookup(home, scope);
        if identity()? != before || bot.is_none() && before.is_some() {
            return Err(E::Unavailable);
        }
        Ok(Some((bot, before)))
    }
    fn execute<T: Send + 'static, X: From<E> + Send + 'static>(
        &self,
        scope: &str,
        query: MatterQuery<T>,
        admit: Option<MemoryCheck<X>>,
    ) -> Result<(Option<T>, ReadReceipt), X> {
        let (target, deadline) = self.route()?;
        let store = self.clone();
        let scope = scope.to_string();
        #[cfg(test)]
        let hook = HOOK.take();
        let ((value, ticket), pool) = target
            .bounded_hold(deadline, move |loan| {
                let run = || -> Result<_, X> {
                    #[cfg(test)]
                    if let Some(f) = &hook {
                        f("source");
                    }
                    let present = store.present(loan)?;
                    if store
                        .read_request
                        .as_ref()
                        .is_some_and(|request| request.present != present)
                    {
                        return Err(E::Unavailable.into());
                    }
                    if !present {
                        #[cfg(test)]
                        if let Some(f) = &hook {
                            f("missing");
                        }
                        budget()?;
                        if store.present(loan)? {
                            return Err(E::Unavailable.into());
                        }
                        return Ok((None, pending::Ticket::Missing));
                    }
                    budget()?;
                    #[cfg(test)]
                    if let Some(f) = &hook {
                        f("registration");
                    }
                    let principal = store
                        .principal(&scope)
                        .inspect_err(|_| loan.registrations().invalidate(&scope))?;
                    let ticket = loan.registrations().observe(&scope, &principal)?;
                    let missing = matches!(principal, Some((None, _)));
                    let bot = principal.as_ref().and_then(|(id, _)| id.clone());
                    let mut refs = None;
                    if let Some(check) = admit
                        && !missing
                    {
                        budget()?;
                        let found = loan
                            .scoped(bot.clone(), |db| {
                                erasure::check_pending(db)?;
                                MatterRead {
                                    scope: &scope,
                                    db,
                                    version: 10,
                                }
                                .memory_refs()
                            })
                            .map_err(unavailable)??;
                        budget()?;
                        #[cfg(test)]
                        if let Some(f) = &hook {
                            f("before_memory");
                        }
                        check(store.root()?, &found)?;
                        refs = Some(found);
                    }
                    budget()?;
                    let result = loan
                        .scoped(bot, |db| {
                            erasure::check_pending(db)?;
                            if missing {
                                return Ok(None);
                            }
                            let read = MatterRead {
                                scope: &scope,
                                db,
                                version: 10,
                            };
                            if let Some(expected) = &refs
                                && read.memory_refs()? != *expected
                            {
                                return Err(E::Unavailable);
                            }
                            (query.0)(&read).map(Some)
                        })
                        .map_err(unavailable)??;
                    #[cfg(test)]
                    if let Some(f) = &hook {
                        f("after_sql");
                    }
                    budget()?;
                    if let (Some(check), Some(found)) = (admit, refs) {
                        #[cfg(test)]
                        if let Some(f) = &hook {
                            f("before_memory");
                        }
                        check(store.root()?, &found)?;
                    }
                    budget()?;
                    #[cfg(test)]
                    if let Some(f) = &hook {
                        f("after_memory");
                    }
                    let current = store
                        .principal(&scope)
                        .inspect_err(|_| loan.registrations().invalidate(&scope))?;
                    if principal != current {
                        loan.registrations().invalidate(&scope);
                        return Err(E::Unavailable.into());
                    }
                    if !store.present(loan)? {
                        return Err(E::Unavailable.into());
                    }
                    budget()?;
                    #[cfg(test)]
                    if let Some(f) = &hook {
                        f("verified");
                    }
                    Ok((result, ticket))
                };
                run()
            })
            .map_err(unavailable)??;
        #[cfg(test)]
        if let Some(hook) = AT_RECEIPT.take() {
            hook();
        }
        pool.registrations.accept(&pool, &ticket, deadline)?;
        #[cfg(test)]
        if let Some(hook) = AFTER_ADOPTION.take() {
            hook();
        }
        Ok((
            value,
            ReadReceipt {
                pool,
                ticket,
                deadline,
            },
        ))
    }
}

#[must_use]
pub struct ReadReceipt {
    pool: HeldPool,
    ticket: pending::Ticket,
    deadline: Instant,
}
impl ReadReceipt {
    pub fn adopt<T>(self, value: T) -> MatterStoreResult<T> {
        self.pool.registrations.accept(
            &self.pool,
            &self.ticket,
            ReadDeadline::restrict(self.deadline),
        )?;
        Ok(value)
    }
}
#[cfg(test)]
thread_local! {static AFTER_ADOPTION:std::cell::Cell<Option<Box<dyn FnOnce()>>>=const {std::cell::Cell::new(None)}; static AT_RECEIPT:std::cell::Cell<Option<Box<dyn FnOnce()>>>=const {std::cell::Cell::new(None)};}
#[cfg(test)]
type Probe = Box<dyn Fn(&str) + Send>;
#[cfg(test)]
thread_local! { static HOOK: std::cell::Cell<Option<Probe>>=const{std::cell::Cell::new(None)}; }

type ReadOperation<T> = dyn FnOnce(&MatterRead<'_>) -> MatterStoreResult<T> + Send;
pub struct MatterQuery<T>(Box<ReadOperation<T>>);
impl<T: Send + 'static> MatterQuery<T> {
    /// Validate the identical scoped projection inside a command's snapshot.
    pub(super) fn in_snapshot(self, read: &MatterRead<'_>) -> MatterStoreResult<T> {
        (self.0)(read)
    }

    pub(super) fn new(
        op: impl FnOnce(&MatterRead<'_>) -> MatterStoreResult<T> + Send + 'static,
    ) -> Self {
        Self(Box::new(op))
    }
    /// All components see the same committed version, caller and erasure check.
    pub fn and<U: Send + 'static>(self, other: MatterQuery<U>) -> MatterQuery<(T, U)> {
        MatterQuery::new(move |r| Ok(((self.0)(r)?, (other.0)(r)?)))
    }
}

impl MatterQuery<Value> {
    pub fn get(id: &str) -> Self {
        let id = id.to_owned();
        Self::new(move |r| r.get(&id))
    }
}
impl MatterQuery<String> {
    pub fn registered_logical(bot: &str) -> Self {
        let bot = bot.to_owned();
        Self::new(move |r| r.registered_logical(&bot))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn page_pins_no_writer_and_binds_only_the_registered_principal() {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path();
        let mut missing = MatterStore::new(home);
        missing.begin_read_request().unwrap();
        {
            let _limit = ReadDeadline::enter(Instant::now());
            assert!(matches!(
                missing.query_with_memory(
                    "ws",
                    MatterQuery::registered_logical("absent"),
                    |_, _| Ok::<_, E>(())
                ),
                Err(E::Busy)
            ));
        }
        assert!(matches!(
            missing.query("ws", MatterQuery::get("missing")),
            Ok(None)
        ));
        assert!(!home.join(MATTER_DATABASE).exists());
        let mut registered = super::super::tests::live(home, &["ws"]);
        assert!(matches!(
            missing.query("ws", MatterQuery::get("missing")),
            Err(E::Unavailable)
        ));
        registered.begin_read_request().unwrap();
        let caller = || {
            MatterQuery::new(|r| {
                assert!(r.db.is_readonly("main")?);
                Ok(r.db
                    .query_row("SELECT count(*) FROM temp.caller", [], |r| {
                        r.get::<_, u64>(0)
                    })?)
            })
        };
        let unbound = MatterStore::new(home);
        let unknown = MatterStore::new(home).with_registration(|_, _| None);
        for _ in 0..7 {
            assert!(matches!(registered.require("ws", caller()), Ok(1)));
            assert!(matches!(unbound.require("ws", caller()), Ok(0)));
            assert!(matches!(unknown.query("ws", caller()), Ok(None)));
        }
        let writer = Connection::open(home.join(MATTER_DATABASE)).unwrap();
        writer
            .execute(
                "INSERT INTO matter_memory_erasures VALUES(x'11','pending',0)",
                [],
            )
            .unwrap();
        assert!(matches!(
            unknown.query("ws", caller()),
            Err(E::ErasurePending)
        ));
        assert!(matches!(
            registered.query("ws", caller()),
            Err(E::ErasurePending)
        ));
    }

    #[test]
    fn deadline_does_not_wait_for_a_borrowed_projection_to_return() {
        let temp = tempfile::tempdir().unwrap();
        let mut store = super::super::tests::live(temp.path(), &["ws"]);
        store.begin_read_request().unwrap();
        let (started, entered) = std::sync::mpsc::channel();
        let (release, waiting) = std::sync::mpsc::channel();
        let q = MatterQuery::new(move |view| {
            let n = view.counts()?;
            started.send(()).unwrap();
            waiting.recv_timeout(Duration::from_secs(3)).unwrap();
            Ok(n)
        });
        let now = Instant::now();
        let deadline = now + Duration::from_millis(120);
        let guard = ReadDeadline::enter(deadline);
        assert!(matches!(store.require("ws", q), Err(E::Busy)));
        drop(guard);
        entered.try_recv().unwrap();
        let returned = Instant::now();
        assert!(returned >= deadline);
        assert!(returned < deadline + Duration::from_secs(1));
        release.send(()).unwrap();
        assert!(matches!(
            store.require("ws", MatterQuery::new(|r| r.counts())),
            Ok((0, 0))
        ));
        eprintln!(
            "scope request limit=120ms return={:?} release after return",
            returned - now
        );
    }

    #[test]
    fn source_registration_governance_and_missing_reads_end_before_slot_release() {
        for stage in [
            "source",
            "registration",
            "before_memory",
            "after_sql",
            "after_memory",
            "verified",
            "missing",
        ] {
            let temp = tempfile::tempdir().unwrap();
            let store = if stage == "missing" {
                MatterStore::new(temp.path())
            } else {
                super::super::tests::live(temp.path(), &["ws"])
            };
            let pool = RoPool::route(temp.path()).unwrap();
            let (ready, entered) = std::sync::mpsc::channel();
            let (release, gate) = std::sync::mpsc::channel();
            let caller = std::thread::current().id();
            HOOK.set(Some(Box::new(move |at| {
                if at == stage {
                    assert_ne!(caller, std::thread::current().id());
                    ready.send(Instant::now()).unwrap();
                    gate.recv_timeout(Duration::from_secs(3)).unwrap();
                }
            })));
            let start = Instant::now();
            let deadline = start + Duration::from_millis(120);
            let bound = ReadDeadline::enter(deadline);
            let result =
                store.query_with_memory("ws", MatterQuery::open_matters(), |_, _| Ok::<_, E>(()));
            let returned = Instant::now();
            drop(bound);
            assert!(matches!(result, Err(E::Busy)), "{stage}: {result:?}");
            let reached = entered.try_recv().unwrap();
            assert!(reached < deadline && returned >= deadline);
            assert_eq!(pool.occupied(), 1);
            let released = Instant::now();
            release.send(()).unwrap();
            pool.await_return();
            let recovered = Instant::now();
            assert_eq!(pool.occupied(), 0);
            let next = store.query("ws", MatterQuery::open_matters()).unwrap();
            assert_eq!(next.is_none(), stage == "missing");
            assert_eq!(store.path.exists(), stage != "missing");
            eprintln!(
                "stage={stage} start=0 reached={:?} D={:?} return={:?} release={:?} recovered={:?} peak=1 next_ok=true",
                reached - start,
                deadline - start,
                returned - start,
                released - start,
                recovered - start
            );
        }
    }
    #[test]
    fn expired_requests_do_not_start_another_source_probe() {
        let temp = tempfile::tempdir().unwrap();
        let store = MatterStore::new(temp.path());
        let guard = ReadDeadline::enter(Instant::now());
        HOOK.set(Some(Box::new(|_| panic!("expired probe"))));
        assert!(matches!(
            store.query("ws", MatterQuery::open_matters()),
            Err(E::Busy)
        ));
        drop(guard);
        assert!(HOOK.take().is_some());
        assert!(!store.path.exists());
    }

    #[test]
    fn adoption_rejects_an_expired_or_invalidated_registration_only_in_its_scope() {
        use std::sync::atomic::{AtomicBool, Ordering};
        static GONE: AtomicBool = AtomicBool::new(false);
        let root = tempfile::tempdir().unwrap();
        const BOT: &str = "a9b31a2e-96eb-45cc-959f-c496ed78c292";
        let store =
            super::super::tests::live(root.path(), &["ws", "other"]).with_registration(|_, s| {
                (s == "other" || !GONE.load(Ordering::Acquire)).then(|| BOT.to_string())
            });
        let query = || MatterQuery::registered_logical(BOT);
        let id = store.require("ws", query()).unwrap();
        for mode in ["same", "different", "expired", "accepted", "revoked"] {
            let (ready, received) = std::sync::mpsc::channel();
            let (release, hold) = std::sync::mpsc::channel();
            let start = Instant::now();
            let until = start
                + Duration::from_millis(if matches!(mode, "expired" | "accepted") {
                    30
                } else {
                    2000
                });
            let a = store.clone();
            let first = std::thread::spawn(move || {
                let _limit = ReadDeadline::enter(until);
                (if mode == "accepted" {
                    &AFTER_ADOPTION
                } else {
                    &AT_RECEIPT
                })
                .set(Some(Box::new(move || {
                    ready.send(Instant::now()).unwrap();
                    hold.recv_timeout(Duration::from_secs(3)).unwrap();
                })));
                a.require("ws", MatterQuery::registered_logical(BOT))
            });
            let done = received.recv_timeout(Duration::from_secs(3)).unwrap();
            assert!(done < until);
            match mode {
                "revoked" => {
                    GONE.store(true, Ordering::Release);
                    assert!(matches!(store.query("ws", query()), Ok(None)));
                    GONE.store(false, Ordering::Release);
                }
                "different" => {
                    store.require("other", query()).unwrap();
                }
                "same" => {
                    assert_eq!(store.require("ws", query()).unwrap(), id);
                }
                _ => std::thread::sleep(Duration::from_millis(120)),
            }
            release.send(()).unwrap();
            let receipt = first.join().unwrap();
            eprintln!(
                "adopt {mode} start=0 ready={:?} D={:?} receipt={:?} result={receipt:?}",
                done - start,
                until - start,
                start.elapsed()
            );
            match mode {
                "revoked" => assert!(matches!(receipt, Err(E::Unavailable))),
                "expired" => assert!(matches!(receipt, Err(E::Busy))),
                _ => assert_eq!(receipt.unwrap(), id),
            }
            assert_eq!(store.require("ws", query()).unwrap(), id);
        }
    }

    #[test]
    fn delayed_projection_retains_only_its_actual_registration_dependencies() {
        use std::sync::atomic::{AtomicBool, Ordering};
        static GONE: AtomicBool = AtomicBool::new(false);
        const BOT: &str = "a9b31a2e-96eb-45cc-959f-c496ed78c292";
        let root = tempfile::tempdir().unwrap();
        let store =
            super::super::tests::live(root.path(), &["ws", "other"]).with_registration(|_, s| {
                (s == "other" || !GONE.load(Ordering::Acquire)).then(|| BOT.to_string())
            });
        let prepare = |scope: &str| {
            store
                .project_with_memory(scope, MatterQuery::registered_logical(BOT), |_, _| {
                    Ok::<_, E>(())
                })
                .unwrap()
        };
        let inventory = || {
            store.inventory(
                true,
                MatterQuery::new(|r| {
                    assert!(r.db.is_readonly("main")?);
                    Ok(["ws", "other"]
                        .map(|s| (s.to_owned(), BOT.to_owned(), s.to_owned()))
                        .to_vec())
                }),
                Ok,
            )
        };
        let (a, first) = prepare("ws");
        let (b, other) = prepare("other");
        let (_, equal) = prepare("ws");
        assert_eq!(inventory().unwrap(), ["ws", "other"]);
        equal.adopt(()).unwrap();
        GONE.store(true, Ordering::Release);
        assert_eq!(inventory().unwrap(), ["other"]);
        assert!(matches!(first.adopt(a), Err(E::Unavailable)));
        assert!(other.adopt(b).unwrap().is_some());
        GONE.store(false, Ordering::Release);
        let (row, proof) = prepare("ws");
        let _late = ReadDeadline::enter(Instant::now());
        assert!(matches!(proof.adopt(row), Err(E::Busy)));
    }
    #[test]
    fn registered_ordinary_read_has_no_borrowed_fallback() {
        for (src, old) in [
            (include_str!("../matter.rs"), "pub fn read<T,"),
            (include_str!("v10/actor.rs"), "fn read_compat_existing"),
            (include_str!("v10/preparation.rs"), "self.kernel()?"),
        ] {
            assert!(!src.contains(old), "restored bypass: {old}");
        }
    }
}

//! Owned, closed read operations. A page pins the source, never a transaction
//! or a writer. A new operation gets a fresh snapshot even on the same page.
mod plans;
use super::*;
use crate::ReadDeadline;
use MatterStoreError as E;
use peer_protocol::memory::MemoryRef;
use std::{sync::Arc, time::Instant};
use v10::actor::{ActorError, ActorErrorKind, RoPool};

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
    identity: Option<DatabaseIdentity>,
    pub(super) pool: Option<Arc<RoPool>>,
    pub(super) deadline: Instant,
}
impl ReadRequest {
    pub(super) fn check(&self, store: &MatterStore) -> MatterStoreResult<()> {
        if database_identity(&store.path)? != self.identity {
            return Err(E::Unavailable);
        }
        if let Some(pool) = &self.pool {
            store.admitted_path()?;
            pool.verify().map_err(unavailable)?;
        }
        if Instant::now() >= self.deadline {
            return Err(E::Busy);
        }
        Ok(())
    }
}
impl MatterStore {
    pub fn begin_read_request(&mut self) -> MatterStoreResult<()> {
        self.read_request = Some(self.capture_source()?);
        Ok(())
    }
    fn capture_source(&self) -> MatterStoreResult<ReadRequest> {
        let deadline = ReadDeadline::after(Duration::from_secs(5));
        if Instant::now() >= deadline {
            return Err(E::Busy);
        }
        let identity = database_identity(&self.path)?;
        let pool = if identity.is_some() {
            Some(
                RoPool::existing(
                    self.path
                        .parent()
                        .and_then(Path::parent)
                        .ok_or(E::Invalid)?,
                )
                .map_err(unavailable)?,
            )
        } else {
            None
        };
        let request = ReadRequest {
            identity,
            pool,
            deadline,
        };
        request.check(self)?;
        Ok(request)
    }
    pub(super) fn read_source(&self) -> MatterStoreResult<ReadRequest> {
        let Some(mut request) = self.read_request.clone() else {
            return self.capture_source();
        };
        request.deadline = ReadDeadline::restrict(request.deadline);
        request.check(self)?;
        Ok(request)
    }
    pub fn query<T: Send + 'static>(
        &self,
        scope: &str,
        query: MatterQuery<T>,
    ) -> MatterStoreResult<Option<T>> {
        Observation::start(self, scope)?.run(query)
    }
    pub fn require<T: Send + 'static>(
        &self,
        scope: &str,
        query: MatterQuery<T>,
    ) -> MatterStoreResult<T> {
        self.query(scope, query)?.ok_or(E::NotFound)
    }
    /// Governance runs outside a Matter loan. Check the exact references again
    /// in the payload transaction so a concurrent link cannot escape admission.
    pub fn memory_observation<'a>(
        &'a self,
        scope: &str,
    ) -> MatterStoreResult<MemoryObservation<'a>> {
        let observation = Observation::start(self, scope)?;
        let refs = observation.run(MatterQuery::new(|r| r.memory_refs()))?;
        Ok(MemoryObservation { observation, refs })
    }
}

struct Observation<'a> {
    store: &'a MatterStore,
    request: ReadRequest,
    scope: String,
    registration: Option<Option<String>>,
}
impl<'a> Observation<'a> {
    fn start(store: &'a MatterStore, scope: &str) -> MatterStoreResult<Self> {
        let request = store.read_source()?;
        let home = store
            .path
            .parent()
            .and_then(Path::parent)
            .ok_or(E::Invalid)?;
        let registration = request
            .pool
            .as_ref()
            .and_then(|_| store.registration.map(|f| f(home, scope)));
        Ok(Self {
            store,
            request,
            scope: scope.to_owned(),
            registration,
        })
    }
    fn run<T: Send + 'static>(&self, query: MatterQuery<T>) -> MatterStoreResult<Option<T>> {
        let Some(pool) = &self.request.pool else {
            self.request.check(self.store)?;
            return Ok(None);
        };
        let scope = self.scope.clone();
        let missing = self.registration == Some(None);
        let deadline = ReadDeadline::restrict(self.request.deadline);
        let result = pool
            .scoped(deadline, self.registration.clone().flatten(), move |db| {
                erasure::check_pending(db)?;
                if missing {
                    return Ok(None);
                }
                (query.0)(&MatterRead {
                    scope: &scope,
                    db,
                    version: 10,
                })
                .map(Some)
            })
            .map_err(unavailable)??;
        let home = self
            .store
            .path
            .parent()
            .and_then(Path::parent)
            .ok_or(E::Invalid)?;
        if self.registration != self.store.registration.map(|f| f(home, &self.scope)) {
            return Err(E::Unavailable);
        }
        self.request.check(self.store)?;
        if Instant::now() >= deadline {
            return Err(E::Busy);
        }
        Ok(result)
    }
}

pub struct MemoryObservation<'a> {
    observation: Observation<'a>,
    refs: Option<Vec<MemoryRef>>,
}
impl MemoryObservation<'_> {
    pub fn references(&self) -> &[MemoryRef] {
        self.refs.as_deref().unwrap_or_default()
    }
    pub fn query<T: Send + 'static>(self, query: MatterQuery<T>) -> MatterStoreResult<Option<T>> {
        let Some(refs) = self.refs else {
            self.observation.request.check(self.observation.store)?;
            return Ok(None);
        };
        self.observation.run(MatterQuery::new(move |r| {
            if r.memory_refs()? != refs {
                return Err(E::Unavailable);
            }
            (query.0)(r)
        }))
    }
}

type ReadOperation<T> = dyn FnOnce(&MatterRead<'_>) -> MatterStoreResult<T> + Send;
pub struct MatterQuery<T>(Box<ReadOperation<T>>);
impl<T: Send + 'static> MatterQuery<T> {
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
}

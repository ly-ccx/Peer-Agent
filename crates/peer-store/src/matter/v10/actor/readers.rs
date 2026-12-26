//! A shared pool for one live database. Hold the cutover guard for the full
//! lifetime of each handle, including outstanding loans after shutdown.
use super::*;
use crate::sqlite_file::{
    database_identity,
    read_pool::{Failure, Pool, Slot},
};
use std::time::Instant;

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
fn unavailable(error: Failure) -> ActorError {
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
}

pub(in crate::matter) struct RoPool {
    pub(super) path: PathBuf,
    pub(super) source: Source,
    slots: Arc<Pool<Reader>>,
    pub(super) prior: Mutex<Weak<LogicalMap>>,
}

type Pools = HashMap<(u64, u64), Weak<RoPool>>;
static POOLS: LazyLock<Mutex<Pools>> = LazyLock::new(Default::default);

impl RoPool {
    pub(in crate::matter) fn existing(home: &Path) -> Result<Arc<Self>, ActorError> {
        let path = home.join(super::super::super::MATTER_DATABASE);
        let source = Source::capture(&path)?;
        let mut pools = POOLS.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(pool) = pools.get(&source.db).and_then(Weak::upgrade) {
            if pool.source != source {
                return Err(changed());
            }
            if !pool.slots.drained() {
                pool.slots.check().map_err(unavailable)?;
                return Ok(pool);
            }
        }
        pools.retain(|_, p| p.strong_count() != 0);
        let pool = Arc::new(Self {
            path,
            source,
            slots: Pool::new(RO_POOL_SIZE),
            prior: Mutex::default(),
        });
        pools.insert(source.db, Arc::downgrade(&pool));
        Ok(pool)
    }

    #[cfg(test)]
    pub(super) fn await_return(&self) {
        self.slots.await_return()
    }
    #[cfg(test)]
    pub(super) fn occupied(&self) -> usize {
        self.slots.occupied()
    }

    pub(super) fn close(&self) {
        self.slots.close();
    }

    pub(super) fn verify_source(&self) -> Result<(), ActorError> {
        if let Err(error) = self.source.verify(&self.path) {
            self.close();
            return Err(error);
        }
        Ok(())
    }

    pub(in crate::matter) fn verify(&self) -> Result<(), ActorError> {
        self.verify_source()?;
        self.slots.check().map_err(unavailable)
    }

    pub(super) fn shrink_idle(&self) {
        self.slots.visit_idle(|k| {
            let _ = k.kernel.db.execute_batch("PRAGMA shrink_memory;");
        });
    }

    pub(in crate::matter::v10) fn run<T: Send + 'static>(
        self: &Arc<Self>,
        deadline: Instant,
        f: impl FnOnce(&MatterKernelV10) -> Result<T, ActorError> + Send + 'static,
    ) -> Result<T, ActorError> {
        self.run_with(
            deadline,
            deadline.min(Instant::now() + Duration::from_millis(50)),
            false,
            f,
        )
    }

    pub(super) fn run_with<T: Send + 'static>(
        self: &Arc<Self>,
        deadline: Instant,
        wait_until: Instant,
        compat: bool,
        f: impl FnOnce(&MatterKernelV10) -> Result<T, ActorError> + Send + 'static,
    ) -> Result<T, ActorError> {
        let pool = self.clone();
        self.slots
            .execute(deadline, wait_until, move |slot| {
                pool.read_slot(slot, deadline, wait_until, compat, f)
            })
            .map_err(unavailable)?
    }
    fn read_slot<T>(
        &self,
        mut slot: Slot<Reader>,
        deadline: Instant,
        wait_until: Instant,
        compat: bool,
        f: impl FnOnce(&MatterKernelV10) -> Result<T, ActorError>,
    ) -> Result<T, ActorError> {
        self.verify()?;
        if slot.reader.is_none() {
            let home = self
                .path
                .parent()
                .and_then(Path::parent)
                .ok_or_else(changed)?;
            let k = MatterKernelV10::open_readonly_until(home, deadline, wait_until)
                .map_err(ActorError::from_kernel)?;

            self.verify()?;
            slot.reader = Some(Reader {
                kernel: k,
                compat: false,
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
        self.verify()?;
        if Instant::now() >= deadline {
            return Err(unavailable(Failure::Busy));
        }
        slot.recycle_until(Some(deadline)).map_err(unavailable)?;
        Ok(result)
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

impl RoPool {
    // Bind the temporary caller inside the same read transaction and always
    // roll it back. A failed cleanup quarantines the physical connection.
    pub(in crate::matter) fn scoped<T: Send + 'static>(
        self: &Arc<Self>,
        deadline: Instant,
        bot: Option<String>,
        query: impl FnOnce(&Connection) -> T + Send + 'static,
    ) -> Result<T, ActorError> {
        let wait = deadline.min(Instant::now() + Duration::from_millis(50));
        self.run_with(deadline, wait, true, move |kernel| {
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
        })
    }

    pub(super) fn compat<T>(
        &self,
        bot: Option<&str>,
        f: impl FnOnce(&Connection) -> Result<T, ActorError>,
    ) -> Result<T, ActorError> {
        let deadline = crate::ReadDeadline::after(Duration::from_secs(5));
        let wait_until = deadline.min(Instant::now() + Duration::from_millis(50));
        let slot = self
            .slots
            .request(wait_until)
            .and_then(|r| r.wait())
            .map_err(unavailable)?;
        self.read_slot(slot, deadline, wait_until, true, |k| {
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
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn warm_observations_recheck_format_and_failed_openings_release_slots() {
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
    }

    #[test]
    fn isolated_caller_unwind_and_close_during_read() {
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
    }

    #[test]
    #[cfg(unix)]
    fn root_replacement_fences_cached_owner_and_returning_loan() {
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
    }
}

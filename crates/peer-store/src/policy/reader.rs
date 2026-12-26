//! Reuse only connections, prepared statements and byte-verified profile parses.
//! The profile brackets the SQLite snapshot. A changed source cannot authorize.
use super::*;
use crate::sqlite_file::{
    database_identity, main_file_stamp,
    read_pool::{Pool, Slot},
};
use std::{
    collections::HashMap,
    sync::{Arc, LazyLock, Mutex},
    time::Instant,
};

type Key = (u64, u64);
struct Reader {
    db: Connection,
    id: Key,
    stamp: (u64, u128),
    schema: Option<i64>,
    profiles: HashMap<String, ProfileSource>,
}
type Readers = Arc<Pool<Reader>>;
static READERS: LazyLock<Mutex<HashMap<PathBuf, Readers>>> = LazyLock::new(Default::default);

fn readers(path: &Path) -> Result<Readers, StoreError> {
    let mut pools = READERS.lock().map_err(|_| StoreError::PolicyUnavailable)?;
    let key = path.to_owned();
    if let Some(pool) = pools.get(&key) {
        return Ok(pool.clone());
    }
    // Never evict an outstanding reservation or close SQLite under the map lock.
    let retired = if pools.len() >= 64 {
        let old = pools
            .iter()
            .find(|(_, p)| Arc::strong_count(p) == 1)
            .map(|(k, _)| k.clone())
            .ok_or(StoreError::LockBusy)?;
        pools.remove(&old)
    } else {
        None
    };
    let pool = Pool::new(4);
    pools.insert(key, pool.clone());
    drop(pools);
    if let Some(old) = retired {
        old.close();
    }
    Ok(pool)
}

pub(super) fn shrink() {
    let pools: Vec<_> = READERS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .values()
        .cloned()
        .collect();
    for pool in pools {
        pool.visit_idle(|r| {
            let _ = r.db.execute_batch("PRAGMA shrink_memory;");
        });
    }
}

impl Reader {
    fn current(&mut self, workspace: &str) -> Result<BotAccessPolicy, StoreError> {
        let tx = self.db.transaction().map_err(policy_sql_error)?;
        let schema = tx
            .prepare_cached("PRAGMA main.schema_version")
            .map_err(policy_sql_error)?
            .query_row([], |r| r.get::<_, i64>(0))
            .map_err(policy_sql_error)?;
        if self.schema != Some(schema) {
            initialize::require_initialized(&tx)?;
            self.schema = Some(schema);
        } else {
            // Neither the user version nor the migration row is a schema cookie.
            let version = tx
                .prepare_cached("PRAGMA main.user_version")
                .map_err(policy_sql_error)?
                .query_row([], |r| r.get::<_, i64>(0))
                .map_err(policy_sql_error)?;
            let marker = tx
                .prepare_cached("SELECT value FROM main.access_meta WHERE key='migrated'")
                .map_err(policy_sql_error)?
                .query_row([], |r| r.get::<_, String>(0))
                .map_err(policy_sql_error)?;
            if version != 1 || marker != "1" {
                return Err(StoreError::PolicyUnavailable);
            }
        }
        let policy = current(&tx, workspace)?;
        tx.commit().map_err(policy_sql_error)?;
        Ok(policy)
    }
}

impl PolicyStore {
    pub(super) fn observe(&self, workspace: &str) -> Result<BotAccessPolicy, StoreError> {
        let deadline = crate::ReadDeadline::after(Duration::from_millis(50));
        let path = self.home.join("project-runtime/bot-access.sqlite");
        let pool = readers(&path)?;
        let owned = Self::new(&self.home);
        let workspace = workspace.to_owned();
        pool.execute(deadline, deadline, move |slot| {
            owned.observe_slot(slot, &workspace, path, deadline)
        })
        .map_err(|_| StoreError::LockBusy)?
    }
    fn observe_slot(
        &self,
        mut slot: Slot<Reader>,
        workspace: &str,
        path: PathBuf,
        deadline: Instant,
    ) -> Result<BotAccessPolicy, StoreError> {
        let Some(id) = database_identity(&path) else {
            self.profile_source(workspace)?;
            return Err(StoreError::PolicyUnavailable);
        };
        if slot.reader.as_ref().is_some_and(|old| old.id != id) {
            drop(slot.reader.take());
        }
        let profile = self.profile_document(
            workspace,
            slot.reader.as_ref().and_then(|r| r.profiles.get(workspace)),
        )?;
        let stamp = main_file_stamp(&path).ok_or(StoreError::PolicyUnavailable)?;
        if slot.reader.as_ref().is_none_or(|r| r.stamp != stamp) {
            drop(slot.reader.take());
            let file = crate::sqlite_file::SqliteFile::existing(&path).map_err(sqlite_error)?;
            let db = file
                .open_policy_read(deadline.saturating_duration_since(Instant::now()))
                .map_err(sqlite_error)?;
            if database_identity(&path) != Some(id) {
                return Err(StoreError::VersionChanged);
            }
            slot.reader = Some(Reader {
                db,
                id,
                stamp,
                schema: None,
                profiles: HashMap::new(),
            });
        }
        if Instant::now() >= deadline {
            return Err(StoreError::LockBusy);
        }
        let reader = slot.reader.as_mut().ok_or(StoreError::PolicyUnavailable)?;
        reader
            .db
            .busy_timeout(deadline.saturating_duration_since(Instant::now()))
            .map_err(policy_sql_error)?;
        reader
            .db
            .progress_handler(256, Some(move || Instant::now() >= deadline));
        let result = reader.current(workspace);
        reader.db.progress_handler(0, None::<fn() -> bool>);
        let policy = match result {
            Ok(policy) => policy,
            Err(error) => {
                if error == StoreError::PolicyUnavailable {
                    crate::sqlite_file::invalidate_quick_check(&path);
                }
                return Err(error);
            }
        };
        if policy.conversation_id != profile.conversation {
            return Err(StoreError::OutOfScope);
        }
        profile.check()?;
        if database_identity(&path) != Some(id) {
            return Err(StoreError::VersionChanged);
        }
        if Instant::now() >= deadline {
            return Err(StoreError::LockBusy);
        }
        if profile.bytes.len() <= 4096 {
            if reader.profiles.len() >= 32 && !reader.profiles.contains_key(workspace) {
                reader.profiles.clear();
            }
            reader.profiles.insert(workspace.to_owned(), profile);
        }
        slot.recycle_until(Some(deadline))
            .map_err(|_| StoreError::LockBusy)?;
        Ok(policy)
    }
}

#[cfg(test)]
pub(super) struct HeldSlots(#[allow(dead_code)] Vec<Slot<Reader>>);

#[cfg(test)]
pub(super) fn hold_all_slots(path: &Path) -> HeldSlots {
    let pool = readers(path).unwrap();
    let slots = (0..4)
        .map(|_| {
            pool.request(Instant::now() + Duration::from_secs(1))
                .unwrap()
                .wait()
                .unwrap()
        })
        .collect();
    HeldSlots(slots)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn seed(home: &Path, level: LocalAccessLevel) {
        let dir = home.join("projects/ws");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("profile.json"),br#"{"workspaceId":"ws","displayName":"Test","agentConversationId":"conv","avatar":{}}"#).unwrap();
        PolicyStore::new(home)
            .initialize(level, "2026-12-25T00:00:00Z", None)
            .unwrap();
    }

    #[test]
    fn profile_bytes_metadata_and_database_epoch_are_all_checked() {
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
    }

    #[test]
    fn exclusive_source_lock_is_bounded_and_cannot_seed_a_result() {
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
}

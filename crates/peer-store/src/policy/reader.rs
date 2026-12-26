//! Only connections and validated statement/schema state survive a request.
//! The profile brackets the SQLite snapshot. A changed source cannot authorize.
use super::*;
use crate::sqlite_file::{database_identity, main_file_stamp, read_pool::Pool};
use std::{
    collections::HashMap,
    sync::{Arc, LazyLock, Mutex},
    time::Instant,
};

type Key = (u64, u64);
struct Reader {
    db: Connection,
    stamp: (u64, u128),
    schema: Option<i64>,
}
type Readers = Arc<Pool<Reader>>;
static READERS: LazyLock<Mutex<HashMap<(PathBuf, Key), Readers>>> = LazyLock::new(Default::default);

fn readers(path: &Path, id: Key) -> Result<Readers, StoreError> {
    let mut pools = READERS.lock().map_err(|_| StoreError::PolicyUnavailable)?;
    let key = (path.to_owned(), id);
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
    let pool = Arc::new(Pool::new(4));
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
        let deadline = Instant::now() + Duration::from_millis(50);
        let profile = self.profile_source(workspace)?;
        let path = self.home.join("project-runtime/bot-access.sqlite");
        let id = database_identity(&path).ok_or(StoreError::PolicyUnavailable)?;
        let pool = readers(&path, id)?;
        let mut slot = pool
            .request(deadline)
            .and_then(|r| r.wait())
            .map_err(|_| StoreError::LockBusy)?;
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
                stamp,
                schema: None,
            });
        }
        pool.check().map_err(|_| StoreError::PolicyUnavailable)?;
        let reader = slot.reader.as_mut().ok_or(StoreError::PolicyUnavailable)?;
        reader
            .db
            .busy_timeout(deadline.saturating_duration_since(Instant::now()))
            .map_err(policy_sql_error)?;
        let policy = match reader.current(workspace) {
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
        slot.recycle().map_err(|_| StoreError::PolicyUnavailable)?;
        Ok(policy)
    }
}

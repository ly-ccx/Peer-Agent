//! Device-local Routine definitions, execution keys, and durable run facts.
pub mod legacy;
use crate::{BoundDirectory, StoreError, files, platform};
use peer_protocol::routine::{Routine, RoutineRun, RoutineRunStatus};
use rusqlite::{Connection, OpenFlags, OptionalExtension, TransactionBehavior, params};
use serde::{Serialize, de::DeserializeOwned};
use serde_json::Value;
use std::{
    fs,
    path::{Path, PathBuf},
    time::Duration,
};

const DATABASE: &str = "routines.sqlite";
const WRITER_FLOOR: i64 = 2;
type Result<T> = std::result::Result<T, StoreError>;

pub struct RoutineStore {
    home: PathBuf,
}

pub struct RoutineTransaction<'a> {
    connection: &'a Connection,
}

#[derive(serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RoutineEntry {
    pub routine: Routine,
    pub created_at: String,
    pub backoff_until: Option<String>,
    pub legacy: Option<Value>,
    #[serde(default)]
    pub legacy_needs_cutover: bool,
    pub diagnostic: Option<String>,
}

impl RoutineStore {
    pub fn new(home: &Path) -> Self {
        Self {
            home: home.to_owned(),
        }
    }

    fn open(&self, write: bool) -> Result<Option<(BoundDirectory, Connection)>> {
        let home = BoundDirectory::open(&self.home).map_err(|_| StoreError::ReadFailed)?;
        if !write
            && fs::symlink_metadata(home.path().join("routines"))
                .is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound)
        {
            return Ok(None);
        }
        let root = home
            .child("routines", write)
            .map_err(|_| StoreError::ReadFailed)?;
        let path = root.path().join(DATABASE);
        let access = if write {
            platform::create_new_private_file(&path).map_err(|_| StoreError::ReadFailed)?;
            OpenFlags::SQLITE_OPEN_READ_WRITE
        } else {
            OpenFlags::SQLITE_OPEN_READ_ONLY
        };
        for name in [
            "routines.sqlite-journal",
            "routines.sqlite-wal",
            "routines.sqlite-shm",
        ] {
            match fs::symlink_metadata(root.path().join(name)) {
                Ok(meta) if meta.is_file() => {}
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                _ => return Err(StoreError::OutOfScope),
            }
        }
        let Some(identity) = files::identity(&path)? else {
            return Ok(None);
        };
        let connection = Connection::open_with_flags(
            &path,
            access | OpenFlags::SQLITE_OPEN_NOFOLLOW | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )
        .map_err(store_error)?;
        connection
            .busy_timeout(Duration::from_secs(2))
            .map_err(store_error)?;
        connection
            .execute_batch("PRAGMA foreign_keys = ON; PRAGMA trusted_schema = OFF;")
            .map_err(store_error)?;
        root.check_current().map_err(|_| StoreError::OutOfScope)?;
        let current = files::identity(&path)?.ok_or(StoreError::ReadFailed)?;
        if (identity.dev, identity.ino) != (current.dev, current.ino) {
            return Err(StoreError::VersionChanged);
        }
        Ok(Some((root, connection)))
    }

    /// Snapshot for model-visible Routine observations. Opening a missing
    /// store as a reader does not bootstrap or migrate the scheduler database.
    pub fn read<T, E: From<StoreError>>(
        &self,
        action: impl FnOnce(&RoutineTransaction<'_>) -> std::result::Result<T, E>,
    ) -> std::result::Result<Option<T>, E> {
        let Some((root, mut connection)) = self.open(false)? else {
            return Ok(None);
        };
        let transaction = connection.transaction().map_err(store_error)?;
        let floor: i64 = transaction
            .pragma_query_value(None, "user_version", |row| row.get(0))
            .map_err(store_error)?;
        if floor == 0 {
            return Ok(None);
        }
        if floor > WRITER_FLOOR {
            return Err(StoreError::VersionChanged.into());
        }
        let value = action(&RoutineTransaction {
            connection: &transaction,
        })?;
        root.check_current().map_err(|_| StoreError::OutOfScope)?;
        Ok(Some(value))
    }

    pub fn transaction<T, E: From<StoreError>>(
        &self,
        action: impl FnOnce(&RoutineTransaction<'_>) -> std::result::Result<T, E>,
    ) -> std::result::Result<T, E> {
        let (root, mut connection) = self.open(true)?.ok_or(StoreError::ReadFailed)?;
        let transaction = connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(store_error)?;
        let floor: i64 = transaction
            .pragma_query_value(None, "user_version", |row| row.get(0))
            .map_err(store_error)?;
        match floor {
            WRITER_FLOOR => {}
            0 => {
                transaction
                    .execute_batch(
                        "CREATE TABLE routine (id TEXT PRIMARY KEY, due TEXT, data TEXT NOT NULL);
                     CREATE INDEX routine_due ON routine (due) WHERE due IS NOT NULL;
                     CREATE TABLE run (id TEXT PRIMARY KEY, routine_id TEXT REFERENCES routine(id),
                         run_key TEXT UNIQUE NOT NULL, active INTEGER NOT NULL, target TEXT,
                         data TEXT NOT NULL, legacy TEXT);",
                    )
                    .map_err(store_error)?;
                transaction
                    .execute_batch(
                        "CREATE INDEX run_by_routine ON run (routine_id);
                     CREATE UNIQUE INDEX run_active_target ON run (target) WHERE active = 1;
                     CREATE UNIQUE INDEX run_active_routine ON run (routine_id) WHERE active = 1;
                     CREATE TABLE operation (operation_key TEXT PRIMARY KEY, data TEXT NOT NULL);
                     CREATE TABLE settings (key TEXT PRIMARY KEY, data TEXT NOT NULL);",
                    )
                    .map_err(store_error)?;
            }
            1 => {}
            _ => return Err(StoreError::VersionChanged.into()),
        }
        if floor < WRITER_FLOOR {
            transaction
                .execute_batch(
                    "DROP INDEX routine_due;
                 CREATE INDEX routine_due_id ON routine(due,id) WHERE due IS NOT NULL;
                 CREATE INDEX run_queued ON run(json_extract(data,'$.status'))
                     WHERE json_extract(data,'$.status')='queued';",
                )
                .map_err(store_error)?;
            transaction
                .pragma_update(None, "user_version", WRITER_FLOOR)
                .map_err(store_error)?;
        }
        let value = action(&RoutineTransaction {
            connection: &transaction,
        })?;
        root.check_current().map_err(|_| StoreError::OutOfScope)?;
        transaction.commit().map_err(store_error)?;
        Ok(value)
    }
}

impl RoutineTransaction<'_> {
    pub fn list(&self) -> Result<Vec<RoutineEntry>> {
        read_list(self.connection, "SELECT data FROM routine ORDER BY id", [])
    }

    pub fn get(&self, id: &str) -> Result<Option<RoutineEntry>> {
        read_one(
            self.connection,
            "SELECT data FROM routine WHERE id = ?1",
            [id],
        )
    }

    pub fn put(&self, entry: &RoutineEntry) -> Result<()> {
        let due = (entry.routine.definition.enabled && !entry.routine.archived)
            .then_some(entry.routine.next_run_at.as_deref())
            .flatten();
        self.connection
            .execute(
                "INSERT INTO routine (id,due,data) VALUES (?1,?2,?3)
             ON CONFLICT(id) DO UPDATE SET due=excluded.due, data=excluded.data",
                params![entry.routine.id, due, encode(entry)?],
            )
            .map_err(store_error)?;
        Ok(())
    }

    pub fn due(&self, now: &str) -> Result<Vec<(String, String)>> {
        let mut statement = self
            .connection
            .prepare("SELECT due,id FROM routine WHERE due<=?1 ORDER BY due,id")
            .map_err(store_error)?;
        let rows = statement
            .query_map([now], |row| Ok((row.get(0)?, row.get(1)?)))
            .map_err(store_error)?;
        rows.map(|row| row.map_err(store_error)).collect()
    }

    pub fn next_due(&self, now: &str) -> Result<Option<String>> {
        self.connection
            .query_row(
                "SELECT due FROM routine WHERE due>?1 ORDER BY due,id LIMIT 1",
                [now],
                |row| row.get(0),
            )
            .optional()
            .map_err(store_error)
    }

    pub fn active_run(&self, routine: &str) -> Result<Option<RoutineRun>> {
        read_one(
            self.connection,
            "SELECT data FROM run WHERE routine_id=?1 AND active=1",
            [routine],
        )
    }

    pub fn runs(&self, routine: &str) -> Result<Vec<RoutineRun>> {
        read_list(
            self.connection,
            "SELECT data FROM run WHERE routine_id=?1 ORDER BY rowid DESC",
            [routine],
        )
    }

    pub fn latest_run(&self, routine: &str) -> Result<Option<RoutineRun>> {
        read_one(
            self.connection,
            "SELECT data FROM run WHERE routine_id=?1 ORDER BY rowid DESC LIMIT 1",
            [routine],
        )
    }

    pub fn active_runs(&self) -> Result<Vec<RoutineRun>> {
        read_list(
            self.connection,
            "SELECT data FROM run WHERE active=1 ORDER BY rowid",
            [],
        )
    }

    pub fn queued_runs(&self, manual_only: bool) -> Result<Vec<(RoutineRun, bool)>> {
        let mut query = self
            .connection
            .prepare(
                "SELECT data,active FROM run WHERE json_extract(data,'$.status')='queued'
             AND (?1=0 OR (active=1 AND run_key NOT GLOB 'timed:*')) ORDER BY rowid",
            )
            .map_err(store_error)?;
        let rows = query
            .query_map([manual_only], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, bool>(1)?))
            })
            .map_err(store_error)?;
        rows.map(|row| {
            let (record, active) = row.map_err(store_error)?;
            Ok((decode(record)?, active))
        })
        .collect()
    }

    pub fn run(&self, id: &str) -> Result<Option<RoutineRun>> {
        read_one(self.connection, "SELECT data FROM run WHERE id=?1", [id])
    }

    pub fn run_legacy(&self, id: &str) -> Result<Option<Value>> {
        self.connection
            .query_row("SELECT legacy FROM run WHERE id=?1", [id], |row| {
                row.get::<_, Option<String>>(0)
            })
            .optional()
            .map_err(store_error)?
            .flatten()
            .map(decode)
            .transpose()
    }

    pub fn run_by_key(&self, key: &str) -> Result<Option<RoutineRun>> {
        read_one(
            self.connection,
            "SELECT data FROM run WHERE run_key=?1",
            [key],
        )
    }

    pub fn busy(&self, routine: &str, target: &str) -> Result<bool> {
        self.connection
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM run WHERE active=1 AND (routine_id=?1 OR target=?2))",
                [routine, target],
                |row| row.get(0),
            )
            .map_err(store_error)
    }

    pub fn insert_run(
        &self,
        run: &RoutineRun,
        key: &str,
        target: &str,
        legacy: Option<&Value>,
    ) -> Result<()> {
        self.insert_run_with_admission(run, key, target, legacy, is_active(run.status))
    }

    pub fn defer_latest(&self, run: &RoutineRun, key: &str, target: &str) -> Result<()> {
        for (mut previous, active) in self.queued_runs(false)? {
            if !active && previous.routine_id == run.routine_id {
                previous.status = RoutineRunStatus::Skipped;
                previous.reason = Some("QUEUE_REPLACED_BY_LATEST".into());
                self.put_run(&previous)?;
            }
        }
        self.insert_run_with_admission(run, key, target, None, false)
    }

    fn insert_run_with_admission(
        &self,
        run: &RoutineRun,
        key: &str,
        target: &str,
        legacy: Option<&Value>,
        active: bool,
    ) -> Result<()> {
        self.connection.execute(
            "INSERT INTO run (id,routine_id,run_key,active,target,data,legacy) VALUES (?1,?2,?3,?4,?5,?6,?7)",
            params![run.id, run.routine_id, key, active, target, encode(run)?, legacy.map(encode).transpose()?],
        ).map_err(store_error)?;
        Ok(())
    }

    pub fn put_run(&self, run: &RoutineRun) -> Result<()> {
        let changed = self
            .connection
            .execute(
                "UPDATE run SET active=?2,data=?3 WHERE id=?1 AND routine_id=?4",
                params![run.id, is_active(run.status), encode(run)?, run.routine_id],
            )
            .map_err(store_error)?;
        if changed != 1 {
            return Err(StoreError::NotFound);
        }
        Ok(())
    }

    pub fn operation(&self, key: &str) -> Result<Option<Value>> {
        self.connection
            .query_row(
                "SELECT data FROM operation WHERE operation_key=?1",
                [key],
                |row| row.get::<_, String>(0),
            )
            .optional()
            .map_err(store_error)?
            .map(|raw| {
                peer_protocol::decode_operation_json(raw.as_bytes(), raw.len())
                    .map_err(|_| StoreError::HistoryCorrupt)
            })
            .transpose()
    }

    pub fn save_operation(&self, key: &str, data: &Value) -> Result<()> {
        self.connection
            .execute(
                "INSERT INTO operation (operation_key,data) VALUES (?1,?2)",
                params![key, encode(data)?],
            )
            .map_err(store_error)?;
        Ok(())
    }

    pub fn setting(&self, key: &str) -> Result<Option<Value>> {
        read_one(
            self.connection,
            "SELECT data FROM settings WHERE key=?1",
            [key],
        )
    }

    pub fn set_setting(&self, key: &str, data: &Value) -> Result<()> {
        self.connection.execute(
            "INSERT INTO settings (key,data) VALUES (?1,?2) ON CONFLICT(key) DO UPDATE SET data=excluded.data",
            params![key, encode(data)?]).map_err(store_error)?;
        Ok(())
    }
}

fn is_active(status: RoutineRunStatus) -> bool {
    matches!(
        status,
        RoutineRunStatus::Queued
            | RoutineRunStatus::Preparing
            | RoutineRunStatus::Running
            | RoutineRunStatus::WaitingPermission
            | RoutineRunStatus::WaitingUser
    )
}

fn encode(value: &impl Serialize) -> Result<String> {
    serde_json::to_string(value).map_err(|_| StoreError::InvalidInput)
}

fn decode<T: DeserializeOwned>(value: String) -> Result<T> {
    serde_json::from_str(&value).map_err(|_| StoreError::HistoryCorrupt)
}

fn read_one<T: DeserializeOwned>(
    connection: &Connection,
    sql: &str,
    params: impl rusqlite::Params,
) -> Result<Option<T>> {
    connection
        .query_row(sql, params, |row| row.get::<_, String>(0))
        .optional()
        .map_err(store_error)?
        .map(decode)
        .transpose()
}

fn read_list<T: DeserializeOwned>(
    connection: &Connection,
    sql: &str,
    params: impl rusqlite::Params,
) -> Result<Vec<T>> {
    let mut statement = connection.prepare(sql).map_err(store_error)?;
    let results = statement
        .query_map(params, |row| row.get::<_, String>(0))
        .map_err(store_error)?;
    results
        .map(|row| row.map_err(store_error).and_then(decode))
        .collect()
}

fn store_error(error: rusqlite::Error) -> StoreError {
    match error.sqlite_error_code() {
        Some(rusqlite::ErrorCode::DatabaseBusy | rusqlite::ErrorCode::DatabaseLocked) => {
            StoreError::LockBusy
        }
        Some(rusqlite::ErrorCode::DatabaseCorrupt) => StoreError::HistoryCorrupt,
        _ => StoreError::ReadFailed,
    }
}

#[cfg(test)]
mod tests;

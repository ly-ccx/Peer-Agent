//! Device-local transactional storage for ADR 141. Domain transitions are
//! supplied by the project agent and commit together with receipts and intents.

use rusqlite::{
    Connection, OpenFlags, OptionalExtension, TransactionBehavior, config::DbConfig, params,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    fs,
    path::{Path, PathBuf},
    time::Duration,
};

mod artifact;
mod collaboration;
mod erasure;
mod execution;
pub use artifact::{MatterArtifact, matter_directory_identity, read_matter_artifact};
pub use collaboration::{
    LeaseBeatStatus, MatterArtifactRecord, MatterEventDraft, MatterEventRow, MatterRunLease,
};

#[derive(Default)]
pub struct MatterListBatchEntry {
    pub run_count: u64,
    pub latest_host_status: Option<String>,
    pub latest_run: Option<Value>,
    pub open_collaboration_events: Vec<Value>,
    pub latest_event_seq: i64,
    pub latest_artifacts: Vec<MatterArtifactRecord>,
    pub open_gate: Option<Value>,
    pub presentation_records: Option<v10::MatterPresentationRecords>,
}
pub use erasure::MatterErasureReceipt;

const MATTER_CLOCK_INDEX: &str = "CREATE INDEX IF NOT EXISTS matter_active_clock ON matters(scope, needs_you, last_effective_change_at DESC, number DESC) WHERE status NOT IN ('delivered','cancelled');";
pub mod control_ops;
pub mod decision_gates;
pub mod diagnostics;
pub mod event_waits;
pub mod v10;
pub mod v11;
mod verification;
pub mod worktree_fences;

type Migration = Option<(u32, &'static str)>;
const MIGRATIONS: [Migration; 5] = [
    Some((5, include_str!("matter/control_ops.sql"))),
    event_waits::MIGRATION,
    worktree_fences::MIGRATION,
    decision_gates::MIGRATION,
    Some((9, include_str!("matter/execution.sql"))),
];
const fn last_version(slots: &[Migration]) -> i64 {
    let mut i = 0;
    let mut last = 4;
    while i < slots.len() {
        if let Some((n, sql)) = slots[i] {
            assert!(
                n == 5 + i as u32 && n == last + 1,
                "non-contiguous Matter migration"
            );
            assert!(!sql.trim_ascii().is_empty(), "empty Matter migration");
            last = n;
        }
        i += 1;
    }
    last as i64
}
const SCHEMA_VERSION: i64 = last_version(&MIGRATIONS);
pub const MATTER_DATABASE: &str = "project-runtime/matters.sqlite";

#[derive(Debug)]
pub enum MatterStoreError {
    Schema { found: i64, supported: i64 },
    ErasurePending,
    OperationConflict,
    NotFound,
    RevisionConflict { revision: u64, brief_revision: u64 },
    SessionOwned,
    Invalid,
    Busy,
    Unavailable,
}

impl From<rusqlite::Error> for MatterStoreError {
    fn from(err: rusqlite::Error) -> Self {
        if matches!(
            err.sqlite_error_code(),
            Some(rusqlite::ErrorCode::DatabaseBusy | rusqlite::ErrorCode::DatabaseLocked)
        ) {
            Self::Busy
        } else {
            Self::Unavailable
        }
    }
}

impl From<serde_json::Error> for MatterStoreError {
    fn from(_: serde_json::Error) -> Self {
        Self::Invalid
    }
}

pub type MatterStoreResult<T> = Result<T, MatterStoreError>;

pub type RevisionHook = fn(&MatterWrite<'_>, &str, &Value, bool) -> MatterStoreResult<()>;
pub struct MatterStore {
    registration: Option<fn(&Path, &str) -> Option<String>>,
    hook: Option<RevisionHook>,
    path: PathBuf,
    read_request: Option<ReadRequest>,
}

// Field order keeps the shared lock until SQLite has closed, including cached reads.
#[derive(Debug)]
struct LegacyConnection {
    db: Connection,
    _guard: fs::File,
}
impl std::ops::Deref for LegacyConnection {
    type Target = Connection;
    fn deref(&self) -> &Connection {
        &self.db
    }
}
impl std::ops::DerefMut for LegacyConnection {
    fn deref_mut(&mut self) -> &mut Connection {
        &mut self.db
    }
}

type DatabaseIdentity = (u64, u64);
struct ReadRequest {
    identity: Option<DatabaseIdentity>,
    connection: Option<std::sync::Mutex<v10::MatterKernelV10>>,
}

fn database_identity(path: &Path) -> MatterStoreResult<Option<DatabaseIdentity>> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_file() => {
            #[cfg(windows)]
            let key = crate::platform::physical_file_key(path)
                .map_err(|_| MatterStoreError::Unavailable)?;
            #[cfg(not(windows))]
            let key = crate::platform::metadata_dev_ino(&meta);
            Ok(Some(key))
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        _ => Err(MatterStoreError::Unavailable),
    }
}

#[derive(Debug)]
pub struct MatterCommit {
    pub receipt: Value,
    pub replay: bool,
}

#[derive(Clone, Copy)]
pub struct MatterVersions {
    pub revision: u64,
    pub brief_revision: Option<u64>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Activity {
    pub activity_id: String,
    pub seq: u64,
    pub kind: String,
    pub actor_kind: String,
    pub body: String,
    pub payload: Value,
    pub operation_id: String,
    pub created_at: String,
}

#[derive(Debug)]
pub struct OutboxIntent {
    pub id: i64,
    pub matter_id: String,
    pub activity_id: String,
    pub kind: String,
    pub state: String,
    pub payload: Value,
}

impl MatterStore {
    pub fn new(data_home: &Path) -> Self {
        Self {
            path: data_home.join(MATTER_DATABASE),
            registration: None,
            read_request: None,
            hook: None,
        }
    }

    /// A conservative invalidation hint for disposable read caches only.
    pub fn observation_stamp(&self) -> Option<String> {
        let db = std::fs::symlink_metadata(&self.path).ok()?;
        if !db.is_file() {
            return None;
        }
        let mut wal = self.path.as_os_str().to_owned();
        wal.push("-wal");
        let log = match std::fs::symlink_metadata(wal) {
            Ok(m) if m.is_file() => crate::file_stat_token(&m),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
            _ => return None,
        };
        Some(format!("{}:{log}", crate::file_stat_token(&db)))
    }

    pub fn with_registration(mut self, lookup: fn(&Path, &str) -> Option<String>) -> Self {
        self.registration = Some(lookup);
        self
    }

    #[cfg(any(test, feature = "test-fixtures"))]
    pub fn create_legacy_fixture(&self) -> MatterStoreResult<()> {
        if self
            .path
            .try_exists()
            .map_err(|_| MatterStoreError::Unavailable)?
        {
            return Err(MatterStoreError::Invalid);
        }
        self.connect(true)?;
        Ok(())
    }

    pub fn with_revision_hook(mut self, hook: RevisionHook) -> Self {
        self.hook = Some(hook);
        self
    }

    /// Opt in on a service owned by one page-list request. No read transaction
    /// remains active between scopes. Missing databases retain lazy discovery.
    pub fn begin_read_request(&mut self) -> MatterStoreResult<()> {
        let before = database_identity(&self.path)?;
        let db = before.map(|_| self.kernel()).transpose()?;
        if database_identity(&self.path)? != before {
            return Err(MatterStoreError::Unavailable);
        }
        self.read_request = Some(ReadRequest {
            identity: before,
            connection: db.map(std::sync::Mutex::new),
        });
        Ok(())
    }

    fn admitted_path(&self) -> MatterStoreResult<PathBuf> {
        let parent = self.path.parent().ok_or(MatterStoreError::Unavailable)?;
        if !fs::symlink_metadata(parent).is_ok_and(|m| m.file_type().is_dir())
            || !fs::symlink_metadata(&self.path).is_ok_and(|m| m.file_type().is_file())
        {
            return Err(MatterStoreError::Unavailable);
        }
        let parent = parent
            .canonicalize()
            .map_err(|_| MatterStoreError::Unavailable)?;
        let path = parent.join("matters.sqlite");
        for suffix in [
            "matters.sqlite-wal",
            "matters.sqlite-shm",
            "matters.sqlite-journal",
        ] {
            match crate::platform::probe_sqlite_sidecar(&parent.join(suffix)) {
                Ok(Some(meta)) if meta.file_type().is_file() => {}
                Ok(None) => {}
                _ => return Err(MatterStoreError::Unavailable),
            }
        }
        Ok(path)
    }

    fn connect(&self, write: bool) -> MatterStoreResult<Option<LegacyConnection>> {
        let dir = self.path.parent().ok_or(MatterStoreError::Unavailable)?;
        let mut create = false;
        if !self.path.exists() {
            if !write
                && fs::symlink_metadata(&self.path)
                    .is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
            {
                return Ok(None);
            }
            if write {
                let mut builder = fs::DirBuilder::new();
                builder.recursive(true);
                #[cfg(unix)]
                {
                    use std::os::unix::fs::DirBuilderExt;
                    builder.mode(0o700);
                }
                builder
                    .create(dir)
                    .map_err(|_| MatterStoreError::Unavailable)?;
                create = true;
            }
        }
        let guard = v10::cutover::writer_guard(dir).map_err(|_| MatterStoreError::Unavailable)?;
        if create {
            crate::platform::create_new_private_file(&self.path)
                .map_err(|_| MatterStoreError::Unavailable)?;
        }
        let path = self.admitted_path()?;
        let mode = if write {
            OpenFlags::SQLITE_OPEN_READ_WRITE
        } else {
            OpenFlags::SQLITE_OPEN_READ_ONLY
        };
        let mut db = Connection::open_with_flags(path, mode | OpenFlags::SQLITE_OPEN_NOFOLLOW)?;
        db.set_db_config(DbConfig::SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE, true)?;
        db.busy_timeout(Duration::from_secs(5))?;
        db.pragma_update(None, "foreign_keys", true)?;
        db.pragma_update(None, "trusted_schema", false)?;
        let version = check_version(&db)?;
        if write {
            if version == 0 {
                configure_wal(&db)?;
            }
            db.pragma_update(None, "secure_delete", true)?;
            if version < SCHEMA_VERSION {
                let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
                let current = check_version(&tx)?;
                if current == 0 {
                    tx.execute_batch(include_str!("matter/schema.sql"))?;
                }
                if current < 2 {
                    tx.execute_batch(include_str!("matter/dossier.sql"))?;
                }
                if current < 3 {
                    tx.execute_batch(include_str!("matter/collaboration_bus.sql"))?;
                }
                if current < 4 {
                    tx.execute_batch("ALTER TABLE matter_run_leases ADD COLUMN follow_up_epoch INTEGER NOT NULL DEFAULT 0;")?;
                }
                for &(n, sql) in MIGRATIONS.iter().flatten() {
                    if current < i64::from(n) {
                        tx.execute_batch(sql)?;
                    }
                }
                tx.pragma_update(None, "user_version", SCHEMA_VERSION)?;
                tx.commit()?;
            }
            // Writable opens migrate older versions. Read-only opens never migrate.
            db.execute_batch(MATTER_CLOCK_INDEX)?;
            db.execute_batch("CREATE INDEX IF NOT EXISTS idx_event_waits_scope_status_updated ON event_waits(scope,status,updated_at DESC);
 CREATE INDEX IF NOT EXISTS settled_wait_clock ON event_waits(scope,updated_at DESC) WHERE status!='armed';
 CREATE INDEX IF NOT EXISTS activity_clock ON matter_activities(created_at DESC,seq DESC,activity_id DESC);")?;
        } else if version == 0 {
            return Ok(None);
        }
        Ok(Some(LegacyConnection { db, _guard: guard }))
    }

    /// Run a scope-bound snapshot. A missing database represents an empty inventory.
    pub fn read<T, E: From<MatterStoreError>>(
        &self,
        scope: &str,
        query: impl FnOnce(Option<&MatterRead<'_>>) -> Result<T, E>,
    ) -> Result<T, E> {
        if let Some(request) = &self.read_request {
            let check_file = || {
                if database_identity(&self.path)? != request.identity {
                    return Err(MatterStoreError::Unavailable);
                }
                if request.identity.is_some() {
                    self.admitted_path()?;
                }
                Ok(())
            };
            check_file()?;
            let value = if let Some(connection) = &request.connection {
                let mut conn = connection
                    .try_lock()
                    .map_err(|_| MatterStoreError::Unavailable)?;
                self.read_kernel(&mut conn, scope, query)?
            } else {
                query(None)?
            };
            check_file()?;
            return Ok(value);
        }
        if database_identity(&self.path)?.is_none() {
            return query(None);
        }
        self.read_ro_pool(scope, query)
    }

    /// Use SQLite's cross-process writer lock for sequence allocation, CAS,
    /// idempotency and all changes attached to one operation.
    pub fn mutate<E: From<MatterStoreError>>(
        &self,
        scope: &str,
        operation_id: &str,
        request: &Value,
        command: impl FnOnce(&MatterWrite<'_>) -> Result<Value, E>,
    ) -> Result<MatterCommit, E> {
        if operation_id.is_empty() || operation_id.len() > 160 {
            return Err(MatterStoreError::Invalid.into());
        }
        let fingerprint = fingerprint(request)?;
        self.write(scope, |tx| {
            let existing: Option<(Vec<u8>, String)> = tx.read.db.query_row(
                "SELECT fingerprint, receipt_json FROM matter_idempotency WHERE scope=?1 AND operation_id=?2",
                params![scope, operation_id], |row| Ok((row.get(0)?, row.get(1)?)),
            ).optional().map_err(MatterStoreError::from)?;
            if let Some((hash, json)) = existing {
                if hash != fingerprint {
                    return Err(MatterStoreError::OperationConflict.into());
                }
                return Ok(MatterCommit { receipt: decode(&json)?, replay: true });
            }
            let receipt = command(tx)?;
            let id = receipt["matterId"].as_str().ok_or(MatterStoreError::Invalid)?;
            tx.read.db.execute(
                "INSERT INTO matter_idempotency VALUES (?1,?2,?3,?4,?5)",
                params![scope, operation_id, id, fingerprint, encode(&receipt)?],
            ).map_err(MatterStoreError::from)?;
            Ok(MatterCommit { receipt, replay: false })
        })
    }

    pub fn write<T, E: From<MatterStoreError>>(
        &self,
        scope: &str,
        command: impl FnOnce(&MatterWrite<'_>) -> Result<T, E>,
    ) -> Result<T, E> {
        self.command(scope, command)
    }
}

// Process-wide write counters, with a physical WAL sample from the triggering database.
// Physical slots may include old generations and are not a checkpoint backlog.
fn observe_write(db: &Connection, path: &Path, elapsed: Duration) {
    use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
    static COUNT: AtomicU64 = AtomicU64::new(0);
    static MICROS: AtomicU64 = AtomicU64::new(0);
    static NEXT: AtomicU64 = AtomicU64::new(0);
    COUNT.fetch_add(1, Relaxed);
    MICROS.fetch_add(elapsed.as_micros() as u64, Relaxed);
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    let next = NEXT.load(Relaxed);
    if now < next
        || NEXT
            .compare_exchange(next, now + 60, Relaxed, Relaxed)
            .is_err()
    {
        return;
    }
    let mut wal = path.as_os_str().to_owned();
    wal.push("-wal");
    if let (Ok(bytes), Ok(pages), Ok(size)) = (
        std::fs::metadata(wal).map(|m| m.len()),
        db.pragma_query_value(None, "wal_autocheckpoint", |r| r.get::<_, u64>(0)),
        db.pragma_query_value(None, "page_size", |r| r.get::<_, u64>(0)),
    ) {
        crate::stderr_diagnostic(format_args!(
            "matter_wal bytes={bytes} slots={} autocheckpoint={pages} writes={} write_us={}",
            bytes.saturating_sub(32) / (size + 24),
            COUNT.load(Relaxed),
            MICROS.load(Relaxed)
        ));
    }
}

fn configure_wal(db: &Connection) -> MatterStoreResult<()> {
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    loop {
        use rusqlite::ErrorCode::{DatabaseBusy, DatabaseLocked};
        match db.query_row("PRAGMA journal_mode=WAL", [], |r| r.get::<_, String>(0)) {
            Ok(mode) if mode.eq_ignore_ascii_case("wal") => return Ok(()),
            Ok(_) => return Err(MatterStoreError::Unavailable),
            Err(rusqlite::Error::SqliteFailure(error, _))
                if matches!(error.code, DatabaseBusy | DatabaseLocked)
                    && std::time::Instant::now() < deadline =>
            {
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(error) => return Err(error.into()),
        }
    }
}

fn check_version(db: &Connection) -> MatterStoreResult<i64> {
    let found = db.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    // SQLite's table metadata API may still hold the schema cached before a
    // concurrent migration committed. A SQL statement checks the schema cookie
    // and refreshes that cache before reading the catalog.
    if !(0..=SCHEMA_VERSION).contains(&found)
        || found >= 5 && !db.query_row(
            "SELECT EXISTS(SELECT 1 FROM main.sqlite_schema WHERE type='table' AND name='control_operations')",
            [],
            |row| row.get::<_,bool>(0),
        )?
    {
        return Err(MatterStoreError::Schema {
            found,
            supported: SCHEMA_VERSION,
        });
    }
    Ok(found)
}

fn encode(value: &impl Serialize) -> MatterStoreResult<String> {
    Ok(serde_json::to_string(value)?)
}
fn decode<T: serde::de::DeserializeOwned>(json: &str) -> MatterStoreResult<T> {
    Ok(serde_json::from_str(json)?)
}
fn fingerprint(value: &Value) -> MatterStoreResult<Vec<u8>> {
    let mut canonical = value.clone();
    canonical.sort_all_objects();
    Ok(Sha256::digest(encode(&canonical)?).to_vec())
}

pub struct MatterRead<'a> {
    db: &'a Connection,
    scope: &'a str,
    version: i64,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum MatterGroup {
    NeedsYou,
    Active,
    Delivered,
    Cancelled,
}

impl MatterGroup {
    fn list_sql(self, with_cursor: bool) -> String {
        let (filter, clock) = match self {
            MatterGroup::NeedsYou => (
                "needs_you=1 AND status NOT IN ('delivered','cancelled')",
                "last_effective_change_at",
            ),
            MatterGroup::Active => (
                "needs_you=0 AND status NOT IN ('delivered','cancelled')",
                "last_effective_change_at",
            ),
            MatterGroup::Delivered => ("status='delivered'", "delivered_at"),
            MatterGroup::Cancelled => ("status='cancelled'", "last_effective_change_at"),
        };
        let cursor_filter = if with_cursor {
            format!(" AND ({clock},number) < (?3,?4)")
        } else {
            String::new()
        };
        format!(
            "SELECT document FROM matter_documents WHERE scope=?1 AND {filter}{cursor_filter}
            ORDER BY {clock} DESC,number DESC LIMIT ?2"
        )
    }
}

#[derive(Default)]
pub struct MatterPresenceFacts {
    pub active: u64,
    pub active_runs: u64,
    pub blocked: bool,
    pub decisions: Vec<String>,
    pub completion: Option<(String, String)>,
}

impl MatterRead<'_> {
    pub fn presence_facts(&self) -> MatterStoreResult<MatterPresenceFacts> {
        self.scoped_presence_facts(None)
    }

    pub fn group_presence_facts(&self, group_id: &str) -> MatterStoreResult<MatterPresenceFacts> {
        self.scoped_presence_facts(Some(group_id))
    }

    fn scoped_presence_facts(&self, group: Option<&str>) -> MatterStoreResult<MatterPresenceFacts> {
        let mut statement = self.db.prepare(
            "SELECT matter_id, status, needs_you,
                    json_extract(document, '$.needsYouDecision.requestId'),
                    json_extract(document, '$.waiting.reason')
               FROM matter_documents WHERE scope=?1 AND status NOT IN ('delivered','cancelled')
                 AND (?2 IS NULL OR json_extract(document, '$.originGroupChatId') = ?2)",
        )?;
        let mut rows = statement.query(params![self.scope, group])?;
        let mut facts = MatterPresenceFacts::default();
        while let Some(row) = rows.next()? {
            facts.active += 1;
            let status: String = row.get(1)?;
            let needs_you: bool = row.get(2)?;
            let decision: Option<String> = row.get(3)?;
            if needs_you {
                if let Some(decision) = decision {
                    facts.decisions.push(decision);
                }
            } else if status == "waiting" && row.get::<_, Option<String>>(4)?.is_some() {
                facts.blocked = true;
            }
        }
        facts.completion = self.db.query_row(
            "SELECT matter_id, delivered_at FROM matter_documents WHERE scope=?1 AND status='delivered' AND delivered_at IS NOT NULL
             AND (?2 IS NULL OR json_extract(document, '$.originGroupChatId') = ?2)
             ORDER BY delivered_at DESC, number DESC LIMIT 1",
            params![self.scope, group], |row| Ok((row.get(0)?,row.get(1)?)),
        ).optional()?;
        if let Some(group_id) = group {
            let (active_runs, blocked_runs) = self.db.query_row(
                "SELECT COUNT(*), COALESCE(SUM(r.state IN ('unknown','blocked')), 0)
                   FROM matter_runs r JOIN matter_documents m ON r.matter_id=m.matter_id AND r.scope=m.scope
                  WHERE m.scope=?1 AND json_extract(m.document, '$.originGroupChatId')=?2
                    AND r.state IN ('queued','running','waiting','stopping','unknown','blocked')",
                params![self.scope, group_id],
                |row| Ok((row.get(0)?, row.get::<_, u64>(1)?)),
            )?;
            facts.active_runs = active_runs;
            facts.blocked |= blocked_runs > 0;
        }
        Ok(facts)
    }

    pub fn replay(
        &self,
        operation: &str,
        request: &Value,
    ) -> MatterStoreResult<Option<MatterCommit>> {
        let row: Option<(Vec<u8>, String)> = self.db.query_row(
            "SELECT fingerprint,receipt_json FROM matter_idempotency WHERE scope=?1 AND operation_id=?2",
            params![self.scope,operation], |row| Ok((row.get(0)?,row.get(1)?)),
        ).optional()?;
        if let Some((stored, receipt)) = row {
            if stored != fingerprint(request)? {
                return Err(MatterStoreError::OperationConflict);
            }
            return Ok(Some(MatterCommit {
                receipt: decode(&receipt)?,
                replay: true,
            }));
        }
        Ok(None)
    }

    pub fn get(&self, id: &str) -> MatterStoreResult<Value> {
        let doc: String = self
            .db
            .query_row(
                "SELECT document FROM matter_documents WHERE scope=?1 AND matter_id=?2",
                params![self.scope, id],
                |r| r.get(0),
            )
            .optional()?
            .ok_or(MatterStoreError::NotFound)?;
        decode(&doc)
    }

    pub fn last_activity_seq(&self, id: &str) -> MatterStoreResult<u64> {
        Ok(self.db.query_row(
            "SELECT activity_seq FROM matter_documents WHERE scope=?1 AND matter_id=?2",
            params![self.scope, id],
            |row| row.get(0),
        )?)
    }

    pub fn presentation_records(
        &self,
        id: &str,
    ) -> MatterStoreResult<Option<v10::MatterPresentationRecords>> {
        if self.version < 10 {
            return Ok(None);
        }
        v10::read_matter_presentation_records(self.db, self.scope, id)
            .map_err(|_| MatterStoreError::Unavailable)
    }

    pub fn get_by_number(&self, number: u64) -> MatterStoreResult<Value> {
        let doc: String = self
            .db
            .query_row(
                "SELECT document FROM matter_documents WHERE scope=?1 AND number=?2",
                params![self.scope, number],
                |row| row.get(0),
            )
            .optional()?
            .ok_or(MatterStoreError::NotFound)?;
        decode(&doc)
    }

    pub fn counts(&self) -> MatterStoreResult<(u64, u64)> {
        Ok(self.db.query_row(
            "SELECT count(*) FILTER(WHERE status NOT IN ('delivered','cancelled')),
                    count(*) FILTER(WHERE status='cancelled') FROM matter_documents WHERE scope=?1",
            [self.scope],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?)
    }

    pub fn delivered_ids(&self) -> MatterStoreResult<std::collections::HashSet<String>> {
        let mut stmt = self.db.prepare(
            "SELECT matter_id FROM matter_documents WHERE scope=?1 AND status='delivered'",
        )?;
        Ok(stmt
            .query_map([self.scope], |row| row.get(0))?
            .collect::<Result<_, _>>()?)
    }

    pub fn activity_targets(
        &self,
        after_number: u64,
        limit: u32,
    ) -> MatterStoreResult<Vec<(String, u64)>> {
        let mut statement = self.db.prepare(
            "SELECT matter_id, number FROM matter_documents WHERE scope=?1 AND number>?2
             AND status!='cancelled' ORDER BY number LIMIT ?3",
        )?;
        Ok(statement
            .query_map(params![self.scope, after_number, limit.min(100)], |row| {
                Ok((row.get(0)?, row.get(1)?))
            })?
            .collect::<Result<_, _>>()?)
    }

    pub fn list(
        &self,
        group: MatterGroup,
        before: Option<(&str, u64)>,
        limit: u32,
    ) -> MatterStoreResult<Vec<Value>> {
        let sql = group.list_sql(before.is_some());
        let mut stmt = self.db.prepare_cached(&sql)?;
        let limit = limit.min(101);
        match before {
            Some((at, number)) => {
                documents(stmt.query_map(params![self.scope, limit, at, number], |r| r.get(0))?)
            }
            None => documents(stmt.query_map(params![self.scope, limit], |r| r.get(0))?),
        }
    }

    pub fn waiting_for(&self, kind: &str, reference: &str) -> MatterStoreResult<Vec<Value>> {
        let (predicate, key) = if kind == "timer" {
            (
                "CAST(wake_source_ref AS INTEGER) <= CAST(?3 AS INTEGER)",
                "CAST(wake_source_ref AS INTEGER)",
            )
        } else {
            ("wake_source_ref=?3", "number")
        };
        let mut stmt = self.db.prepare(&format!(
            "SELECT document FROM matter_documents WHERE scope=?1 AND status='waiting'
              AND wake_source_kind=?2 AND {predicate} ORDER BY {key}, number LIMIT 100"
        ))?;
        documents(stmt.query_map(params![self.scope, kind, reference], |row| row.get(0))?)
    }

    pub fn activities(&self, id: &str, after: u64, limit: u32) -> MatterStoreResult<Vec<Activity>> {
        self.activity_page(id, after, i64::MAX as u64, limit, false)
    }

    pub fn quiet_activities(
        &self,
        start: &str,
        end: &str,
        limit: usize,
    ) -> MatterStoreResult<Vec<(Value, Activity)>> {
        if self.version < 2 {
            return Ok(Vec::new());
        }
        let mut q=self.db.prepare("SELECT m.document,a.activity_id,a.seq,
 CASE WHEN r.run_id IS NOT NULL THEN 'run_settled' ELSE COALESCE(a.projection_kind,a.kind) END,a.actor_kind,a.body,
 coalesce(r.document,a.payload_json),a.operation_id,a.created_at
 FROM matter_activities a JOIN matter_documents m USING(matter_id)
 LEFT JOIN matter_results t ON a.projection_kind IN ('settle','settle_without_report')
 AND t.result_id=a.payload_json->>'ref' AND t.matter_id=a.matter_id AND t.workspace_id=m.scope
 LEFT JOIN run_documents r ON r.run_id=t.run_id AND r.scope=m.scope
 WHERE m.scope=?1 AND a.created_at>=?2 AND a.created_at<?3
 ORDER BY a.created_at DESC,a.seq DESC,a.activity_id DESC LIMIT ?4")?;
        let mut rows = q.query(params![self.scope, start, end, limit])?;
        let mut out = Vec::new();
        while let Some(r) = rows.next()? {
            out.push((
                decode(&r.get::<_, String>(0)?)?,
                Activity {
                    activity_id: r.get(1)?,
                    seq: r.get(2)?,
                    kind: r.get(3)?,
                    actor_kind: r.get(4)?,
                    body: r.get(5)?,
                    payload: decode(&r.get::<_, String>(6)?)?,
                    operation_id: r.get(7)?,
                    created_at: r.get(8)?,
                },
            ))
        }
        Ok(out)
    }
    pub fn recent_activities(&self, id: &str, limit: u32) -> MatterStoreResult<Vec<Activity>> {
        self.activity_page(id, 0, i64::MAX as u64, limit, true)
    }

    pub fn has_activity_ref(
        &self,
        id: &str,
        kind: &str,
        field: &str,
        value: &str,
    ) -> MatterStoreResult<bool> {
        if self.version < 2 {
            return Ok(false);
        }
        Ok(self.db.query_row(
            "SELECT EXISTS(SELECT 1 FROM matter_activities a JOIN matters m USING(matter_id)
             WHERE m.scope=?1 AND a.matter_id=?2 AND COALESCE(a.projection_kind,a.kind)=?3
             AND json_extract(a.payload_json, ?4)=?5)",
            params![self.scope, id, kind, format!("$.{field}"), value],
            |row| row.get(0),
        )?)
    }

    pub fn activities_before(
        &self,
        id: &str,
        through: u64,
        limit: u32,
    ) -> MatterStoreResult<Vec<Activity>> {
        self.activity_page(id, 0, through, limit, true)
    }

    pub fn activity_watermark(&self, id: &str, stream: &str) -> MatterStoreResult<u64> {
        self.activity_watermark_at(id, stream, i64::MAX as u64)
    }

    pub fn activity_watermark_at(
        &self,
        id: &str,
        stream: &str,
        through: u64,
    ) -> MatterStoreResult<u64> {
        if self.version < 2 {
            return Ok(0);
        }
        Ok(self.db.query_row(
            "SELECT COALESCE(MAX(s.ordinal),0) FROM matter_activity_admissions s
             JOIN matters m USING(matter_id) JOIN matter_activities a USING(activity_id)
             WHERE m.scope=?1 AND s.matter_id=?2 AND s.stream=?3 AND a.seq<=?4",
            params![self.scope, id, stream, through],
            |row| row.get(0),
        )?)
    }

    pub fn decision_question(&self, id: &str, request: &str) -> MatterStoreResult<Option<Value>> {
        self.db
            .query_row(
                "SELECT a.payload_json FROM matter_activities a JOIN matters m USING(matter_id)
             WHERE m.scope=?1 AND a.matter_id=?2 AND a.kind='decision_asked'
             AND json_extract(a.payload_json,'$.requestId')=?3 ORDER BY a.seq DESC LIMIT 1",
                params![self.scope, id, request],
                |row| row.get::<_, String>(0),
            )
            .optional()?
            .map(|row| decode(&row))
            .transpose()
    }

    pub fn decision_receipt(&self, id: &str, receipt: &str) -> MatterStoreResult<Option<Value>> {
        self.db
            .query_row(
                "SELECT a.payload_json FROM matter_activities a JOIN matters m USING(matter_id)
             WHERE m.scope=?1 AND a.matter_id=?2 AND a.kind='decision_answered'
             AND a.actor_kind='user' AND json_extract(a.payload_json,'$.answerReceiptId')=?3",
                params![self.scope, id, receipt],
                |row| row.get::<_, String>(0),
            )
            .optional()?
            .map(|row| decode(&row))
            .transpose()
    }

    fn activity_page(
        &self,
        id: &str,
        after: u64,
        through: u64,
        limit: u32,
        reverse: bool,
    ) -> MatterStoreResult<Vec<Activity>> {
        let order = if reverse { "DESC" } else { "ASC" };
        let kind = if self.version >= 2 {
            "COALESCE(a.projection_kind,a.kind)"
        } else {
            "a.kind"
        };
        // Keep the historical ledger immutable. A result reference only identifies
        // a run inside the same workspace and matter, never by relative position.
        let payload = if self.version >= 10 {
            "CASE WHEN a.actor_kind='host' AND a.projection_kind IN ('settle','settle_without_report')
             AND json_type(a.payload_json,'$.runId') IS NULL THEN
             coalesce((SELECT json_set(a.payload_json,'$.runId',t.run_id)
               FROM matter_results t WHERE t.result_id=a.payload_json->>'$.ref'
               AND t.workspace_id=m.scope AND t.matter_id=a.matter_id),a.payload_json)
             ELSE a.payload_json END"
        } else {
            "a.payload_json"
        };
        let mut stmt = self.db.prepare(&format!(
            "SELECT a.activity_id,a.seq,{kind},a.actor_kind,a.body,{payload},a.operation_id,a.created_at
             FROM matter_activities a JOIN matters m USING(matter_id)
             WHERE m.scope=?1 AND a.matter_id=?2 AND a.seq>?3 AND a.seq<=?4 ORDER BY a.seq {order} LIMIT ?5"
        ))?;
        let rows = stmt.query_map(
            params![self.scope, id, after, through, limit.min(101)],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get(1)?,
                    r.get(2)?,
                    r.get(3)?,
                    r.get(4)?,
                    r.get::<_, String>(5)?,
                    r.get(6)?,
                    r.get(7)?,
                ))
            },
        )?;
        rows.map(|row| {
            let (activity_id, seq, kind, actor_kind, body, payload, operation_id, created_at) =
                row?;
            Ok(Activity {
                activity_id,
                seq,
                kind,
                actor_kind,
                body,
                payload: decode(&payload)?,
                operation_id,
                created_at,
            })
        })
        .collect()
    }

    pub fn runs(
        &self,
        id: &str,
        offset: u32,
        limit: u32,
        live_only: bool,
    ) -> MatterStoreResult<Vec<Value>> {
        let mut stmt = self.db.prepare(
            "SELECT document FROM legacy_run_reads WHERE scope=?1 AND matter_id=?2
             AND (?3=0 OR state IN ('blocked','reserved','running','waiting','stopping','effect_unknown'))
             ORDER BY (?3<>0 AND state='blocked'), rowid DESC LIMIT ?4 OFFSET ?5",
        )?;
        documents(stmt.query_map(
            params![self.scope, id, live_only, limit.min(101), offset],
            |r| r.get(0),
        )?)
    }

    pub fn recent_project_runs(&self, limit: u32) -> MatterStoreResult<Vec<Value>> {
        let mut stmt = self.db.prepare(
            "SELECT document FROM legacy_run_reads WHERE scope=?1 ORDER BY rowid DESC LIMIT ?2",
        )?;
        documents(stmt.query_map(params![self.scope, limit.min(101)], |row| row.get(0))?)
    }

    pub fn run(&self, id: &str, session: &str, epoch: u64) -> MatterStoreResult<Value> {
        let doc: String = self.db.query_row(
            "SELECT document FROM legacy_run_reads WHERE scope=?1 AND matter_id=?2 AND session_id=?3 AND follow_up_epoch=?4",
            params![self.scope, id, session, epoch], |r| r.get(0),
        ).optional()?.ok_or(MatterStoreError::NotFound)?;
        decode(&doc)
    }

    /// Finds the most recent exact identity match. A verified legacy session
    /// may identify an older row that lacks an explicit Run ID.
    pub fn run_by_identity(
        &self,
        id: &str,
        run_id: &str,
        legacy_session_id: Option<&str>,
    ) -> MatterStoreResult<Option<Value>> {
        let doc: Option<String> = self
            .db
            .query_row(
                "SELECT document FROM legacy_run_reads WHERE scope=?1 AND matter_id=?2 AND (
                session_id=?3 OR json_extract(document, '$.runId')=?3
                OR (session_id=?4 AND json_extract(document, '$.runId') IS NULL))
             ORDER BY (session_id=?3 OR json_extract(document, '$.runId') IS ?3) DESC,
                rowid DESC LIMIT 1",
                params![self.scope, id, run_id, legacy_session_id],
                |row| row.get(0),
            )
            .optional()?;
        doc.map(|doc| decode(&doc)).transpose()
    }

    pub fn session_owner(&self, session_id: &str) -> MatterStoreResult<Option<String>> {
        Ok(self
            .db
            .query_row(
                "SELECT matter_id FROM matter_session_owners WHERE scope=?1 AND session_id=?2",
                params![self.scope, session_id],
                |r| r.get(0),
            )
            .optional()?)
    }

    pub fn outbox(&self, limit: u32) -> MatterStoreResult<Vec<OutboxIntent>> {
        let mut stmt = self.db.prepare(
            "SELECT id,matter_id,activity_id,kind,state,payload_json FROM execution_intents WHERE scope=?1 AND state!='settled' ORDER BY state='unknown',id LIMIT ?2",
        )?;
        let rows = stmt.query_map(params![self.scope, limit.min(100)], |r| {
            Ok((
                r.get(0)?,
                r.get(1)?,
                r.get(2)?,
                r.get(3)?,
                r.get(4)?,
                r.get::<_, String>(5)?,
            ))
        })?;
        rows.map(|row| {
            let (id, matter_id, activity_id, kind, state, payload) = row?;
            Ok(OutboxIntent {
                id,
                matter_id,
                activity_id,
                kind,
                state,
                payload: decode(&payload)?,
            })
        })
        .collect()
    }

    pub fn source_activity_seq(
        &self,
        id: &str,
        stream: &str,
        source: &str,
    ) -> MatterStoreResult<Option<u64>> {
        Ok(self
            .db
            .query_row(
                "SELECT a.seq FROM matter_activity_admissions s
             JOIN matter_activities a USING (activity_id)
             JOIN matter_documents m ON m.matter_id=s.matter_id
             WHERE m.scope=?1 AND s.matter_id=?2 AND s.stream=?3 AND s.source_id=?4",
                params![self.scope, id, stream, source],
                |row| row.get(0),
            )
            .optional()?)
    }

    pub fn dispatch_intent(
        &self,
        matter: &str,
        activity: &str,
    ) -> MatterStoreResult<Option<OutboxIntent>> {
        let row: Option<(i64, String, String)> = self.db.query_row(
            "SELECT o.id,o.state,o.payload_json FROM execution_intents o WHERE o.scope=?1 AND o.matter_id=?2 AND o.activity_id=?3 AND o.kind='dispatch_run'",
            params![self.scope,matter,activity], |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?)),
        ).optional()?;
        row.map(|(id, state, payload)| {
            Ok(OutboxIntent {
                id,
                matter_id: matter.to_owned(),
                activity_id: activity.to_owned(),
                kind: "dispatch_run".to_owned(),
                state,
                payload: decode(&payload)?,
            })
        })
        .transpose()
    }

    pub fn has_dispatch_intent(&self, id: &str) -> MatterStoreResult<bool> {
        Ok(self.db.query_row(
            "SELECT EXISTS(SELECT 1 FROM execution_intents o WHERE o.scope=?1 AND o.matter_id=?2 AND o.kind='dispatch_run' AND o.state<>'settled')",
            params![self.scope, id],
            |r| r.get(0),
        )?)
    }

    pub fn has_unsettled_execution(&self, id: &str) -> MatterStoreResult<bool> {
        Ok(self.db.query_row("SELECT EXISTS(SELECT 1 FROM dispatch_preparations WHERE scope=?1 AND matter_id=?2 AND state IN ('unknown','blocked')) OR EXISTS(SELECT 1 FROM run_documents WHERE scope=?1 AND matter_id=?2 AND state!='settled') OR EXISTS(SELECT 1 FROM control_operations WHERE scope=?1 AND subject_id=?2 AND method IN ('dispatch_run','stop_run') AND state!='committed')",params![self.scope,id],|r|r.get(0))?)
    }

    /// Active (not delivered or cancelled) Matters in this scope, oldest number first.
    pub fn open_matters(&self) -> MatterStoreResult<Vec<Value>> {
        let mut stmt = self.db.prepare(
            "SELECT document FROM matter_documents WHERE scope=?1 AND status NOT IN ('delivered','cancelled')
             ORDER BY number ASC, matter_id ASC",
        )?;
        documents(stmt.query_map(params![self.scope], |row| row.get(0))?)
    }

    /// Batched signal loader for `MatterService::list` (ADR 170 §3.5).
    /// Replaces per-row N+1 queries (run count, latest run doc, open collab events,
    /// latest event seq, latest artifacts, open decision gate, presentation records)
    /// with a bounded constant number of SQLite queries inside the active snapshot.
    pub fn list_batch_signals(
        &self,
        matter_ids: &[&str],
    ) -> MatterStoreResult<std::collections::HashMap<String, MatterListBatchEntry>> {
        use std::collections::HashMap;
        let mut out: HashMap<String, MatterListBatchEntry> =
            HashMap::with_capacity(matter_ids.len());
        if matter_ids.is_empty() {
            return Ok(out);
        }
        for id in matter_ids {
            out.insert((*id).to_owned(), MatterListBatchEntry::default());
        }
        for chunk in matter_ids.chunks(200) {
            let ph = std::iter::repeat_n("?", chunk.len())
                .collect::<Vec<_>>()
                .join(",");
            let mut scope_and_ids: Vec<&dyn rusqlite::ToSql> = Vec::with_capacity(chunk.len() + 1);
            scope_and_ids.push(&self.scope);
            for id in chunk {
                scope_and_ids.push(id);
            }
            let ids_only: Vec<&dyn rusqlite::ToSql> =
                chunk.iter().map(|s| s as &dyn rusqlite::ToSql).collect();

            // 1. Run count + latest run document per matter
            {
                let sql = format!(
                    "SELECT matter_id, COUNT(*), MAX(rowid) FROM run_documents
                     WHERE scope=? AND matter_id IN ({ph}) GROUP BY matter_id"
                );
                let mut stmt = self.db.prepare(&sql)?;
                let mut latest_rowids: Vec<(String, i64)> = Vec::new();
                let mut qrows = stmt.query(scope_and_ids.as_slice())?;
                while let Some(r) = qrows.next()? {
                    let mid: String = r.get(0)?;
                    let count: i64 = r.get(1)?;
                    let max_rowid: i64 = r.get(2)?;
                    if let Some(entry) = out.get_mut(&mid) {
                        entry.run_count = u64::try_from(count).unwrap_or(0);
                    }
                    latest_rowids.push((mid, max_rowid));
                }
                if !latest_rowids.is_empty() {
                    let r_ph = std::iter::repeat_n("?", latest_rowids.len())
                        .collect::<Vec<_>>()
                        .join(",");
                    let r_sql = format!(
                        "SELECT matter_id, document FROM run_documents WHERE scope=? AND rowid IN ({r_ph})"
                    );
                    let rowids: Vec<i64> = latest_rowids.iter().map(|(_, rid)| *rid).collect();
                    let mut r_params: Vec<&dyn rusqlite::ToSql> =
                        Vec::with_capacity(rowids.len() + 1);
                    r_params.push(&self.scope);
                    for rid in &rowids {
                        r_params.push(rid);
                    }
                    let mut rstmt = self.db.prepare(&r_sql)?;
                    let mut rrows = rstmt.query(r_params.as_slice())?;
                    while let Some(r) = rrows.next()? {
                        let mid: String = r.get(0)?;
                        let raw: String = r.get(1)?;
                        let doc: Value = decode(&raw)?;
                        if let Some(entry) = out.get_mut(&mid) {
                            entry.latest_host_status =
                                doc["hostStatus"].as_str().map(str::to_owned);
                            entry.latest_run = Some(doc);
                        }
                    }
                }
            }

            // 2. Collaboration events + latest seq + artifacts (v3+)
            if self.version >= 3 {
                {
                    let sql = format!(
                        "SELECT matter_id, COALESCE(MAX(seq), 0) FROM matter_events
                         WHERE matter_id IN ({ph}) GROUP BY matter_id"
                    );
                    let mut stmt = self.db.prepare(&sql)?;
                    let mut qrows = stmt.query(ids_only.as_slice())?;
                    while let Some(r) = qrows.next()? {
                        let mid: String = r.get(0)?;
                        let seq: i64 = r.get(1)?;
                        if let Some(entry) = out.get_mut(&mid) {
                            entry.latest_event_seq = seq;
                        }
                    }
                }
                {
                    let sql = format!(
                        "SELECT e.matter_id, e.kind, e.seq, e.blocking, e.event_id
                         FROM matter_events e
                         WHERE e.matter_id IN ({ph}) AND e.blocking=1
                           AND e.kind IN ('question','needs_you','revision_request')
                           AND NOT EXISTS (SELECT 1 FROM worker_mailbox q JOIN worker_mailbox a
                                ON a.run_id=q.run_id AND a.epoch=q.epoch AND a.reply_to_seq=q.seq
                                WHERE q.matter_id=e.matter_id AND q.kind='question' AND q.payload_json->>'eventId'=e.event_id
                                AND a.kind='answer' AND a.state='acked')
                           AND NOT EXISTS (
                               SELECT 1 FROM matter_events r
                               WHERE r.matter_id=e.matter_id
                                 AND r.reply_to_event_id IN (e.event_id,CAST(e.seq AS TEXT))
                                 AND r.kind IN ('reply','owner_reply','resolution')
                                 AND json_extract(r.payload_json,'$.staleRunReply') IS NOT 1
                           )
                           AND NOT (e.kind IN ('question','revision_request') AND ({}))
                         ORDER BY e.matter_id, e.seq DESC",
                        collaboration::run_event_superseded_sql()
                    );
                    let mut stmt = self.db.prepare(&sql)?;
                    let mut qrows = stmt.query(ids_only.as_slice())?;
                    while let Some(r) = qrows.next()? {
                        let mid: String = r.get(0)?;
                        if let Some(entry) = out.get_mut(&mid)
                            && entry.open_collaboration_events.len() < 20
                        {
                            entry.open_collaboration_events.push(serde_json::json!({
                                "kind": r.get::<_, String>(1)?,
                                "seq": r.get::<_, i64>(2)?,
                                "blocking": r.get::<_, i64>(3)? != 0,
                                "eventId": r.get::<_, String>(4)?,
                            }));
                        }
                    }
                }
                {
                    let sql = format!(
                        "SELECT a.matter_id, a.kind, a.run_id, a.version, a.relative_path, a.sha256, a.bytes, a.created_at
                         FROM matter_artifacts a
                         WHERE a.matter_id IN ({ph})
                           AND a.rowid = (
                               SELECT MAX(b.rowid) FROM matter_artifacts b
                               WHERE b.matter_id=a.matter_id AND b.kind=a.kind
                           )"
                    );
                    let mut stmt = self.db.prepare(&sql)?;
                    let mut qrows = stmt.query(ids_only.as_slice())?;
                    while let Some(r) = qrows.next()? {
                        let mid: String = r.get(0)?;
                        if let Some(entry) = out.get_mut(&mid) {
                            entry.latest_artifacts.push(MatterArtifactRecord {
                                matter_id: mid.clone(),
                                kind: r.get(1)?,
                                run_id: r.get(2)?,
                                version: r.get(3)?,
                                relative_path: r.get(4)?,
                                sha256: r.get(5)?,
                                bytes: r.get(6)?,
                                created_at: r.get(7)?,
                            });
                        }
                    }
                }
            }

            // 3. Open decision gates (v8+)
            if self.version >= 8 {
                let sql = format!(
                    "SELECT matter_id, json_object('workspaceId',scope,'matterId',matter_id,'gateId',gate_id,
                      'expectedMatterVersion',expected_matter_version,'version',version,'status',status,
                      'contextMd',context_md,'questions',json(questions_json),'answers',json(answers_json),
                      'createdByRunId',created_by_run_id,'createdAt',created_at,'updatedAt',updated_at,
                      'answeredAt',NULL,'sourceTurnId',NULLIF(created_by_run_id,''))
                     FROM decision_gates WHERE scope=? AND status='open' AND matter_id IN ({ph})"
                );
                let mut stmt = self.db.prepare(&sql)?;
                let mut qrows = stmt.query(scope_and_ids.as_slice())?;
                while let Some(r) = qrows.next()? {
                    let mid: String = r.get(0)?;
                    let raw: String = r.get(1)?;
                    if let Some(entry) = out.get_mut(&mid)
                        && entry.open_gate.is_none()
                    {
                        entry.open_gate = Some(decode(&raw)?);
                    }
                }
            }
        }

        // 4. Presentation records (v10+)
        if self.version >= 10 {
            let mut records =
                v10::read_matter_presentation_records_batch(self.db, self.scope, matter_ids)
                    .map_err(|_| MatterStoreError::Unavailable)?;
            for (mid, rec) in records.drain() {
                if let Some(entry) = out.get_mut(&mid) {
                    entry.presentation_records = Some(rec);
                }
            }
        }
        Ok(out)
    }

    /// Run count and the latest recorded host status. Latest follows insertion order.
    pub fn run_summary_signal(&self, id: &str) -> MatterStoreResult<(u64, Option<String>)> {
        let count: i64 = self.db.query_row(
            "SELECT COUNT(*) FROM run_documents WHERE scope=?1 AND matter_id=?2",
            params![self.scope, id],
            |row| row.get(0),
        )?;
        // A claimed or queued run may omit hostStatus. NULL is a missing signal, not a read failure.
        let latest = self
            .db
            .query_row(
                "SELECT json_extract(document,'$.hostStatus') FROM run_documents
             WHERE scope=?1 AND matter_id=?2 ORDER BY rowid DESC LIMIT 1",
                params![self.scope, id],
                |row| row.get::<_, Option<String>>(0),
            )
            .optional()?
            .flatten();
        Ok((u64::try_from(count).unwrap_or(0), latest))
    }

    /// A Worker session still claims this Matter, so cancelling it is not an empty-draft cleanup.
    pub fn has_matter_claim(&self, id: &str) -> MatterStoreResult<bool> {
        Ok(self.db.query_row(
            "SELECT EXISTS(SELECT 1 FROM matter_session_owners WHERE scope=?1 AND matter_id=?2)",
            params![self.scope, id],
            |row| row.get(0),
        )?)
    }
}

fn documents(
    rows: impl Iterator<Item = rusqlite::Result<String>>,
) -> MatterStoreResult<Vec<Value>> {
    rows.map(|row| decode(&row?)).collect()
}

/// Restricted transaction methods keep scope, sequence and CAS in the store.
pub struct MatterWrite<'a> {
    fence: Option<v10::Fence<'a>>,
    hook: Option<RevisionHook>,
    read: MatterRead<'a>,
}
impl<'a> std::ops::Deref for MatterWrite<'a> {
    type Target = MatterRead<'a>;
    fn deref(&self) -> &Self::Target {
        &self.read
    }
}

impl MatterWrite<'_> {
    pub fn create(&self, id: &str, mut document: Value) -> MatterStoreResult<Value> {
        let number: u64 = self.db.query_row(
            "INSERT INTO matter_numbers VALUES (?1,1) ON CONFLICT(scope) DO UPDATE
             SET last_number=last_number+1 RETURNING last_number",
            [self.scope],
            |row| row.get(0),
        )?;
        document["matterId"] = id.into();
        document["workspaceId"] = self.scope.into();
        document["number"] = number.into();
        self.create_live(id, number, &document)?;
        Ok(document)
    }

    pub fn verify(document: &Value, versions: MatterVersions) -> MatterStoreResult<()> {
        let revision = document["revision"]
            .as_u64()
            .ok_or(MatterStoreError::Invalid)?;
        let brief_revision = document["briefRevision"]
            .as_u64()
            .ok_or(MatterStoreError::Invalid)?;
        if revision != versions.revision
            || versions.brief_revision.is_some_and(|v| v != brief_revision)
        {
            return Err(MatterStoreError::RevisionConflict {
                revision,
                brief_revision,
            });
        }
        Ok(())
    }

    pub fn replace(
        &self,
        id: &str,
        versions: MatterVersions,
        document: &Value,
    ) -> MatterStoreResult<()> {
        if let Some(hook) = self.hook
            && matches!(document["status"].as_str(), Some("cancelled" | "delivered"))
            && self.get(id)?["status"] != document["status"]
        {
            hook(self, id, document, true)?;
        }
        if self.replace_live(id, versions, document)? != 1 {
            Self::verify(&self.get(id)?, versions)?;
            return Err(MatterStoreError::Unavailable);
        }
        if let Some(hook) = self.hook
            && document["revision"].as_u64() != Some(versions.revision)
        {
            hook(self, id, document, false)?;
        }
        Ok(())
    }

    pub fn activity(&self, id: &str, activity: &mut Activity) -> MatterStoreResult<()> {
        activity.seq = self.db.query_row(
            "UPDATE matters SET activity_seq=activity_seq+1 WHERE scope=?1 AND matter_id=?2 RETURNING activity_seq",
            params![self.scope, id], |r| r.get(0),
        )?;
        let projection_kind = match activity.kind.as_str() {
            "worker_coordination"
            | "matter_thread_message"
            | "matter_reviewed"
            | "run_accepted"
            | "external_linked"
            | "matter_force_closed"
            | "runtime_handoff"
            | "deliverable_linked" => Some(activity.kind.as_str()),
            _ => None,
        };
        self.db.execute(
            "INSERT INTO matter_activities VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10)",
            params![
                activity.activity_id,
                id,
                activity.seq,
                projection_kind.map_or(activity.kind.as_str(), |_| "status_changed"),
                activity.actor_kind,
                activity.body,
                encode(&activity.payload)?,
                activity.operation_id,
                activity.created_at,
                projection_kind,
            ],
        )?;
        Ok(())
    }

    /// Admits one source record only after its preceding source ordinal was consumed.
    /// The caller checks domain dependencies in this same writer transaction.
    pub fn admit_activity(
        &self,
        id: &str,
        stream: &str,
        ordinal: u64,
        source: (&str, &str),
        activity: &mut Activity,
    ) -> MatterStoreResult<bool> {
        let watermark = self.activity_watermark(id, stream)?;
        if ordinal <= watermark {
            let saved: (String, String) = self.db.query_row(
                "SELECT source_id,source_revision FROM matter_activity_admissions
                 WHERE matter_id=?1 AND stream=?2 AND ordinal=?3",
                params![id, stream, ordinal],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )?;
            return if (saved.0.as_str(), saved.1.as_str()) == source {
                Ok(false)
            } else {
                Err(MatterStoreError::OperationConflict)
            };
        }
        if ordinal != watermark + 1 {
            return Err(MatterStoreError::Invalid);
        }
        self.activity(id, activity)?;
        self.db.execute(
            "INSERT INTO matter_activity_admissions VALUES (?1,?2,?3,?4,?5,?6)",
            params![
                id,
                stream,
                ordinal,
                source.0,
                source.1,
                activity.activity_id
            ],
        )?;
        Ok(true)
    }

    pub fn link_run(
        &self,
        id: &str,
        session: &str,
        epoch: u64,
        run: &Value,
    ) -> MatterStoreResult<()> {
        self.db.execute(
            "INSERT INTO matter_session_owners VALUES (?1,?2,?3) ON CONFLICT DO NOTHING",
            params![self.scope, session, id],
        )?;
        if self.session_owner(session)?.as_deref() != Some(id) {
            return Err(MatterStoreError::SessionOwned);
        }
        self.bind_worker(id, session, epoch, run)
    }

    /// Release the coordination lease of the current settled run. An older
    /// episode cannot release a subsequent epoch of the same session.
    pub fn release_settled_run_lease(
        &self,
        id: &str,
        session: &str,
        epoch: u64,
        now_ms: i64,
    ) -> MatterStoreResult<()> {
        self.db.execute(
            "UPDATE matter_run_leases SET state='released', updated_at=?1
             WHERE matter_id=?2 AND state IN ('active','expired')
               AND follow_up_epoch=?5
               AND EXISTS (SELECT 1 FROM matter_runs
                    WHERE run_id=matter_run_leases.run_id AND scope=?4 AND matter_id=?2 AND session_id=?3
                      AND epoch=?5 AND state='settled')",
            params![now_ms.to_string(), id, session, self.scope, epoch],
        )?;
        Ok(())
    }

    pub fn cancel_pending_notices(&self, id: &str) -> MatterStoreResult<()> {
        self.db.execute("UPDATE worker_mailbox SET state='cancelled',version=version+1 WHERE matter_id=?2 AND state IN ('pending','leased') AND EXISTS(SELECT 1 FROM matters WHERE scope=?1 AND matter_id=?2)",params![self.scope,id])?;
        Ok(())
    }

    pub fn is_workspace_quarantined(&self) -> MatterStoreResult<bool> {
        Ok(self.db.query_row(
            "SELECT EXISTS(SELECT 1 FROM data_migration_markers WHERE workspace_id=?1 AND state IN ('copying','quarantined'))
             OR EXISTS(SELECT 1 FROM legacy_map WHERE workspace_id=?1 AND disposition='unknown')
             OR EXISTS(SELECT 1 FROM workspace_writer WHERE workspace_id=?1 AND mode='paused')",
            params![self.scope],
            |r| r.get(0),
        )?)
    }

    pub fn has_legacy_closeable_state(&self, id: &str) -> MatterStoreResult<bool> {
        Ok(self.db.query_row(
            "SELECT EXISTS(SELECT 1 FROM matter_runs WHERE scope=?1 AND matter_id=?2 AND state!='settled')
             OR EXISTS(SELECT 1 FROM matter_results WHERE workspace_id=?1 AND matter_id=?2
                AND (verification_status IN ('blocked','unknown')
                     OR execution_outcome='unknown'
                     OR finalization_status IN ('pending','running','failed','unknown')
                     OR timeline_delivery_status IN ('pending','dead_letter','unknown')
                     OR needs_user_action_kind IS NOT NULL))
             OR EXISTS(SELECT 1 FROM control_operations WHERE scope=?1 AND state IN ('pending','unknown')
                AND (subject_id=?2
                     OR subject_id IN (SELECT run_id FROM matter_runs WHERE scope=?1 AND matter_id=?2)
                     OR subject_id IN (SELECT session_id FROM matter_runs WHERE scope=?1 AND matter_id=?2)))
             OR EXISTS(SELECT 1 FROM worker_mailbox WHERE matter_id=?2 AND state IN ('pending','unknown'))
             OR EXISTS(SELECT 1 FROM decision_gates WHERE scope=?1 AND matter_id=?2 AND status='open')
             OR EXISTS(SELECT 1 FROM dispatch_preparations WHERE scope=?1 AND matter_id=?2 AND state IN ('unknown','blocked'))",
            params![self.scope, id],
            |r| r.get(0),
        )?)
    }

    /// ADR 164 Wave D (Module D3): Transactionally reconcile migrated/unconfirmed stuck state
    /// (`effect_unknown` runs, legacy `control_operations`, pending/unknown mailbox/gates/results)
    /// when no live worker process, active run lease, or active fence exists. Never bypasses
    /// quarantine or touches unrelated matters.
    pub fn reconcile_unknown_matter_state(
        &self,
        id: &str,
        operation_id: &str,
        reason: &str,
        now_ms: i64,
        now_iso: &str,
    ) -> MatterStoreResult<usize> {
        let has_live_execution: bool = self.db.query_row(
            "SELECT EXISTS(SELECT 1 FROM matter_runs WHERE scope=?1 AND matter_id=?2 AND state IN ('running','stopping'))
             OR EXISTS(SELECT 1 FROM matter_run_leases WHERE matter_id=?2 AND state='active')
             OR EXISTS(SELECT 1 FROM worker_fences f
                JOIN matter_runs r ON r.scope=f.scope AND r.session_id=f.session_id
                WHERE r.scope=?1 AND r.matter_id=?2 AND (f.fenced=1 OR f.disposition IN ('active','stopping')))
             OR EXISTS(SELECT 1 FROM worker_mailbox WHERE matter_id=?2 AND state='leased')",
            params![self.scope, id],
            |r| r.get(0),
        )?;
        if has_live_execution {
            return Err(MatterStoreError::Unavailable);
        }

        let mut reconciled = 0usize;
        reconciled += self.db.execute(
            "UPDATE matter_runs
             SET state='settled', ended_at=coalesce(ended_at, ?3), version=version+1
             WHERE scope=?1 AND matter_id=?2 AND state IN ('effect_unknown','waiting','reserved')",
            params![self.scope, id, now_ms],
        )?;
        let receipt_json = serde_json::json!({
            "reconciledBy": operation_id,
            "reason": reason,
            "at": now_ms,
        })
        .to_string();
        reconciled += self.db.execute(
            "UPDATE control_operations
             SET state='committed', receipt_json=?3, updated_at_ms=?4
             WHERE scope=?1 AND state IN ('pending','unknown')
               AND (subject_id=?2
                    OR subject_id IN (SELECT run_id FROM matter_runs WHERE scope=?1 AND matter_id=?2)
                    OR subject_id IN (SELECT session_id FROM matter_runs WHERE scope=?1 AND matter_id=?2))",
            params![self.scope, id, receipt_json, now_ms],
        )?;
        reconciled += self.db.execute(
            "UPDATE worker_mailbox
             SET state='cancelled', lease_owner=NULL, lease_until=NULL, version=version+1
             WHERE matter_id=?2 AND state IN ('pending','unknown')
               AND EXISTS(SELECT 1 FROM matters WHERE scope=?1 AND matter_id=?2)",
            params![self.scope, id],
        )?;
        reconciled += self.db.execute(
            "UPDATE decision_gates
             SET status='cancelled', answers_json=NULL, updated_at=?3, version=version+1
             WHERE scope=?1 AND matter_id=?2 AND status='open'",
            params![self.scope, id, now_iso],
        )?;
        reconciled += self.db.execute(
            "UPDATE gate_continuation
             SET state='committed', lease_owner=NULL, lease_until=NULL, version=version+1
             WHERE matter_id=?2 AND state IN ('pending','unknown')
               AND EXISTS(SELECT 1 FROM matters WHERE scope=?1 AND matter_id=?2)",
            params![self.scope, id],
        )?;
        reconciled += self.db.execute(
            "UPDATE dispatch_preparations
             SET plan_id=coalesce(plan_id, 'reconciled:' || operation_id),
                 selection_json=coalesce(selection_json, '{}'),
                 diagnostic_json=coalesce(diagnostic_json, json_object('reconciled', 1, 'operationId', ?3)),
                 state='cancelled'
             WHERE scope=?1 AND matter_id=?2 AND state IN ('unknown','blocked')",
            params![self.scope, id, operation_id],
        )?;
        reconciled += self.db.execute(
            "UPDATE matter_results
             SET finalization_status=CASE
                    WHEN finalization_status IN ('pending','running','failed','unknown') THEN 'superseded'
                    ELSE finalization_status END,
                 timeline_delivery_status=CASE
                    WHEN timeline_delivery_status IN ('pending','dead_letter','unknown') THEN 'none'
                    ELSE timeline_delivery_status END,
                 needs_user_action_kind=NULL,
                 needs_user_action_json=NULL,
                 version=version+1
             WHERE workspace_id=?1 AND matter_id=?2
               AND (finalization_status IN ('pending','running','failed','unknown')
                    OR timeline_delivery_status IN ('pending','dead_letter','unknown')
                    OR needs_user_action_kind IS NOT NULL)",
            params![self.scope, id],
        )?;
        self.db.execute(
            "UPDATE matters SET active_run_id=NULL WHERE scope=?1 AND matter_id=?2",
            params![self.scope, id],
        )?;
        Ok(reconciled)
    }

    /// Read the committed result during settlement, scoped to the original Matter.
    /// Request admission and caller retries still require fingerprint-checked replay.
    pub fn dispatch_receipt(
        &self,
        operation: &str,
        matter: &str,
    ) -> MatterStoreResult<Option<Value>> {
        let receipt: Option<String> = self.db.query_row(
            "SELECT receipt_json FROM matter_idempotency WHERE scope=?1 AND operation_id=?2 AND matter_id=?3",
            params![self.scope, operation, matter],
            |row| row.get(0),
        ).optional()?;
        receipt.as_deref().map(decode).transpose()
    }

    pub fn replace_operation_receipt(
        &self,
        operation: &str,
        matter: &str,
        receipt: &Value,
    ) -> MatterStoreResult<()> {
        self.db.execute("UPDATE matter_idempotency SET receipt_json=?1 WHERE scope=?2 AND operation_id=?3 AND matter_id=?4",
            params![encode(receipt)?,self.scope,operation,matter])?;
        Ok(())
    }

    pub fn set_intent_state(
        &self,
        id: i64,
        expected: &str,
        state: &str,
    ) -> MatterStoreResult<bool> {
        // Admission becomes unknown before launching the external effect.
        // Only its matching host receipt can commit a reserved operation.
        let (from, to) = match (expected, state) {
            ("pending", "dispatched" | "unknown") => ("pending", "unknown"),
            ("dispatched", "unknown") => ("unknown", "unknown"),
            ("dispatched" | "unknown", "settled") => ("unknown", "committed"),
            ("pending", "settled") => ("pending", "committed"),
            _ => return Err(MatterStoreError::Invalid),
        };
        Ok(self.db.execute("UPDATE control_operations SET state=?1,updated_at_ms=?2,
            receipt_json=CASE WHEN ?1='committed' THEN json_object('activityId',operation_id,'matterId',subject_id) ELSE NULL END
            WHERE rowid=?3 AND scope=?4 AND state=?5 AND principal='matter-execution' AND subject_id IN (SELECT matter_id FROM matter_documents WHERE scope=?4)",
            params![to,chrono::Utc::now().timestamp_millis(),id,self.scope,from])?==1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    // Only migration tests can admit a pre-cutover connection. There is no
    // legacy switch in the live opener, even when built with test-fixtures.
    impl MatterStore {
        pub(super) fn offline_read<T>(
            &self,
            scope: &str,
            f: impl FnOnce(Option<&MatterRead<'_>>) -> MatterStoreResult<T>,
        ) -> MatterStoreResult<T> {
            let Some(db) = self.connect(false)? else {
                return f(None);
            };
            db.execute_batch("CREATE TEMP VIEW matter_documents AS SELECT * FROM main.matters")?;
            f(Some(&MatterRead {
                scope,
                db: &db,
                version: check_version(&db)?,
            }))
        }
        pub(super) fn offline_write<T>(
            &self,
            scope: &str,
            f: impl FnOnce(&MatterWrite<'_>) -> MatterStoreResult<T>,
        ) -> MatterStoreResult<T> {
            let mut db = self.connect(true)?.ok_or(MatterStoreError::Unavailable)?;
            db.execute_batch("CREATE TEMP VIEW matter_documents AS SELECT * FROM main.matters")?;
            let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let value = f(&MatterWrite {
                fence: None,
                read: MatterRead {
                    scope,
                    db: &tx,
                    version: check_version(&tx)?,
                },
                hook: None,
            })?;
            tx.commit()?;
            Ok(value)
        }
    }
    impl MatterWrite<'_> {
        pub(super) fn seed_legacy_row(&self, id: &str, mut doc: Value) -> MatterStoreResult<()> {
            let n:i64=self.db.query_row("INSERT INTO matter_numbers VALUES (?,1) ON CONFLICT(scope) DO UPDATE SET last_number=last_number+1 RETURNING last_number",[self.scope],|r|r.get(0))?;
            doc["matterId"] = id.into();
            doc["workspaceId"] = self.scope.into();
            doc["number"] = n.into();
            self.db.execute(
                "INSERT INTO matters(matter_id,scope,number,document) VALUES(?,?,?,?)",
                params![id, self.scope, n, doc.to_string()],
            )?;
            Ok(())
        }
    }

    pub(super) fn live(home: &Path, scopes: &[&str]) -> MatterStore {
        const BOT: &str = "a9b31a2e-96eb-45cc-959f-c496ed78c292";
        let mut kernel = v10::MatterKernelV10::open_live(home).unwrap();
        let now = chrono::Utc::now().timestamp_millis();
        let host = crate::HostIdentity::new(
            "test-host",
            crate::HostSurface::Tui,
            std::process::id(),
            "fixture",
        )
        .unwrap();
        for scope in scopes {
            crate::HostLeaseStore::new(home)
                .acquire(scope, &host, now)
                .unwrap();
            kernel.register_bot(scope, BOT).unwrap();
            let state = kernel.workspace_writer_state(scope).unwrap().unwrap();
            kernel
                .acquire_or_renew_workspace_lease(
                    scope,
                    host.host_id(),
                    Some(state.generation),
                    now,
                    600_000,
                )
                .unwrap();
        }
        MatterStore::new(home).with_registration(|_, _| Some(BOT.to_owned()))
    }

    pub(super) fn document(title: &str) -> Value {
        json!({"title":title,"goal":"goal","doneMeans":"done","status":"pending","revision":1,
            "briefRevision":1,"origin":{"kind":"explicit_user","ref":"op"},"needsYou":false,
            "cancelSettling":false,"deliveryHistory":[],"createdAt":"2026-12-01T00:00:00Z",
            "updatedAt":"2026-12-01T00:00:00Z","lastEffectiveChangeAt":"2026-12-01T00:00:00Z"})
    }

    fn create(store: &MatterStore, id: &str, operation: &str) -> MatterStoreResult<MatterCommit> {
        store.mutate("scope", operation, &json!({"id":id}), |tx| {
            tx.create(id, document(id))
        })
    }

    #[test]
    fn wal_observation_preserves_integrity_and_version() {
        let dir = tempfile::tempdir().unwrap();
        let store = live(dir.path(), &["scope"]);
        create(&store, "sample", "operation").unwrap();
        let db = Connection::open(&store.path).unwrap();
        assert_eq!(
            db.pragma_query_value(None, "user_version", |r| r.get::<_, i64>(0))
                .unwrap(),
            11
        );
        assert_eq!(
            db.pragma_query_value(None, "quick_check", |r| r.get::<_, String>(0))
                .unwrap(),
            "ok"
        );
    }

    #[test]
    fn all_prior_versions_upgrade_and_paginate_scoped_tied_clocks_without_sorting() {
        for version in 0..=3 {
            let dir = tempfile::tempdir().unwrap();
            let store = MatterStore::new(dir.path());
            fs::create_dir_all(store.path.parent().unwrap()).unwrap();
            let old = Connection::open(&store.path).unwrap();
            if version > 0 {
                old.execute_batch(include_str!("matter/schema.sql"))
                    .unwrap();
                old.execute_batch("DROP INDEX matter_active_clock").unwrap();
                if version >= 2 {
                    old.execute_batch(include_str!("matter/dossier.sql"))
                        .unwrap();
                }
                if version == 3 {
                    old.execute_batch(include_str!("matter/collaboration_bus.sql"))
                        .unwrap();
                }
                old.pragma_update(None, "user_version", version).unwrap();
            }
            drop(old);
            let conn = store.connect(true).unwrap().unwrap();
            let at = "2026-12-01T00:00:00Z";
            for (scope, id, status, needs) in [
                ("s", "a", "pending", false),
                ("s", "b", "pending", false),
                ("s", "c", "pending", true),
                ("s", "d", "delivered", false),
                ("s", "e", "cancelled", false),
                ("s", "gone", "pending", true),
                ("s", "moved", "pending", false),
                ("other", "foreign", "pending", false),
            ] {
                let mut doc = document(id);
                doc["needsYou"] = needs.into();
                doc["status"] = status.into();
                if status == "delivered" {
                    doc["delivery"] = json!({"deliveredAt":at});
                }
                store
                    .offline_write(scope, |tx| tx.seed_legacy_row(id, doc))
                    .unwrap();
            }
            conn.execute("DELETE FROM matters WHERE matter_id='gone'", [])
                .unwrap();
            conn.execute("UPDATE matters SET document=json_set(document,'$.status','cancelled') WHERE matter_id='moved'",[]).unwrap();
            for (group, expected) in [
                (MatterGroup::Active, vec!["b", "a"]),
                (MatterGroup::NeedsYou, vec!["c"]),
                (MatterGroup::Delivered, vec!["d"]),
                (MatterGroup::Cancelled, vec!["moved", "e"]),
            ] {
                store
                    .offline_read("s", |read| -> MatterStoreResult<()> {
                        let read = read.unwrap();
                        let mut cursor = None;
                        let mut ids = Vec::new();
                        loop {
                            let rows = read.list(group, cursor, 1)?;
                            let Some(doc) = rows.first() else {
                                break;
                            };
                            ids.push(doc["matterId"].as_str().unwrap().to_owned());
                            cursor = Some((at, doc["number"].as_u64().unwrap()));
                        }
                        assert_eq!(ids, expected);
                        Ok(())
                    })
                    .unwrap();
                for cursor in [false, true] {
                    let mut stmt = conn
                        .prepare(&format!(
                            "EXPLAIN QUERY PLAN {}",
                            group
                                .list_sql(cursor)
                                .replace("matter_documents", "matters")
                        ))
                        .unwrap();
                    let mut rows = if cursor {
                        stmt.query(params!["s", 1, at, 99]).unwrap()
                    } else {
                        stmt.query(params!["s", 1]).unwrap()
                    };
                    let mut plan = String::new();
                    while let Some(row) = rows.next().unwrap() {
                        plan += &row.get::<_, String>(3).unwrap();
                    }
                    assert!(!plan.contains("USE TEMP B-TREE"), "{plan}");
                    if matches!(group, MatterGroup::Active | MatterGroup::NeedsYou) {
                        assert!(plan.contains("matter_active_clock"), "{plan}");
                    }
                }
            }
        }
    }

    #[test]
    fn request_read_connections_see_scope_revocation_and_reject_replaced_database() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = live(dir.path(), &["scope"]);
        create(&store, "mine", "create").unwrap();
        store.begin_read_request().unwrap();
        let get = |scope: &str| {
            store.read(scope, |read| {
                read.unwrap().list(MatterGroup::Active, None, 10)
            })
        };
        assert!(get("other").unwrap().is_empty());
        assert_eq!(get("scope").unwrap().len(), 1);
        let writer = Connection::open(&store.path).unwrap();
        writer
            .execute(
                "INSERT INTO matter_memory_erasures VALUES(x'11','pending',0)",
                [],
            )
            .unwrap();
        assert!(matches!(
            get("scope"),
            Err(MatterStoreError::ErasurePending)
        ));
        // No transaction spans requests for two scopes.
        assert_eq!(
            writer
                .query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |r| r
                    .get::<_, i64>(0))
                .unwrap(),
            0
        );
        #[cfg(unix)]
        {
            fs::rename(&store.path, store.path.with_extension("old")).unwrap();
            fs::File::create(&store.path).unwrap();
            assert!(matches!(get("scope"), Err(MatterStoreError::Unavailable)));
        }
    }

    #[test]
    fn matters_concurrent_numbers_idempotency_reopen_and_schema_fence() {
        let home = tempfile::tempdir().unwrap();
        let store = MatterStore::new(home.path());
        assert!(
            store
                .read("scope", |db| Ok::<_, MatterStoreError>(db.is_none()))
                .unwrap()
        );
        assert!(!home.path().join(MATTER_DATABASE).exists());
        let store = live(home.path(), &["scope"]);
        let threads: Vec<_> = (0..8)
            .map(|n| {
                let path = home.path().to_owned();
                std::thread::spawn(move || {
                    let store =
                        MatterStore::new(&path).with_registration(store.registration.unwrap());
                    create(&store, &format!("matter-{n}"), &format!("op-{n}"))
                        .unwrap()
                        .receipt["number"]
                        .as_u64()
                        .unwrap()
                })
            })
            .collect();
        let mut numbers: Vec<_> = threads.into_iter().map(|t| t.join().unwrap()).collect();
        numbers.sort_unstable();
        assert_eq!(numbers, (1..=8).collect::<Vec<_>>());
        assert!(create(&store, "matter-2", "op-2").unwrap().replay);
        assert!(matches!(
            create(&store, "another", "op-2"),
            Err(MatterStoreError::OperationConflict)
        ));
        let mut db = Connection::open(&store.path).unwrap();
        let tx = db.transaction().unwrap();
        assert!(
            tx.execute("UPDATE matters SET number=1 WHERE number=2", [])
                .is_err()
        );
        tx.execute("DELETE FROM matter_view_meta WHERE matter_id IN (SELECT matter_id FROM matters WHERE number=8)", []).unwrap();
        tx.execute("DELETE FROM matters WHERE number=8", [])
            .unwrap();
        tx.commit().unwrap();
        assert_eq!(
            create(&store, "next", "op-next").unwrap().receipt["number"],
            9
        );
        db.pragma_update(None, "user_version", 99).unwrap();
        db.execute_batch("PRAGMA wal_checkpoint(TRUNCATE)").unwrap();
        assert!(matches!(
            create(&store, "future", "op-future"),
            Err(MatterStoreError::Schema {
                found: 99,
                supported: 10
            })
        ));
        assert_eq!(
            db.query_row("PRAGMA user_version", [], |row| row.get::<_, i64>(0))
                .unwrap(),
            99
        );
    }

    #[test]
    fn activity_targets_continue_past_the_first_page() {
        let home = tempfile::tempdir().unwrap();
        let store = live(home.path(), &["scope"]);
        for number in 1..=101 {
            create(&store, &format!("matter-{number}"), &format!("op-{number}")).unwrap();
        }
        store
            .read("scope", |read| {
                let read = read.unwrap();
                let first = read.activity_targets(0, 100)?;
                assert_eq!(first.len(), 100);
                let second = read.activity_targets(first.last().unwrap().1, 100)?;
                assert_eq!(second, vec![("matter-101".to_owned(), 101)]);
                assert!(read.activity_targets(second[0].1, 100)?.is_empty());
                Ok::<_, MatterStoreError>(())
            })
            .unwrap();
    }

    #[test]
    fn matters_cas_fails_at_each_revision() {
        let home = tempfile::tempdir().unwrap();
        let store = live(home.path(), &["scope"]);
        let row = create(&store, "matter", "op").unwrap().receipt;
        for check in [
            MatterVersions {
                revision: 2,
                brief_revision: Some(1),
            },
            MatterVersions {
                revision: 1,
                brief_revision: Some(2),
            },
        ] {
            assert!(matches!(
                store.write("scope", |tx| tx.replace("matter", check, &row)),
                Err(MatterStoreError::RevisionConflict {
                    revision: 1,
                    brief_revision: 1
                })
            ));
        }
    }

    #[test]
    fn worker_lease_fences_previous_followup_epochs_and_queue_has_no_ttl() {
        let dir = tempfile::tempdir().unwrap();
        let store = live(dir.path(), &["scope"]);
        create(&store, "matter", "create").unwrap();
        let run = |state, epoch| {
            json!({
                "sessionId":"run","state":state,"followUpEpoch":epoch,
                "role":"worker","executionMode":"write"
            })
        };
        store
            .write("scope", |tx| {
                tx.link_run("matter", "run", 0, &run("queued", 0))
            })
            .unwrap();
        assert_eq!(store.reclaim_expired_run_leases(120_000).unwrap(), 0);
        let first = store
            .acquire_worker_run_lease("scope", "matter", "run", 0, 120_000)
            .unwrap();
        assert!(matches!(
            store.acquire_worker_run_lease("scope", "matter", "run", 0, 120_010),
            Err(MatterStoreError::SessionOwned)
        ));
        store
            .write("scope", |tx| -> MatterStoreResult<()> {
                // Simulate a completed epoch and verify its lease cannot release its successor.
                tx.db.execute("UPDATE matter_runs SET state='settled',version=version+1 WHERE session_id='run' AND epoch=0",[])?;
                tx.release_settled_run_lease("matter", "run", 0, 120_010)?;
                tx.link_run("matter", "run", 1, &run("queued", 1))?;
                Ok(())
            })
            .unwrap();
        let next = store
            .acquire_worker_run_lease("scope", "matter", "run", 1, 120_020)
            .unwrap();
        assert_eq!(next.follow_up_epoch, 1);
        assert_ne!(first.fencing_token, next.fencing_token);
        assert!(
            store
                .release_run_lease("scope", "run", first.fencing_token, 120_030)
                .is_err()
        );
        assert!(
            store
                .heartbeat_run_lease("scope", "run", first.fencing_token, 120_030)
                .is_err()
        );
        store
            .write("scope", |tx| {
                tx.release_settled_run_lease("matter", "run", 0, 120_030)
            })
            .unwrap();
        assert!(
            store
                .heartbeat_run_lease("scope", "run", next.fencing_token, 120_030)
                .is_ok()
        );
        assert!(
            store
                .acquire_worker_run_lease("scope", "matter", "run", 0, 120_040)
                .is_err()
        );
    }

    fn seed_legacy(version: i64) -> (tempfile::TempDir, MatterStore) {
        let home = tempfile::tempdir().unwrap();
        let store = MatterStore::new(home.path());
        fs::create_dir_all(store.path.parent().unwrap()).unwrap();
        let old = Connection::open(&store.path).unwrap();
        old.execute_batch(include_str!("matter/schema.sql"))
            .unwrap();
        if version >= 2 {
            old.execute_batch(include_str!("matter/dossier.sql"))
                .unwrap();
        }
        if version >= 3 {
            old.execute_batch(include_str!("matter/collaboration_bus.sql"))
                .unwrap();
        }
        if version >= 4 {
            old.execute_batch("ALTER TABLE matter_run_leases ADD COLUMN follow_up_epoch INTEGER NOT NULL DEFAULT 0; INSERT INTO matter_run_leases VALUES ('run','kept',9,1,60000,'expired','then',77);").unwrap();
        }
        old.pragma_update(None, "user_version", version).unwrap();
        let mut doc = document("kept");
        doc["claim"] = json!({"outcome":"unknown","executionEpoch":73});
        old.execute(
            "INSERT INTO matters(matter_id,scope,number,document) VALUES ('kept','scope',1,?1)",
            [doc.to_string()],
        )
        .unwrap();
        drop(old);
        (home, store)
    }

    #[test]
    fn v8_upgrade_and_single_winner_reservations() {
        let (_home, store) = seed_legacy(4);
        let old = Connection::open(&store.path).unwrap();
        for &(version, sql) in MIGRATIONS
            .iter()
            .flatten()
            .filter(|(version, _)| *version <= 8)
        {
            old.execute_batch(sql).unwrap();
            old.pragma_update(None, "user_version", version).unwrap();
        }
        drop(old);
        store
            .offline_write("scope", |tx| {
                assert_eq!(tx.version, 9);
                assert_eq!(tx.get("kept")?["claim"]["executionEpoch"], 73);
                assert!(matches!(
                    tx.consume_repair("turn"),
                    Err(MatterStoreError::Unavailable)
                ));
                assert!(tx.advance_successor("run", "handoff", "prepared", None)?);
                assert!(!tx.advance_successor("run", "other", "prepared", None)?);
                Ok::<_, MatterStoreError>(())
            })
            .unwrap();
        store
            .offline_write("scope", |tx| {
                assert!(tx.advance_successor("run", "handoff", "stopping_old", None)?);
                assert!(tx.advance_successor("run", "handoff", "activated", Some("next"))?);
                assert!(!tx.advance_successor("run", "handoff", "activated", Some("other"))?);
                Ok::<_, MatterStoreError>(())
            })
            .unwrap();
        let home = tempfile::tempdir().unwrap();
        let online = live(home.path(), &["scope"]);
        for expected in [true, false] {
            assert_eq!(
                online
                    .write("scope", |tx| tx.consume_repair("turn"))
                    .unwrap(),
                expected
            );
        }
        std::thread::scope(|threads| {
            let attempts = ["53", "54"].map(|op| {
                threads.spawn({
                    let db = &store;
                    move || {
                        db.offline_write("scope", |tx| tx.reserve_dispatch("anchor", op, "same"))
                            .unwrap()
                    }
                })
            });
            assert_eq!(
                attempts
                    .into_iter()
                    .filter_map(|t| t.join().unwrap())
                    .count(),
                1
            );
        });
    }

    #[test]
    fn legacy_versions_migrate_without_losing_rows_and_readonly_stays() {
        for version in [1_i64, 2, 3, 4] {
            let (_home, store) = seed_legacy(version);
            store
                .offline_read("scope", |r| {
                    let r = r.unwrap();
                    assert!(matches!(
                        r.armed_wait_count("kept"),
                        Err(MatterStoreError::Schema { .. })
                    ));
                    assert!(r.open_gate("kept").is_err());
                    assert!(r.has_unreconciled_fence("kept").is_err());
                    assert_eq!(check_version(r.db)?, version);
                    Ok::<_, MatterStoreError>(())
                })
                .unwrap();
            std::thread::scope(|scope| {
                for _ in 0..4 {
                    scope.spawn(||store.offline_write("scope", |tx| {
                        assert_eq!(tx.version,SCHEMA_VERSION);
                        assert_eq!(tx.get("kept")?["claim"],json!({"outcome":"unknown","executionEpoch":73}));
                        if version==4 {
                            assert_eq!(tx.db.query_row("SELECT follow_up_epoch FROM matter_run_leases WHERE run_id='run'",[],|r|r.get::<_,i64>(0))?,77);
                        }
                        Ok::<_,MatterStoreError>(())
                    }).unwrap());
                }
            });
            let row = store
                .offline_write("scope", |tx| {
                    tx.append_matter_event(
                        "kept",
                        MatterEventDraft {
                            event_id: "evt-1".into(),
                            kind: "progress".into(),
                            author_role: "host".into(),
                            author_id: "host".into(),
                            run_id: None,
                            reply_to_event_id: None,
                            blocking: false,
                            body: "still here".into(),
                            payload_json: "{}".into(),
                            artifact_path: None,
                            artifact_sha256: None,
                            created_at: "2026-12-08T00:00:00Z".into(),
                        },
                    )
                })
                .unwrap();
            assert_eq!(row.seq, 1);
            let second = store
                .offline_write("scope", |tx| {
                    tx.append_matter_event(
                        "kept",
                        MatterEventDraft {
                            event_id: "evt-2".into(),
                            kind: "question".into(),
                            author_role: "worker".into(),
                            author_id: "worker".into(),
                            run_id: Some("run-1".into()),
                            reply_to_event_id: None,
                            blocking: true,
                            body: "need a path".into(),
                            payload_json: "{}".into(),
                            artifact_path: Some("context/note.md".into()),
                            artifact_sha256: None,
                            created_at: "2026-12-08T00:00:01Z".into(),
                        },
                    )
                })
                .unwrap();
            assert_eq!(second.seq, 2);
            let listed = store
                .offline_read("scope", |tx| tx.unwrap().list_matter_events("kept", 1, 10))
                .unwrap();
            assert_eq!(listed.len(), 1);
            assert_eq!(listed[0].event_id, "evt-2");
            let doc = store
                .offline_read("scope", |read| read.unwrap().get("kept"))
                .unwrap();
            assert_eq!(doc["title"], "kept");
        }
        let (home, store) = seed_legacy(2);
        store
            .offline_read("scope", |read| {
                let read = read.unwrap();
                assert!(read.list_matter_events("kept", 0, 10)?.is_empty());
                assert_eq!(read.get("kept")?["title"], "kept");
                Ok::<_, MatterStoreError>(())
            })
            .unwrap();
        let conn = Connection::open(home.path().join(MATTER_DATABASE)).unwrap();
        assert_eq!(
            conn.query_row("PRAGMA user_version", [], |row| row.get::<_, i64>(0))
                .unwrap(),
            2
        );
        assert_eq!(
            conn.query_row(
                "SELECT count(*) FROM sqlite_master WHERE name='matter_events'",
                [],
                |row| row.get::<_, i64>(0),
            )
            .unwrap(),
            0
        );
    }

    #[test]
    fn run_lease_expires_without_touching_execution_resources() {
        let home = tempfile::tempdir().unwrap();
        let store = live(home.path(), &["scope"]);
        create(&store, "matter", "create").unwrap();
        let other = home
            .path()
            .join("project-runtime/execution-resources.sqlite");
        let resources = Connection::open(&other).unwrap();
        resources
            .execute_batch("CREATE TABLE resource_owners (id TEXT PRIMARY KEY); INSERT INTO resource_owners VALUES ('claim');")
            .unwrap();
        drop(resources);
        let lease = store
            .acquire_run_lease("scope", "matter", "run-1", 0)
            .unwrap();
        assert_eq!(lease.fencing_token, 1);
        assert_eq!(lease.ttl_ms, 60_000);
        assert!(matches!(
            store.acquire_run_lease("scope", "matter", "run-1", 1_000),
            Err(MatterStoreError::SessionOwned)
        ));
        assert_eq!(store.reclaim_expired_run_leases(60_000).unwrap(), 1);
        let renewed = store
            .acquire_run_lease("scope", "matter", "run-1", 60_000)
            .unwrap();
        assert_eq!(renewed.fencing_token, 2);
        store
            .heartbeat_run_lease("scope", "run-1", renewed.fencing_token, 61_000)
            .unwrap();
        store
            .release_run_lease("scope", "run-1", renewed.fencing_token, 62_000)
            .unwrap();
        let resources = Connection::open(&other).unwrap();
        assert_eq!(
            resources
                .query_row("SELECT id FROM resource_owners", [], |row| row
                    .get::<_, String>(0))
                .unwrap(),
            "claim"
        );
        let record = store
            .register_matter_artifact(
                "scope",
                MatterArtifactRecord {
                    matter_id: "matter".into(),
                    kind: "spec".into(),
                    run_id: String::new(),
                    version: 1,
                    relative_path: "spec.md".into(),
                    sha256: "ab".repeat(32),
                    bytes: 4,
                    created_at: "2026-12-08T00:00:00Z".into(),
                },
            )
            .unwrap();
        assert_eq!(record.relative_path, "spec.md");
        assert_eq!(
            store
                .latest_matter_artifacts("scope", "matter")
                .unwrap()
                .len(),
            1
        );
    }
}

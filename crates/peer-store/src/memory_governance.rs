//! Device-local ADR 140 governance. Markdown owns current memory text.
use crate::memory_markdown::credential_kind;
use hmac::{Hmac, Mac};
use peer_protocol::memory::{
    MemoryErrorCode as Code, MemoryMutationReceipt, MemoryMutationStatus as State,
    MemoryProvenance, MemoryRef, MemoryRevision, MemoryScopeKey, valid_memory_id,
};
use rusqlite::{
    Connection, Error as SqlError, ErrorCode as SqlCode, OpenFlags, OptionalExtension, Transaction,
    TransactionBehavior, params,
};
use serde::{Serialize, de::DeserializeOwned};
use serde_json::Value;
use sha2::Sha256;
use std::{
    path::{Path, PathBuf},
    thread,
    time::Duration,
};
mod erasure;
mod records;
pub use records::{
    CandidateChannel, CandidateRecord, CandidateState, MigrationProgress, PreferenceSuppression,
    SnapshotPayload, SnapshotRecord,
};

const SCHEMA: &str = r"
CREATE TABLE candidates(
  scope_key TEXT NOT NULL, candidate_id TEXT NOT NULL, revision INTEGER NOT NULL CHECK(revision>0),
  user_key TEXT NOT NULL, preference_key TEXT, channel TEXT NOT NULL CHECK(channel IN ('A','B','C')),
  state TEXT NOT NULL CHECK(state IN ('queued','paused','pending','conflict','accepted','rejected','invalid')),
  payload BLOB, source_refs BLOB NOT NULL, created_ms INTEGER NOT NULL, updated_ms INTEGER NOT NULL,
  PRIMARY KEY(scope_key,candidate_id));
CREATE INDEX candidates_queue ON candidates(scope_key,state,updated_ms,candidate_id);
CREATE TABLE suppression(
  user_key TEXT NOT NULL, preference_key TEXT NOT NULL, rejected_day TEXT NOT NULL,
  until_day TEXT NOT NULL, candidate_revision INTEGER NOT NULL, operation_id TEXT NOT NULL,
  PRIMARY KEY(user_key,preference_key));
CREATE TABLE snapshots(
  snapshot_id TEXT PRIMARY KEY NOT NULL, workspace_id TEXT NOT NULL, plan_id TEXT NOT NULL,
  session_id TEXT NOT NULL, revocation_epoch INTEGER NOT NULL CHECK(revocation_epoch>=0),
  frozen_payload BLOB NOT NULL, created_ms INTEGER NOT NULL,
  UNIQUE(workspace_id,plan_id,session_id));
CREATE TABLE revocation_state(
  scope_key TEXT PRIMARY KEY NOT NULL, revocation_epoch INTEGER NOT NULL CHECK(revocation_epoch>=0));
CREATE TABLE revoked_versions(
  scope_key TEXT NOT NULL REFERENCES revocation_state(scope_key), id TEXT NOT NULL, revision TEXT NOT NULL,
  epoch INTEGER NOT NULL, cause TEXT NOT NULL, operation_id TEXT NOT NULL,
  PRIMARY KEY(scope_key,id,revision));
CREATE TABLE purged_refs(
  scope_key TEXT NOT NULL, identity_token BLOB NOT NULL CHECK(length(identity_token)=32),
  PRIMARY KEY(scope_key,identity_token));
CREATE TABLE audit_log(
  operation_id TEXT NOT NULL, step INTEGER NOT NULL CHECK(step>=0), scope_key TEXT NOT NULL,
  kind TEXT NOT NULL, actor_ref TEXT NOT NULL, target_id TEXT, reason_code TEXT,
  prior_revision TEXT, new_revision TEXT, source_refs BLOB, batch_id TEXT,
  state TEXT NOT NULL CHECK(state IN ('prepared','committed','conflict','blocked')),
  prior_image BLOB, safe_receipt BLOB, occurred_ms INTEGER NOT NULL, PRIMARY KEY(operation_id,step));
CREATE INDEX audit_by_batch ON audit_log(scope_key,batch_id,step);
CREATE INDEX audit_by_revision ON audit_log(scope_key,target_id,new_revision,state);
CREATE TABLE migration_state(
  scope_key TEXT NOT NULL, source_key TEXT NOT NULL, source_sha TEXT NOT NULL,
  next_offset INTEGER NOT NULL CHECK(next_offset>=0), phase TEXT NOT NULL,
  receipt BLOB, PRIMARY KEY(scope_key,source_key));
CREATE TABLE memory_links(
  owner_kind TEXT NOT NULL CHECK(owner_kind IN ('audit','snapshot','candidate','managed_request','manual','draft','archive','legacy')),
  owner_key TEXT NOT NULL, scope_key TEXT NOT NULL, id TEXT NOT NULL, revision TEXT NOT NULL,
  PRIMARY KEY(owner_kind,owner_key,scope_key,id,revision));
CREATE INDEX memory_links_reverse ON memory_links(scope_key,id,revision,owner_kind,owner_key);
PRAGMA user_version = 1;
";

const TABLES: [&str; 9] = [
    "candidates",
    "suppression",
    "snapshots",
    "revocation_state",
    "revoked_versions",
    "purged_refs",
    "audit_log",
    "migration_state",
    "memory_links",
];
const DB_NAME: &str = "memory-governance.sqlite";
const BUSY_TIMEOUT: Duration = Duration::from_millis(30);
const BUSY_ATTEMPTS: usize = 5;

type Result<T> = std::result::Result<T, Code>;

/// The key must be the same device-local secret for the lifetime of this database.
/// The host resolves it before opening the store and retains it across upgrades.
pub struct MemoryGovernance {
    path: PathBuf,
    directory: std::sync::Arc<crate::platform::MemoryDirectory>,
    identity: crate::platform::MemoryFileKey,
    purge_key: [u8; 32],
    retrieval_connection: Option<std::sync::Mutex<Connection>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum OperationError {
    Busy,
    Code(Code),
}

impl From<SqlError> for OperationError {
    fn from(error: SqlError) -> Self {
        if matches!(
            error.sqlite_error_code(),
            Some(SqlCode::DatabaseBusy | SqlCode::DatabaseLocked)
        ) {
            Self::Busy
        } else {
            Self::Code(Code::MemoryGovernanceUnavailable)
        }
    }
}

impl From<Code> for OperationError {
    fn from(code: Code) -> Self {
        Self::Code(code)
    }
}

type DbResult<T> = std::result::Result<T, OperationError>;

impl MemoryGovernance {
    #[cfg(windows)]
    pub(crate) fn topic_manifest_mac(
        &self,
        scope: &MemoryScopeKey,
        payload: &[u8],
    ) -> Hmac<Sha256> {
        let mut mac =
            Hmac::<Sha256>::new_from_slice(&self.purge_key).expect("HMAC accepts a 32-byte key");
        mac.update(b"peer-memory-topic-manifest-v1\0");
        mac.update(scope.as_str().as_bytes());
        mac.update(b"\0");
        mac.update(payload);
        mac
    }

    /// Read the existing workspace fence without provisioning a database or purge key.
    pub fn existing_revocation_epoch(
        data_root: &Path,
        scope: &MemoryScopeKey,
    ) -> Result<Option<u64>> {
        Self::with_existing_reader(data_root, |conn| epoch(conn, scope))
    }

    fn with_existing_reader<T>(
        data_root: &Path,
        read: impl FnOnce(&Connection) -> DbResult<T>,
    ) -> Result<Option<T>> {
        let unavailable = Code::MemoryGovernanceUnavailable;
        match std::fs::symlink_metadata(data_root.join("project-runtime")) {
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(_) => return Err(unavailable),
            Ok(_) => (),
        }
        let dir =
            crate::platform::MemoryDirectory::root(data_root)?.child("project-runtime", false)?;
        let Some(identity) = dir.file_key(DB_NAME).map_err(|_| unavailable)? else {
            return Ok(None);
        };
        for sidecar in [
            "memory-governance.sqlite-wal",
            "memory-governance.sqlite-shm",
        ] {
            dir.file_key(sidecar).map_err(|_| unavailable)?;
        }
        let conn = Connection::open_with_flags(
            dir.path().join(DB_NAME),
            OpenFlags::SQLITE_OPEN_READ_ONLY
                | OpenFlags::SQLITE_OPEN_NOFOLLOW
                | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )
        .map_err(|_| unavailable)?;
        conn.busy_timeout(BUSY_TIMEOUT).map_err(|_| unavailable)?;
        conn.execute_batch("PRAGMA trusted_schema=OFF;")
            .map_err(|_| unavailable)?;
        let output = read(&conn).map_err(|_| unavailable)?;
        dir.check_current().map_err(|_| unavailable)?;
        if dir.file_key(DB_NAME).map_err(|_| unavailable)? != Some(identity) {
            return Err(unavailable);
        }
        Ok(Some(output))
    }

    /// Check an existing governance fence without opening it for writing.
    pub fn existing_references_admitted(
        data_root: &Path,
        purge_key: &[u8; 32],
        references: &[MemoryRef],
        legacy_identities: bool,
    ) -> Result<Option<bool>> {
        Self::with_existing_reader(data_root, |conn| {
            let tx = conn.unchecked_transaction()?;
            for reference in references {
                let scope = &reference.scope_key;
                let key = purge_token(purge_key, scope, &reference.id);
                let is_revoked = if legacy_identities {
                    identity_revoked(&tx, scope, &reference.id)?
                        || retired_legacy_revision(&tx, reference)?
                } else {
                    revoked(&tx, reference)?
                };
                if purged(&tx, scope, &key)? || is_revoked {
                    return Ok(false);
                }
            }
            Ok(true)
        })
    }

    /// Legacy rows cannot prove a canonical Markdown revision. Check their
    /// identities against the same revocation and erase fences as compatibility
    /// import, without provisioning a governance database during search.
    pub fn filter_legacy_search<T>(
        data_root: &Path,
        scope: &MemoryScopeKey,
        expected_epoch: u64,
        purge_key: &[u8; 32],
        rows: Vec<T>,
        reference: impl Fn(&T) -> Option<MemoryRef>,
    ) -> Result<Vec<T>> {
        Self::with_existing_reader(data_root, |conn| {
            let tx = conn.unchecked_transaction()?;
            if epoch(&tx, scope)? != expected_epoch {
                return Err(Code::MemoryGovernanceUnavailable.into());
            }
            let mut keep = Vec::new();
            for row in rows {
                let Some(r) = reference(&row) else {
                    continue;
                };
                if &r.scope_key == scope
                    && !identity_revoked(&tx, scope, &r.id)?
                    && !retired_legacy_revision(&tx, &r)?
                    && !purged(&tx, scope, &purge_token(purge_key, scope, &r.id))?
                {
                    keep.push(row);
                }
            }
            Ok(keep)
        })?
        .ok_or(Code::MemoryGovernanceUnavailable)
    }

    /// Open or initialize the device database under the explicitly selected data root.
    pub fn open(data_root: &Path, purge_key: [u8; 32]) -> Result<Self> {
        Self::open_mode(data_root, purge_key, false)
    }

    /// Use the existing store for one retrieval request. Retain the connection
    /// through ranking, admission and display. Each operation still reads the
    /// current database or commits its own transaction.
    pub fn open_for_retrieval(data_root: &Path, purge_key: [u8; 32]) -> Result<Self> {
        Self::open_mode(data_root, purge_key, true)
    }

    fn open_mode(data_root: &Path, purge_key: [u8; 32], retrieval: bool) -> Result<Self> {
        if purge_key == [0; 32] {
            return Err(Code::MemoryGovernanceUnavailable);
        }
        let directory = crate::platform::MemoryDirectory::root(data_root)?
            .child("project-runtime", !retrieval)?;
        let path = directory.path().join(DB_NAME);
        let _initialization = if retrieval {
            None
        } else {
            Some(
                crate::platform::DirectoryGuard::lock_nonblocking(directory.path())
                    .map_err(|_| Code::MemoryGovernanceUnavailable)?,
            )
        };
        let initialized = !retrieval
            && directory
                .create_empty_if_absent(DB_NAME)
                .map_err(|_| Code::MemoryGovernanceUnavailable)?;
        let existing_identity = || {
            directory
                .file_key(DB_NAME)
                .map_err(|_| Code::MemoryGovernanceUnavailable)?
                .ok_or(Code::MemoryGovernanceUnavailable)
        };
        #[cfg(unix)]
        let identity = existing_identity()?;
        #[cfg(windows)]
        let identity = if retrieval {
            // Hold the existing identity without FILE_SHARE_DELETE, like the
            // directory chain. The DB and parent names stay bound for this request.
            directory
                .pin_file_key(DB_NAME)
                .map_err(|_| Code::MemoryGovernanceUnavailable)?
        } else {
            existing_identity()?
        };
        let mut store = Self {
            path,
            directory,
            identity,
            purge_key,
            retrieval_connection: None,
        };
        let connection = store.retry(&|| false, || {
            let mut conn = store.connect(cfg!(windows) && retrieval)?;
            let check: String = conn.query_row("PRAGMA quick_check(1)", [], |row| row.get(0))?;
            if check != "ok" {
                return Err(Code::MemoryGovernanceUnavailable.into());
            }
            let journal = if retrieval {
                "PRAGMA journal_mode"
            } else {
                "PRAGMA journal_mode=WAL"
            };
            let wal: String = conn.query_row(journal, [], |row| row.get(0))?;
            if !wal.eq_ignore_ascii_case("wal") {
                return Err(Code::MemoryGovernanceUnavailable.into());
            }
            let behavior = if retrieval {
                TransactionBehavior::Deferred
            } else {
                TransactionBehavior::Immediate
            };
            let tx = conn.transaction_with_behavior(behavior)?;
            let version =
                tx.pragma_query_value(None, "user_version", |row| row.get::<_, u32>(0))?;
            if version == 0 && initialized {
                tx.execute_batch(SCHEMA)?;
            } else if version != 1 {
                return Err(Code::MemoryGovernanceUnavailable.into());
            }
            for table in TABLES {
                let present: bool = tx.query_row(
                    "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='table' AND name=?1)",
                    [table],
                    |row| row.get(0),
                )?;
                if !present {
                    return Err(Code::MemoryGovernanceUnavailable.into());
                }
            }
            if tx
                .query_row("PRAGMA foreign_key_check", [], |_| Ok(()))
                .optional()?
                .is_some()
            {
                return Err(Code::MemoryGovernanceUnavailable.into());
            }
            tx.commit()?;
            Ok(conn)
        })?;
        if initialized {
            store
                .directory
                .sync()
                .map_err(|_| Code::MemoryGovernanceUnavailable)?;
        }
        if retrieval {
            store.retrieval_connection = Some(std::sync::Mutex::new(connection));
        }
        Ok(store)
    }

    pub(crate) fn lock_file_transaction(&self) -> Result<crate::platform::DirectoryGuard> {
        self.directory
            .check_current()
            .map_err(|_| Code::MemoryGovernanceUnavailable)?;
        crate::platform::DirectoryGuard::lock_nonblocking(self.directory.path()).map_err(|err| {
            match err {
                crate::StoreError::LockBusy => Code::RevisionConflict,
                _ => Code::MemoryGovernanceUnavailable,
            }
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    fn check_binding(&self) -> DbResult<()> {
        self.directory
            .check_current()
            .map_err(|_| Code::MemoryGovernanceUnavailable)?;
        if self
            .directory
            .file_key(DB_NAME)
            .map_err(|_| Code::MemoryGovernanceUnavailable)?
            .as_ref()
            != Some(&self.identity)
        {
            return Err(Code::MemoryGovernanceUnavailable.into());
        }
        Ok(())
    }

    fn connect(&self, pinned: bool) -> DbResult<Connection> {
        let check = || -> DbResult<()> {
            if pinned {
                // The retained Windows handle excludes replacement. Still
                // confirm the directory name before and after opening SQLite.
                self.directory
                    .check_current()
                    .map_err(|_| Code::MemoryGovernanceUnavailable.into())
            } else {
                self.check_binding()
            }
        };
        check()?;
        // Reject symlinks, junctions and non-files in the database's sidecar slots.
        for name in [
            "memory-governance.sqlite-wal",
            "memory-governance.sqlite-shm",
        ] {
            self.directory
                .file_key(name)
                .map_err(|_| Code::MemoryGovernanceUnavailable)?;
        }
        let conn = Connection::open_with_flags(
            &self.path,
            OpenFlags::SQLITE_OPEN_READ_WRITE
                | OpenFlags::SQLITE_OPEN_NOFOLLOW
                | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?;
        conn.busy_timeout(BUSY_TIMEOUT)?;
        conn.execute_batch("PRAGMA foreign_keys=ON; PRAGMA synchronous=FULL; PRAGMA trusted_schema=OFF; PRAGMA temp_store=MEMORY;")?;
        check()?;
        Ok(conn)
    }

    fn with_connection<T>(&self, work: impl FnOnce(&mut Connection) -> DbResult<T>) -> DbResult<T> {
        if let Some(connection) = &self.retrieval_connection {
            let mut conn = connection
                .lock()
                .map_err(|_| Code::MemoryGovernanceUnavailable)?;
            #[cfg(unix)]
            self.check_binding()?;
            work(&mut conn)
        } else {
            work(&mut self.connect(false)?)
        }
    }

    fn retry<T>(
        &self,
        cancelled: &dyn Fn() -> bool,
        mut work: impl FnMut() -> DbResult<T>,
    ) -> Result<T> {
        for attempt in 0..BUSY_ATTEMPTS {
            if cancelled() {
                return Err(Code::Cancelled);
            }
            match work() {
                Ok(value) => return Ok(value),
                Err(OperationError::Code(code)) => return Err(code),
                Err(OperationError::Busy) if attempt + 1 < BUSY_ATTEMPTS => {
                    thread::sleep(Duration::from_millis(5 * (attempt as u64 + 1)));
                }
                Err(OperationError::Busy) => break,
            }
        }
        Err(Code::MemoryGovernanceUnavailable)
    }

    fn write<T>(
        &self,
        cancelled: &dyn Fn() -> bool,
        mut work: impl FnMut(&Transaction<'_>) -> DbResult<T>,
    ) -> Result<T> {
        self.retry(cancelled, || {
            self.with_connection(|conn| {
                let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
                let value = work(&tx)?;
                if cancelled() {
                    return Err(Code::Cancelled.into());
                }
                tx.commit()?;
                Ok(value)
            })
        })
    }

    fn read<T>(&self, mut work: impl FnMut(&Connection) -> DbResult<T>) -> Result<T> {
        self.retry(&|| false, || self.with_connection(|conn| work(conn)))
    }

    pub fn revocation_epoch(&self, scope: &MemoryScopeKey) -> Result<u64> {
        self.read(|conn| epoch(conn, scope))
    }

    /// Compatibility import cannot prove a legacy row's canonical revision.
    pub fn is_identity_revoked(&self, scope: &MemoryScopeKey, id: &str) -> Result<bool> {
        safe_id(id)?;
        self.read(|conn| identity_revoked(conn, scope, id))
    }

    /// Pin the revocation and purge decision through compatibility publication.
    /// The returned connection owns a read-only immediate transaction.
    pub fn guard_compatibility_publication(
        &self,
        identities: &[(MemoryScopeKey, String)],
    ) -> Result<CompatibilityPublication> {
        let connection = self.retry(&|| false, || {
            let connection = self.connect(false)?;
            connection.execute_batch("BEGIN IMMEDIATE")?;
            for (scope, id) in identities {
                self.admit_compatibility_identity(&connection, scope, id)?;
            }
            Ok(connection)
        })?;
        Ok(CompatibilityPublication {
            _connection: connection,
        })
    }

    fn admit_compatibility_identity(
        &self,
        connection: &Connection,
        scope: &MemoryScopeKey,
        id: &str,
    ) -> DbResult<()> {
        safe_id(id)?;
        if purged(connection, scope, &self.purge_token(scope, id))? {
            return Err(Code::Purged.into());
        }
        if identity_revoked(connection, scope, id)? {
            return Err(Code::Revoked.into());
        }
        Ok(())
    }

    pub fn is_revoked(&self, reference: &MemoryRef) -> Result<bool> {
        self.read(|conn| revoked(conn, reference))
    }

    /// A host revision retires these specific Legacy bytes while all prior
    /// identity-wide revocation and purge fences remain authoritative.
    pub fn retire_legacy_revision(
        &self,
        reference: &MemoryRef,
        operation: &str,
        at: i64,
    ) -> Result<()> {
        safe_id(operation)?;
        safe_id(&reference.id)?;
        self.write(&||false, |tx|{
            let inserted=tx.execute("INSERT OR IGNORE INTO audit_log (operation_id,step,scope_key,kind,actor_ref,target_id,new_revision,state,occurred_ms) VALUES (?1,0,?2,'legacy_revision_retired','local_memory',?3,?4,'committed',?5)",params![operation,reference.scope_key.as_str(),reference.id,reference.revision.as_str(),at])?;
            if inserted==1 {advance_epoch(tx,&reference.scope_key)?;}
            insert_link(tx,"audit",&journal_key(operation,0),reference)
        })
    }
    pub fn revoke(
        &self,
        reference: &MemoryRef,
        cause: Code,
        operation: &str,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<u64> {
        safe_id(operation)?;
        safe_id(&reference.id)?;
        self.write(cancelled, |tx| {
            revoke(tx, reference, cause.as_str(), operation)
        })
    }

    pub fn is_purged(&self, scope: &MemoryScopeKey, id: &str) -> Result<bool> {
        safe_id(id)?;
        let token = self.purge_token(scope, id);
        self.read(|conn| purged(conn, scope, &token))
    }

    /// Insert a durable identity fence. Physical erasure is the responsibility of the purge coordinator.
    pub fn mark_purged(
        &self,
        scope: &MemoryScopeKey,
        id: &str,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<u64> {
        safe_id(id)?;
        let token = self.purge_token(scope, id);
        self.write(cancelled, |tx| {
            if tx.execute(
                "INSERT OR IGNORE INTO purged_refs VALUES (?1,?2)",
                params![scope.as_str(), token],
            )? == 0
            {
                return epoch(tx, scope);
            }
            advance_epoch(tx, scope)
        })
    }

    fn purge_token(&self, scope: &MemoryScopeKey, id: &str) -> [u8; 32] {
        purge_token(&self.purge_key, scope, id)
    }

    pub(crate) fn check_admission(&self, reference: &MemoryRef) -> Result<()> {
        let token = self.purge_token(&reference.scope_key, &reference.id);
        self.read(|conn| admit_ref(conn, reference, &token))
    }

    // The request-scoped reader already holds the WAL open through admission.
    pub(crate) fn hold_retrieval_connection(&self) -> Result<Option<Connection>> {
        self.retry(&|| false, || {
            if self.retrieval_connection.is_some() {
                Ok(None)
            } else {
                self.connect(false).map(Some)
            }
        })
    }

    /// IDs whose trust depends on historical evidence must run full inspection
    /// even when preparing disposable index entries. A scope with revocations
    /// always uses full admission for changed files.
    pub(crate) fn index_review_ids(
        &self,
        scope: &MemoryScopeKey,
    ) -> Result<std::collections::BTreeSet<String>> {
        self.check_recovered(scope)?;
        self.read(|conn| {
            let mut q = conn.prepare("SELECT DISTINCT target_id FROM audit_log WHERE scope_key=?1
                AND target_id IS NOT NULL AND (kind='verification' OR reason_code='external_markdown_needs_reverify')")?;
            Ok(q.query_map([scope.as_str()], |row| row.get(0))?.collect::<rusqlite::Result<_>>()?)
        })
    }

    pub fn check_recovered(&self, scope: &MemoryScopeKey) -> Result<()> {
        self.read(|conn| check_recovered(conn, scope))
    }

    pub(crate) fn audit_mutation(
        &self,
        operation: &str,
        step: u32,
    ) -> Result<Option<JournalEntry>> {
        self.read(|conn| {
            let mut stmt = conn.prepare(&format!(
                "{JOURNAL_SELECT} WHERE kind='markdown_write' AND operation_id=?1 AND step=?2"
            ))?;
            stmt.query_row(params![operation, step], decode_journal)
                .optional()?
                .map(convert_journal)
                .transpose()
        })
    }

    pub(crate) fn prepare(
        &self,
        entry: &JournalEntry,
        prior: Option<&[u8]>,
        draft: &[u8],
        cancelled: &dyn Fn() -> bool,
    ) -> Result<()> {
        let details = safe_json(&entry.details)?;
        let sources = safe_json(&entry.provenance)?;
        let source_refs = safe_json(&entry.provenance.refs)?;
        let reference = entry.new_reference();
        let token = self.purge_token(&entry.scope, &entry.id);
        self.write(cancelled, |tx| {
            admit_ref(tx, &reference, &token)?;
            self.check_sources(tx, &entry.scope, &entry.provenance.refs)?;
            let unresolved: bool = tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM audit_log WHERE scope_key=?1 AND kind='markdown_write' AND state IN ('prepared','blocked'))",
                [entry.scope.as_str()], |row| row.get(0),
            )?;
            if unresolved {
                return Err(Code::CommitUnknown.into());
            }
            tx.execute(
                "INSERT INTO audit_log (operation_id,step,scope_key,kind,actor_ref,target_id,prior_revision,new_revision,batch_id,state,prior_image,safe_receipt,source_refs,occurred_ms)
                VALUES (?1,?2,?3,'markdown_write',?4,?5,?6,?7,?8,'prepared',?9,?10,?11,?12)",
                params![entry.operation, entry.step, entry.scope.as_str(), entry.actor, entry.id,
                    entry.previous.as_ref().map(MemoryRevision::as_str), entry.revision.as_str(),
                    entry.batch, prior, details, sources, entry.occurred_ms],
            )?;
            let key = journal_key(&entry.operation, entry.step);
            tx.execute(
                "INSERT INTO candidates VALUES (?1,?2,1,'host',NULL,'A','paused',?3,?4,?5,?5)",
                params![entry.scope.as_str(), key, draft, source_refs, entry.occurred_ms],
            )?;
            insert_link(tx, "draft", &key, &reference)?;
            insert_link(tx, "audit", &key, &reference)?;
            for source in &entry.provenance.refs {
                insert_link(tx, "audit", &key, source)?;
                insert_link(tx, "draft", &key, source)?;
            }
            if let Some(previous) = &entry.previous {
                insert_link(tx, "audit", &key, &MemoryRef { revision: previous.clone(), ..reference.clone() })?;
            }
            Ok(())
        })
    }

    pub(crate) fn finish(
        &self,
        entry: &JournalEntry,
        state: State,
        code: Option<Code>,
    ) -> Result<MemoryMutationReceipt> {
        let mut receipt = entry.receipt();
        receipt.status = state;
        receipt.code = code;
        self.write(&|| false, |tx| {
            let updated = tx.execute(
                "UPDATE audit_log SET state=?3,reason_code=?4 WHERE operation_id=?1 AND step=?2 AND state IN ('prepared','blocked')",
                params![entry.operation, entry.step, state.as_str(), code.map(Code::as_str)],
            )?;
            if updated != 1 {
                return Err(Code::CommitUnknown.into());
            }
            let key = journal_key(&entry.operation, entry.step);
            if state == State::Committed {
                let reference = entry.new_reference();
                admit_ref(tx, &reference, &self.purge_token(&entry.scope, &entry.id))?;
                self.check_sources(tx, &entry.scope, &entry.provenance.refs)?;
                if let Some(previous) = &entry.previous {
                    revoke(tx, &MemoryRef { revision: previous.clone(), ..entry.new_reference() }, "superseded", &entry.operation)?;
                }
                tx.execute("DELETE FROM memory_links WHERE owner_kind='draft' AND owner_key=?1", [&key])?;
                tx.execute("DELETE FROM candidates WHERE scope_key=?1 AND candidate_id=?2", params![entry.scope.as_str(), key])?;
            } else {
                tx.execute(
                    "UPDATE candidates SET state='conflict' WHERE scope_key=?1 AND candidate_id=?2",
                    params![entry.scope.as_str(), key],
                )?;
            }
            Ok(())
        })?;
        Ok(receipt)
    }

    pub(crate) fn pending(&self, scope: &MemoryScopeKey) -> Result<Vec<JournalEntry>> {
        self.read(|conn| {
            let mut stmt = conn.prepare(&format!("{JOURNAL_SELECT} WHERE scope_key=?1 AND kind='markdown_write' AND state IN ('prepared','blocked') ORDER BY occurred_ms,operation_id,step"))?;
            let rows = stmt.query_map([scope.as_str()], decode_journal)?;
            rows.map(|row| convert_journal(row?)).collect()
        })
    }

    pub(crate) fn stage_cleanup_pending(
        &self,
        scope: &MemoryScopeKey,
    ) -> Result<Vec<JournalEntry>> {
        self.read(|conn| {
            let mut stmt = conn.prepare(&format!("{JOURNAL_SELECT} WHERE scope_key=?1 AND kind='markdown_write' AND state IN ('committed','conflict') AND COALESCE(json_extract(CAST(safe_receipt AS TEXT),'$.stage_cleaned'),0)=0 ORDER BY occurred_ms,operation_id,step"))?;
            let rows = stmt.query_map([scope.as_str()], decode_journal)?;
            rows.map(|row| convert_journal(row?)).collect()
        })
    }

    pub(crate) fn mark_stage_cleaned(&self, entry: &JournalEntry) -> Result<()> {
        let details = safe_json(&JournalDetails {
            stage_cleaned: true,
            ..entry.details.clone()
        })?;
        self.write(&|| false, |tx| {
            tx.execute(
                "UPDATE audit_log SET safe_receipt=?3 WHERE operation_id=?1 AND step=?2 AND state IN ('committed','conflict')",
                params![entry.operation, entry.step, details],
            )?;
            Ok(())
        })
    }

    pub fn pending_draft(
        &self,
        scope: &MemoryScopeKey,
        operation: &str,
        step: u32,
    ) -> Result<Option<Vec<u8>>> {
        let key = journal_key(operation, step);
        self.read(|conn| Ok(conn.query_row(
            "SELECT payload FROM candidates WHERE scope_key=?1 AND candidate_id=?2 AND state='conflict'",
            params![scope.as_str(), key], |r| r.get(0),
        ).optional()?))
    }

    pub(crate) fn verification(
        &self,
        scope: &MemoryScopeKey,
        id: &str,
    ) -> Result<Option<Verification>> {
        self.read(|conn| {
            let row: Option<(String, Vec<u8>, Vec<u8>)> = conn.query_row(
                "SELECT a.new_revision,a.prior_image,a.source_refs FROM audit_log a
                 WHERE a.scope_key=?1 AND a.target_id=?2 AND a.kind='verification' AND a.state='committed'
                 AND NOT EXISTS(SELECT 1 FROM revoked_versions r WHERE r.scope_key=a.scope_key AND r.id=a.target_id AND r.revision=a.new_revision)
                 ORDER BY a.rowid DESC LIMIT 1",
                params![scope.as_str(), id], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            ).optional()?;
            row.map(|(revision, bytes, evidence)| Ok(Verification {
                revision: MemoryRevision::try_from(revision).map_err(|_| Code::MemoryGovernanceUnavailable)?,
                bytes,
                evidence: from_json(&evidence)?,
            })).transpose()
        })
    }

    pub(crate) fn bind_verification(
        &self,
        reference: &MemoryRef,
        bytes: &[u8],
        evidence: &[String],
        occurred_ms: i64,
    ) -> Result<()> {
        let token = self.purge_token(&reference.scope_key, &reference.id);
        let audit = VerificationAudit::new(reference, bytes, evidence, occurred_ms)?;
        self.write(&|| false, |tx| {
            admit_ref(tx, reference, &token)?;
            audit.insert(tx)
        })
    }

    pub(crate) fn observe_external(&self, observation: &ExternalObservation<'_>) -> Result<()> {
        let ExternalObservation {
            reference,
            previous,
            carry_evidence,
            bytes,
            occurred_ms,
        } = *observation;
        let token = self.purge_token(&reference.scope_key, &reference.id);
        let operation = format!("external-{}", uuid::Uuid::new_v4());
        let verification = carry_evidence
            .map(|evidence| VerificationAudit::new(reference, bytes, evidence, occurred_ms))
            .transpose()?;
        self.write(&|| false, |tx| {
            admit_ref(tx, reference, &token)?;
            let reason = if verification.is_some() { "external_markdown" } else { "external_markdown_needs_reverify" };
            tx.execute(
                "INSERT INTO audit_log (operation_id,step,scope_key,kind,actor_ref,target_id,reason_code,prior_revision,new_revision,state,occurred_ms)
                 VALUES (?1,0,?2,'external_markdown','local_user_edit',?3,?4,?5,?6,'committed',?7)",
                params![operation, reference.scope_key.as_str(), reference.id, reason, previous.revision.as_str(), reference.revision.as_str(), occurred_ms],
            )?;
            insert_link(tx, "audit", &journal_key(&operation, 0), reference)?;
            insert_link(tx, "audit", &journal_key(&operation, 0), previous)?;
            revoke(tx, previous, reason, &operation)?;
            // The old binding must stop resolving immediately, including after restart.
            tx.execute("UPDATE audit_log SET state='blocked' WHERE scope_key=?1 AND target_id=?2 AND new_revision=?3 AND kind='verification'",
                       params![previous.scope_key.as_str(), previous.id, previous.revision.as_str()])?;
            if let Some(verification) = &verification {
                verification.insert(tx)?;
            }
            Ok(())
        })
    }
}

fn epoch(conn: &Connection, scope: &MemoryScopeKey) -> DbResult<u64> {
    Ok(conn
        .query_row(
            "SELECT revocation_epoch FROM revocation_state WHERE scope_key=?1",
            [scope.as_str()],
            |row| row.get(0),
        )
        .optional()?
        .unwrap_or(0))
}

fn advance_epoch(tx: &Transaction<'_>, scope: &MemoryScopeKey) -> DbResult<u64> {
    Ok(tx.query_row(
        "INSERT INTO revocation_state VALUES (?1,1)
         ON CONFLICT(scope_key) DO UPDATE SET revocation_epoch=revocation_epoch+1
         WHERE revocation_epoch<9223372036854775807 RETURNING revocation_epoch",
        [scope.as_str()],
        |row| row.get(0),
    )?)
}

fn identity_revoked(conn: &Connection, scope: &MemoryScopeKey, id: &str) -> DbResult<bool> {
    Ok(conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM revoked_versions WHERE scope_key=?1 AND id=?2)",
        params![scope.as_str(), id],
        |row| row.get(0),
    )?)
}

/// Keeps compatibility publication linear with durable identity changes.
#[must_use]
pub struct CompatibilityPublication {
    _connection: Connection,
}

fn retired_legacy_revision(conn: &Connection, r: &MemoryRef) -> DbResult<bool> {
    Ok(conn.prepare_cached("SELECT EXISTS(SELECT 1 FROM audit_log WHERE kind='legacy_revision_retired' AND scope_key=?1 AND target_id=?2 AND new_revision=?3 AND state='committed')")?.query_row(params![r.scope_key.as_str(),r.id,r.revision.as_str()],|row|row.get(0))?)
}
fn revoked(conn: &Connection, reference: &MemoryRef) -> DbResult<bool> {
    Ok(conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM revoked_versions WHERE scope_key=?1 AND id=?2 AND revision=?3)",
        params![reference.scope_key.as_str(), reference.id, reference.revision.as_str()], |row| row.get(0),
    )?)
}

fn revoke(
    tx: &Transaction<'_>,
    reference: &MemoryRef,
    cause: &str,
    operation: &str,
) -> DbResult<u64> {
    let existing = tx
        .query_row(
            "SELECT epoch FROM revoked_versions WHERE scope_key=?1 AND id=?2 AND revision=?3",
            params![
                reference.scope_key.as_str(),
                reference.id,
                reference.revision.as_str()
            ],
            |row| row.get(0),
        )
        .optional()?;
    if let Some(existing) = existing {
        return Ok(existing);
    }
    let epoch = advance_epoch(tx, &reference.scope_key)?;
    tx.execute(
        "INSERT INTO revoked_versions VALUES (?1,?2,?3,?4,?5,?6)",
        params![
            reference.scope_key.as_str(),
            reference.id,
            reference.revision.as_str(),
            epoch,
            cause,
            operation
        ],
    )?;
    Ok(epoch)
}

fn purge_token(key: &[u8; 32], scope: &MemoryScopeKey, id: &str) -> [u8; 32] {
    let mut mac = Hmac::<Sha256>::new_from_slice(key).expect("HMAC accepts a 32-byte key");
    mac.update(b"peer-agent/adr140/purged-memory/v1\0");
    mac.update(scope.as_str().as_bytes());
    mac.update(b"\0");
    mac.update(id.as_bytes());
    mac.finalize().into_bytes().into()
}

fn purged(conn: &Connection, scope: &MemoryScopeKey, token: &[u8; 32]) -> DbResult<bool> {
    Ok(conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM purged_refs WHERE scope_key=?1 AND identity_token=?2)",
        params![scope.as_str(), token],
        |row| row.get(0),
    )?)
}

fn admit_ref(conn: &Connection, reference: &MemoryRef, token: &[u8; 32]) -> DbResult<()> {
    if purged(conn, &reference.scope_key, token)? {
        return Err(Code::Purged.into());
    }
    if revoked(conn, reference)? {
        return Err(Code::Revoked.into());
    }
    Ok(())
}

fn check_recovered(conn: &Connection, scope: &MemoryScopeKey) -> DbResult<()> {
    let pending: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM audit_log WHERE scope_key=?1 AND kind='markdown_write' AND state IN ('prepared','blocked'))",
        [scope.as_str()], |row| row.get(0),
    )?;
    if pending {
        return Err(Code::CommitUnknown.into());
    }
    Ok(())
}

fn external_observation_known(conn: &Connection, reference: &MemoryRef) -> DbResult<bool> {
    Ok(conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM audit_log WHERE scope_key=?1 AND target_id=?2 AND new_revision=?3
         AND kind='external_markdown')",
        params![reference.scope_key.as_str(), reference.id, reference.revision.as_str()],
        |row| row.get(0),
    )?)
}

fn insert_external_observation(
    tx: &Transaction<'_>,
    reference: &MemoryRef,
    occurred_ms: i64,
) -> DbResult<()> {
    let operation = format!("external-{}", uuid::Uuid::new_v4());
    tx.execute(
        "INSERT INTO audit_log (operation_id,step,scope_key,kind,actor_ref,target_id,reason_code,new_revision,state,occurred_ms)
         VALUES (?1,0,?2,'external_markdown','local_user_edit',?3,'external_markdown',?4,'committed',?5)",
        params![operation, reference.scope_key.as_str(), reference.id, reference.revision.as_str(), occurred_ms],
    )?;
    insert_link(tx, "audit", &journal_key(&operation, 0), reference)
}

fn find_committed_write(
    conn: &Connection,
    reference: &MemoryRef,
    filename: &str,
) -> DbResult<Option<JournalEntry>> {
    let mut stmt = conn.prepare(&format!("{JOURNAL_SELECT} WHERE kind='markdown_write' AND state='committed' AND scope_key=?1 AND target_id=?2 AND new_revision=?3 ORDER BY rowid DESC"))?;
    let rows = stmt.query_map(
        params![
            reference.scope_key.as_str(),
            reference.id,
            reference.revision.as_str()
        ],
        decode_journal,
    )?;
    for row in rows {
        let entry = convert_journal(row?)?;
        if entry.details.name == filename {
            return Ok(Some(entry));
        }
    }
    Ok(None)
}

fn insert_link(tx: &Transaction<'_>, kind: &str, key: &str, reference: &MemoryRef) -> DbResult<()> {
    safe_id(&reference.id)?;
    tx.execute(
        "INSERT OR IGNORE INTO memory_links VALUES (?1,?2,?3,?4,?5)",
        params![
            kind,
            key,
            reference.scope_key.as_str(),
            reference.id,
            reference.revision.as_str()
        ],
    )?;
    Ok(())
}

pub(crate) fn safe_id(value: &str) -> Result<()> {
    if credential_kind(value).is_some() {
        return Err(Code::Quarantined);
    }
    if !valid_memory_id(value) {
        return Err(Code::InvalidId);
    }
    Ok(())
}

pub(crate) fn safe_identity(value: &str) -> Result<()> {
    if credential_kind(value).is_some() {
        return Err(Code::Quarantined);
    }
    if value.is_empty() || value.len() > 512 || value.chars().any(char::is_control) {
        return Err(Code::InvalidId);
    }
    Ok(())
}

fn safe_json(value: &impl Serialize) -> Result<Vec<u8>> {
    let value = serde_json::to_value(value).map_err(|_| Code::MemoryGovernanceUnavailable)?;
    fn check(value: &Value) -> bool {
        match value {
            Value::String(value) => credential_kind(value).is_none(),
            Value::Array(values) => values.iter().all(check),
            Value::Object(values) => values
                .iter()
                .all(|(key, value)| credential_kind(key).is_none() && check(value)),
            _ => true,
        }
    }
    if !check(&value) {
        return Err(Code::Quarantined);
    }
    serde_json::to_vec(&value).map_err(|_| Code::MemoryGovernanceUnavailable)
}

fn from_json<T: DeserializeOwned>(payload: &[u8]) -> Result<T> {
    serde_json::from_slice(payload).map_err(|_| Code::MemoryGovernanceUnavailable)
}

pub(crate) struct Verification {
    pub revision: MemoryRevision,
    pub bytes: Vec<u8>,
    pub evidence: Vec<String>,
}

pub(crate) struct ExternalObservation<'a> {
    pub reference: &'a MemoryRef,
    pub previous: &'a MemoryRef,
    pub carry_evidence: Option<&'a [String]>,
    pub bytes: &'a [u8],
    pub occurred_ms: i64,
}

struct VerificationAudit<'a> {
    reference: &'a MemoryRef,
    bytes: &'a [u8],
    evidence: Vec<u8>,
    occurred_ms: i64,
    operation: String,
}
impl<'a> VerificationAudit<'a> {
    fn new(
        reference: &'a MemoryRef,
        bytes: &'a [u8],
        evidence: &[String],
        occurred_ms: i64,
    ) -> Result<Self> {
        if evidence.is_empty() {
            return Err(Code::NeedsReverify);
        }
        for source in evidence {
            safe_identity(source)?;
        }
        Ok(Self {
            reference,
            bytes,
            evidence: safe_json(&evidence)?,
            occurred_ms,
            operation: format!("verified-{}", uuid::Uuid::new_v4()),
        })
    }

    fn insert(&self, tx: &Transaction<'_>) -> DbResult<()> {
        tx.execute(
            "INSERT INTO audit_log (operation_id,step,scope_key,kind,actor_ref,target_id,new_revision,source_refs,state,prior_image,occurred_ms)
             VALUES (?1,0,?2,'verification','independent_verification',?3,?4,?5,'committed',?6,?7)",
            params![self.operation, self.reference.scope_key.as_str(), self.reference.id, self.reference.revision.as_str(), self.evidence, self.bytes, self.occurred_ms],
        )?;
        insert_link(
            tx,
            "audit",
            &journal_key(&self.operation, 0),
            self.reference,
        )
    }
}

fn journal_key(operation: &str, step: u32) -> String {
    format!("memory-write:{operation}:{step}")
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) struct JournalDetails {
    pub name: String,
    pub stage: String,
    pub prior_identity: Option<String>,
    pub staged_identity: Option<String>,
    #[serde(default)]
    pub windows_write_started: bool,
    #[serde(default)]
    pub stage_cleaned: bool,
}

pub(crate) struct JournalEntry {
    pub operation: String,
    pub step: u32,
    pub scope: MemoryScopeKey,
    pub actor: String,
    pub id: String,
    pub batch: Option<String>,
    pub previous: Option<MemoryRevision>,
    pub revision: MemoryRevision,
    pub state: State,
    pub code: Option<Code>,
    pub details: JournalDetails,
    pub provenance: MemoryProvenance,
    pub occurred_ms: i64,
}

impl JournalEntry {
    pub fn new_reference(&self) -> MemoryRef {
        MemoryRef {
            scope_key: self.scope.clone(),
            id: self.id.clone(),
            revision: self.revision.clone(),
        }
    }

    pub fn receipt(&self) -> MemoryMutationReceipt {
        MemoryMutationReceipt {
            mutation_id: self.operation.clone(),
            scope_key: self.scope.clone(),
            id: self.id.clone(),
            revision: Some(self.revision.clone()),
            previous_revision: self.previous.clone(),
            status: self.state,
            code: self.code,
            reason: None,
        }
    }
}

const JOURNAL_SELECT: &str = "SELECT operation_id,step,scope_key,actor_ref,target_id,batch_id,prior_revision,new_revision,state,reason_code,safe_receipt,source_refs,occurred_ms FROM audit_log";
type RawJournal = (
    String,
    u32,
    String,
    String,
    String,
    Option<String>,
    Option<String>,
    String,
    String,
    Option<String>,
    Vec<u8>,
    Vec<u8>,
    i64,
);

fn decode_journal(row: &rusqlite::Row<'_>) -> rusqlite::Result<RawJournal> {
    Ok((
        row.get(0)?,
        row.get(1)?,
        row.get(2)?,
        row.get(3)?,
        row.get(4)?,
        row.get(5)?,
        row.get(6)?,
        row.get(7)?,
        row.get(8)?,
        row.get(9)?,
        row.get(10)?,
        row.get(11)?,
        row.get(12)?,
    ))
}

fn convert_journal(row: RawJournal) -> DbResult<JournalEntry> {
    let (
        operation,
        step,
        scope,
        actor,
        id,
        batch,
        previous,
        revision,
        state,
        code,
        details,
        provenance,
        occurred_ms,
    ) = row;
    let decode = |value| serde_json::Value::String(value);
    Ok(JournalEntry {
        operation,
        step,
        scope: MemoryScopeKey::try_from(scope).map_err(|_| Code::MemoryGovernanceUnavailable)?,
        actor,
        id,
        batch,
        previous: previous
            .map(MemoryRevision::try_from)
            .transpose()
            .map_err(|_| Code::MemoryGovernanceUnavailable)?,
        revision: MemoryRevision::try_from(revision)
            .map_err(|_| Code::MemoryGovernanceUnavailable)?,
        state: serde_json::from_value(decode(state))
            .map_err(|_| Code::MemoryGovernanceUnavailable)?,
        code: code
            .map(|code| serde_json::from_value(decode(code)))
            .transpose()
            .map_err(|_| Code::MemoryGovernanceUnavailable)?,
        details: from_json(&details)?,
        provenance: from_json(&provenance)?,
        occurred_ms,
    })
}

impl MemoryGovernance {
    pub fn owns_root(&self, data_root: &Path) -> Result<bool> {
        let path = std::fs::canonicalize(data_root).map_err(|_| Code::InvalidScope)?;
        Ok(self.directory.path().parent() == Some(&path))
    }

    pub(crate) fn bound_data_root(
        &self,
        data_root: &Path,
    ) -> Result<std::sync::Arc<crate::platform::MemoryDirectory>> {
        self.directory.bound_parent(data_root)
    }

    pub(crate) fn record_stage(&self, entry: &JournalEntry) -> Result<()> {
        let details = safe_json(&entry.details)?;
        self.write(&|| false, |tx| {
            let changes = tx.execute(
                "UPDATE audit_log SET safe_receipt=?3 WHERE operation_id=?1 AND step=?2 AND state='prepared'",
                params![entry.operation, entry.step, details],
            )?;
            if changes != 1 {
                return Err(Code::CommitUnknown.into());
            }
            Ok(())
        })
    }

    pub(crate) fn record_external(&self, reference: &MemoryRef, occurred_ms: i64) -> Result<()> {
        if self.read(|conn| external_observation_known(conn, reference))? {
            return Ok(());
        }
        self.write(&|| false, |tx| {
            admit_ref(
                tx,
                reference,
                &self.purge_token(&reference.scope_key, &reference.id),
            )?;
            if !external_observation_known(tx, reference)? {
                insert_external_observation(tx, reference, occurred_ms)?;
            }
            Ok(())
        })
    }

    /// Indexing already verifies these ordinary Markdown versions. Record new
    /// external observations together so their first retrieval can stay read-only.
    pub(crate) fn record_indexed_observations(
        &self,
        scope: &MemoryScopeKey,
        observations: &[(&str, &str, &MemoryRevision)],
        occurred_ms: i64,
    ) -> Result<()> {
        // Release the writer between batches when rebuilding large scopes.
        for batch in observations.chunks(128) {
            self.write(&|| false, |tx| {
                check_recovered(tx, scope)?;
                for &(name, id, revision) in batch {
                    let reference = MemoryRef {
                        scope_key: scope.clone(),
                        id: id.to_owned(),
                        revision: revision.clone(),
                    };
                    match admit_ref(tx, &reference, &self.purge_token(scope, id)) {
                        Ok(()) => (),
                        Err(OperationError::Code(Code::Purged | Code::Revoked)) => continue,
                        Err(error) => return Err(error),
                    }
                    if !external_observation_known(tx, &reference)?
                        && find_committed_write(tx, &reference, name)?.is_none()
                    {
                        insert_external_observation(tx, &reference, occurred_ms)?;
                    }
                }
                Ok(())
            })?;
        }
        Ok(())
    }

    pub(crate) fn external_recheck(&self, reference: &MemoryRef) -> Result<bool> {
        self.read(|conn| {
            Ok(conn.query_row(
                "SELECT EXISTS(SELECT 1 FROM audit_log WHERE scope_key=?1 AND target_id=?2
             AND kind='external_markdown' AND reason_code='external_markdown_needs_reverify')",
                params![reference.scope_key.as_str(), reference.id],
                |row| row.get(0),
            )?)
        })
    }

    pub(crate) fn committed_write(
        &self,
        reference: &MemoryRef,
        filename: &str,
    ) -> Result<Option<JournalEntry>> {
        self.read(|conn| find_committed_write(conn, reference, filename))
    }

    pub(crate) fn invalidate_verification(
        &self,
        scope: &MemoryScopeKey,
        id: &str,
        code: Code,
    ) -> Result<()> {
        safe_id(id)?;
        if let Some(ver) = self.verification(scope, id)? {
            self.revoke(
                &MemoryRef {
                    scope_key: scope.clone(),
                    id: id.into(),
                    revision: ver.revision,
                },
                code,
                &format!("external-{}", uuid::Uuid::new_v4()),
                &|| false,
            )?;
        }
        Ok(())
    }
}

//! Durable SQLite storage for ResourceEdit drafts, blobs, operation bodies,
//! delivery snapshots, host ownership, and execution results.
//!
//! 100% compatible with existing `~/.peer-agent/project-runtime/<ws>/resource-edits/store.sqlite`
//! (`user_version = 2`). Never touches `v10/schema.sql`.

use super::state::{
    DraftMetadata, PersistedManifest, RESOURCE_EDIT_EXECUTION_BYTES,
    RESOURCE_EDIT_EXECUTION_TOTAL_BYTES, RESOURCE_EDIT_POSTLUDE_BYTES, RESOURCE_EDIT_TEXT_BYTES,
    RESOURCE_TEXT_DRAFT_LIMIT, ReduceEvent, ResourceEditExecutionRecord, ResourceEditOperation,
    ResourceEditPostlude, ResourceEditState, ResourceEditViewHandle, ResourceEditWriter,
    ResourceTextDraft, ResourceTextSnapshot, WriterBinding, execution_matches_operation, is_digest,
    is_token, normalize_snapshot, reduce_resource_edit, replace_argument_payload_json,
    sha256_prefixed, valid_resource_edit_text, validate_and_recover_manifest,
};
use rusqlite::{Connection, OpenFlags, OptionalExtension, params};
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet},
    fs,
    path::{Path, PathBuf},
    sync::Mutex,
};

const MANIFEST_BYTES: usize = 2 * 1024 * 1024;
const BLOB_BYTES: usize = 64 * 1024 * 1024;
const RECEIPT_RESERVE: usize = 32 * 1024;
const EXEC_SLOT: usize = RESOURCE_EDIT_EXECUTION_BYTES + RESOURCE_EDIT_POSTLUDE_BYTES;

struct WorkspaceDbContext {
    conn: Connection,
    workspace_id: String,
    writers: Vec<WriterBinding>,
    writer_sequence: u64,
    schema_version: i32,
}

pub(crate) struct ResourceEditStorage {
    data_home: PathBuf,
    host_epoch: String,
    inner: Mutex<StorageInner>,
}

struct StorageInner {
    disposed: bool,
    contexts: HashMap<String, WorkspaceDbContext>,
}

pub(crate) struct ApplySuccess {
    pub(crate) draft: Option<ResourceTextDraft>,
    pub(crate) writer: Option<ResourceEditWriter>,
    pub(crate) operation: Option<ResourceEditOperation>,
    pub(crate) execute: Option<bool>,
    pub(crate) changed: bool,
}

pub(crate) struct InspectResult {
    pub(crate) manifest: PersistedManifest,
    pub(crate) host_owned_here: bool,
}

pub(crate) struct OperationTextResult {
    pub(crate) operation: ResourceEditOperation,
    pub(crate) base_text: String,
    pub(crate) text: String,
}

pub(crate) struct ExecutionLookup {
    pub(crate) record: ResourceEditExecutionRecord,
    pub(crate) postlude: Option<ResourceEditPostlude>,
}

fn sqlite_error_code(err: &rusqlite::Error) -> &'static str {
    if let rusqlite::Error::SqliteFailure(ffi, _) = err
        && matches!(
            ffi.code,
            rusqlite::ErrorCode::DatabaseBusy | rusqlite::ErrorCode::DatabaseLocked
        )
    {
        return "RESOURCE_EDIT_STORAGE_BUSY";
    }
    "RESOURCE_EDIT_STORAGE_UNAVAILABLE"
}

fn is_pid_alive(pid: u32) -> bool {
    if pid == 0 {
        return true;
    }
    if pid == std::process::id() {
        return true;
    }
    #[cfg(unix)]
    {
        // Safe zero-unsafe liveness probe matching Node `process.kill(pid, 0)`.
        std::process::Command::new("kill")
            .args(["-0", &pid.to_string()])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
    }
    #[cfg(not(unix))]
    {
        let _ = pid;
        true
    }
}

fn ensure_private_dir(parent: &Path, name: &str) -> Result<PathBuf, &'static str> {
    let location = parent.join(name);
    if !location.exists() {
        fs::create_dir(&location).map_err(|_| "RESOURCE_EDIT_STORAGE_UNAVAILABLE")?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(&location, fs::Permissions::from_mode(0o700));
        }
    }
    let meta = fs::symlink_metadata(&location).map_err(|_| "RESOURCE_EDIT_STORAGE_UNAVAILABLE")?;
    if !meta.is_dir() || meta.file_type().is_symlink() {
        return Err("RESOURCE_EDIT_STORAGE_UNAVAILABLE");
    }
    Ok(location)
}

fn assert_plain_file(path: &Path) -> Result<(), &'static str> {
    if !path.exists() {
        return Ok(());
    }
    let meta = fs::symlink_metadata(path).map_err(|_| "RESOURCE_EDIT_STORAGE_UNAVAILABLE")?;
    if !meta.is_file() || meta.file_type().is_symlink() {
        return Err("RESOURCE_EDIT_STORAGE_UNAVAILABLE");
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if meta.nlink() != 1 {
            return Err("RESOURCE_EDIT_STORAGE_UNAVAILABLE");
        }
    }
    Ok(())
}

fn create_execution_tables(conn: &Connection) -> Result<(), &'static str> {
    let sql = format!(
        "CREATE TABLE execution_results(\
         requestId TEXT PRIMARY KEY, \
         value TEXT NOT NULL CHECK(length(CAST(value AS BLOB))<={RESOURCE_EDIT_EXECUTION_BYTES}), \
         digest TEXT NOT NULL, \
         postlude TEXT CHECK(postlude IS NULL OR length(CAST(postlude AS BLOB))<={RESOURCE_EDIT_POSTLUDE_BYTES}), \
         postludeDigest TEXT, \
         CHECK((postlude IS NULL)=(postludeDigest IS NULL)));"
    );
    conn.execute_batch(&sql).map_err(|e| sqlite_error_code(&e))
}

impl ResourceEditStorage {
    pub(crate) fn new(data_home: PathBuf) -> Self {
        Self {
            data_home,
            host_epoch: uuid::Uuid::new_v4().to_string(),
            inner: Mutex::new(StorageInner {
                disposed: false,
                contexts: HashMap::new(),
            }),
        }
    }

    fn project_runtime_root(&self) -> PathBuf {
        self.data_home.join("project-runtime")
    }

    fn connect<'a>(
        &self,
        inner: &'a mut StorageInner,
        workspace_id: &str,
        create: bool,
    ) -> Result<Option<&'a mut WorkspaceDbContext>, &'static str> {
        if inner.disposed || !is_token(workspace_id) {
            return Err("RESOURCE_EDIT_STORAGE_UNAVAILABLE");
        }
        if inner.contexts.contains_key(workspace_id) {
            return Ok(inner.contexts.get_mut(workspace_id));
        }

        let supplied = self.project_runtime_root();
        if !supplied.exists() {
            if !create {
                return Ok(None);
            }
            fs::create_dir_all(&supplied).map_err(|_| "RESOURCE_EDIT_STORAGE_UNAVAILABLE")?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let _ = fs::set_permissions(&supplied, fs::Permissions::from_mode(0o700));
            }
        }
        let root = fs::canonicalize(&supplied).map_err(|_| "RESOURCE_EDIT_STORAGE_UNAVAILABLE")?;
        let workspace_dir = root.join(workspace_id);
        let folder = workspace_dir.join("resource-edits");
        let file = folder.join("store.sqlite");
        if !create && !file.exists() {
            return Ok(None);
        }
        ensure_private_dir(&root, workspace_id)?;
        ensure_private_dir(&workspace_dir, "resource-edits")?;
        for suffix in ["", "-wal", "-shm", "-journal"] {
            let mut p = file.as_os_str().to_os_string();
            p.push(suffix);
            assert_plain_file(Path::new(&p))?;
        }
        if !file.exists() {
            let f = fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&file)
                .map_err(|_| "RESOURCE_EDIT_STORAGE_UNAVAILABLE")?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let _ = f.set_permissions(fs::Permissions::from_mode(0o600));
            }
            drop(f);
        }

        let conn = Connection::open_with_flags(
            &file,
            OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_CREATE,
        )
        .map_err(|e| sqlite_error_code(&e))?;

        let init_res: Result<WorkspaceDbContext, &'static str> = (|| {
            conn.execute_batch("PRAGMA busy_timeout=0;")
                .map_err(|e| sqlite_error_code(&e))?;
            let version: i32 = conn
                .query_row("PRAGMA user_version", [], |r| r.get(0))
                .map_err(|e| sqlite_error_code(&e))?;
            if !matches!(version, 0..=2) {
                return Err("RESOURCE_EDIT_STORAGE_UNAVAILABLE");
            }
            let qc: String = conn
                .query_row("PRAGMA quick_check", [], |r| r.get(0))
                .map_err(|e| sqlite_error_code(&e))?;
            if qc != "ok" {
                return Err("RESOURCE_EDIT_STORAGE_UNAVAILABLE");
            }
            if version == 0 {
                let count: i64 = conn
                    .query_row(
                        "SELECT COUNT(*) FROM sqlite_master WHERE type='table'",
                        [],
                        |r| r.get(0),
                    )
                    .map_err(|e| sqlite_error_code(&e))?;
                if count > 0 {
                    return Err("RESOURCE_EDIT_STORAGE_UNAVAILABLE");
                }
            }
            conn.execute_batch(
                "PRAGMA journal_mode=WAL; PRAGMA synchronous=FULL; \
                 PRAGMA journal_size_limit=8388608; PRAGMA wal_autocheckpoint=256;",
            )
            .map_err(|e| sqlite_error_code(&e))?;

            if version == 0 {
                conn.execute_batch(&format!(
                    "BEGIN IMMEDIATE;\
                     CREATE TABLE manifest(id INTEGER PRIMARY KEY CHECK(id=1), revision INTEGER NOT NULL, value TEXT NOT NULL CHECK(length(CAST(value AS BLOB)) <= {MANIFEST_BYTES}));\
                     CREATE TABLE blobs(digest TEXT PRIMARY KEY, body BLOB NOT NULL, bytes INTEGER NOT NULL CHECK(bytes>=0 AND bytes<={RESOURCE_EDIT_TEXT_BYTES} AND bytes=length(body)));\
                     CREATE TABLE operation_bodies(requestId TEXT PRIMARY KEY, baseBlob TEXT NOT NULL, proposedBlob TEXT NOT NULL);\
                     CREATE TABLE delivery_snapshots(id TEXT PRIMARY KEY, value TEXT NOT NULL CHECK(length(CAST(value AS BLOB))<=65536), blob TEXT);\
                     CREATE TABLE host_owner(id INTEGER PRIMARY KEY CHECK(id=1), pid INTEGER NOT NULL, epoch TEXT NOT NULL);"
                ))
                .map_err(|e| sqlite_error_code(&e))?;
                create_execution_tables(&conn)?;
                conn.execute_batch("PRAGMA user_version=2; COMMIT;")
                    .map_err(|e| sqlite_error_code(&e))?;
            }

            let schema_version = if version == 0 { 2 } else { version };
            let mut expected = vec![
                "blobs",
                "delivery_snapshots",
                "host_owner",
                "manifest",
                "operation_bodies",
            ];
            if schema_version == 2 {
                expected.push("execution_results");
            }
            expected.sort();
            let mut stmt = conn
                .prepare(
                    "SELECT name FROM sqlite_master WHERE type='table' AND name NOT LIKE 'sqlite_%'",
                )
                .map_err(|e| sqlite_error_code(&e))?;
            let mut actual: Vec<String> = stmt
                .query_map([], |r| r.get(0))
                .map_err(|e| sqlite_error_code(&e))?
                .collect::<Result<Vec<_>, _>>()
                .map_err(|e| sqlite_error_code(&e))?;
            actual.sort();
            drop(stmt);
            let expected_s: Vec<String> = expected.iter().map(|s| (*s).to_owned()).collect();
            if actual != expected_s {
                return Err("RESOURCE_EDIT_STORAGE_UNAVAILABLE");
            }

            let mut ctx = WorkspaceDbContext {
                conn,
                workspace_id: workspace_id.to_owned(),
                writers: Vec::new(),
                writer_sequence: 0,
                schema_version,
            };
            if version == 1 {
                ctx.conn
                    .execute_batch("BEGIN IMMEDIATE;")
                    .map_err(|e| sqlite_error_code(&e))?;
                let epoch = self.claim_or_read_owner(&ctx.conn, true)?;
                self.load_manifest(&ctx, &epoch)?;
                create_execution_tables(&ctx.conn)?;
                ctx.conn
                    .execute_batch("PRAGMA user_version=2; COMMIT;")
                    .map_err(|e| sqlite_error_code(&e))?;
                ctx.schema_version = 2;
            }
            Ok(ctx)
        })();

        let ctx = init_res?;
        inner.contexts.insert(workspace_id.to_owned(), ctx);
        Ok(inner.contexts.get_mut(workspace_id))
    }

    fn claim_or_read_owner(&self, conn: &Connection, claim: bool) -> Result<String, &'static str> {
        let row: Option<(i64, String)> = conn
            .query_row("SELECT pid, epoch FROM host_owner WHERE id=1", [], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .optional()
            .map_err(|e| sqlite_error_code(&e))?;

        let my_pid = i64::from(std::process::id());
        if let Some((pid, epoch)) = row {
            if epoch == self.host_epoch && pid == my_pid {
                return Ok(self.host_epoch.clone());
            }
            let alive = u32::try_from(pid).map(is_pid_alive).unwrap_or(true);
            if !is_token(&epoch) || alive {
                if claim {
                    return Err("RESOURCE_EDIT_HOST_BUSY");
                }
                return Ok(epoch);
            }
        }
        if claim {
            conn.execute(
                "INSERT OR REPLACE INTO host_owner VALUES(1, ?1, ?2)",
                params![my_pid, &self.host_epoch],
            )
            .map_err(|e| sqlite_error_code(&e))?;
        }
        Ok(self.host_epoch.clone())
    }

    fn read_blob(conn: &Connection, hash: &str) -> Result<String, &'static str> {
        if !is_digest(hash) {
            return Err("RESOURCE_EDIT_STORAGE_UNAVAILABLE");
        }
        let row: Option<(Vec<u8>, i64)> = conn
            .query_row(
                "SELECT body, bytes FROM blobs WHERE digest=?1",
                params![hash],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .map_err(|e| sqlite_error_code(&e))?;
        let Some((body, bytes)) = row else {
            return Err("RESOURCE_EDIT_STORAGE_UNAVAILABLE");
        };
        if bytes < 0
            || bytes as usize > RESOURCE_EDIT_TEXT_BYTES
            || body.len() != bytes as usize
            || sha256_prefixed(&body) != hash
        {
            return Err("RESOURCE_EDIT_STORAGE_UNAVAILABLE");
        }
        let text = String::from_utf8(body).map_err(|_| "RESOURCE_EDIT_STORAGE_UNAVAILABLE")?;
        if !valid_resource_edit_text(&text) {
            return Err("RESOURCE_EDIT_STORAGE_UNAVAILABLE");
        }
        Ok(text)
    }

    fn put_blob(conn: &Connection, text: &str) -> Result<String, &'static str> {
        if !valid_resource_edit_text(text) {
            return Err("RESOURCE_EDIT_TEXT_LIMIT");
        }
        let hash = sha256_prefixed(text.as_bytes());
        let existing: Option<i64> = conn
            .query_row(
                "SELECT bytes FROM blobs WHERE digest=?1",
                params![&hash],
                |r| r.get(0),
            )
            .optional()
            .map_err(|e| sqlite_error_code(&e))?;
        if existing.is_some() {
            if Self::read_blob(conn, &hash)? != text {
                return Err("RESOURCE_EDIT_STORAGE_UNAVAILABLE");
            }
            return Ok(hash);
        }
        let total: i64 = conn
            .query_row("SELECT COALESCE(SUM(bytes), 0) FROM blobs", [], |r| {
                r.get(0)
            })
            .map_err(|e| sqlite_error_code(&e))?;
        if (total as usize).saturating_add(text.len()) > BLOB_BYTES {
            return Err("RESOURCE_EDIT_BLOB_LIMIT");
        }
        conn.execute(
            "INSERT INTO blobs VALUES(?1, ?2, ?3)",
            params![&hash, text.as_bytes(), text.len() as i64],
        )
        .map_err(|e| sqlite_error_code(&e))?;
        Ok(hash)
    }

    fn decode_execution_row(
        request_id: &str,
        value: &str,
        digest: &str,
        postlude_raw: Option<&str>,
        postlude_digest: Option<&str>,
        op: Option<&ResourceEditOperation>,
    ) -> Result<ExecutionLookup, &'static str> {
        let Some(op) = op else {
            return Err("RESOURCE_EDIT_STORAGE_UNAVAILABLE");
        };
        if value.len() > RESOURCE_EDIT_EXECUTION_BYTES
            || sha256_prefixed(value.as_bytes()) != digest
        {
            return Err("RESOURCE_EDIT_STORAGE_UNAVAILABLE");
        }
        let record: ResourceEditExecutionRecord =
            serde_json::from_str(value).map_err(|_| "RESOURCE_EDIT_STORAGE_UNAVAILABLE")?;
        if record.schema_version != 1
            || record.request_id != request_id
            || !execution_matches_operation(&record, op)
        {
            return Err("RESOURCE_EDIT_STORAGE_UNAVAILABLE");
        }
        let postlude = match (postlude_raw, postlude_digest) {
            (Some(p), Some(pd)) => {
                if p.len() > RESOURCE_EDIT_POSTLUDE_BYTES || sha256_prefixed(p.as_bytes()) != pd {
                    return Err("RESOURCE_EDIT_STORAGE_UNAVAILABLE");
                }
                let parsed: ResourceEditPostlude =
                    serde_json::from_str(p).map_err(|_| "RESOURCE_EDIT_STORAGE_UNAVAILABLE")?;
                if parsed.schema_version != 1
                    || parsed.request_id != record.request_id
                    || parsed.payload_hash != record.payload_hash
                {
                    return Err("RESOURCE_EDIT_STORAGE_UNAVAILABLE");
                }
                Some(parsed)
            }
            (None, None) => None,
            _ => return Err("RESOURCE_EDIT_STORAGE_UNAVAILABLE"),
        };
        Ok(ExecutionLookup { record, postlude })
    }

    fn ensure_execution_budget(
        conn: &Connection,
        manifest: &PersistedManifest,
    ) -> Result<(), &'static str> {
        let (count, total_bytes): (i64, i64) = conn
            .query_row(
                "SELECT COUNT(*), COALESCE(SUM(length(CAST(value AS BLOB))+COALESCE(length(CAST(postlude AS BLOB)),0)),0) FROM execution_results",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .map_err(|e| sqlite_error_code(&e))?;
        if count > 1088 || total_bytes as usize > RESOURCE_EDIT_EXECUTION_TOTAL_BYTES {
            return Err("RESOURCE_EDIT_EXECUTION_LIMIT");
        }
        let mut stmt = conn
            .prepare("SELECT requestId, (postlude IS NOT NULL) FROM execution_results")
            .map_err(|e| sqlite_error_code(&e))?;
        let mut recorded = HashSet::new();
        let mut without_postlude = 0usize;
        let rows = stmt
            .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))
            .map_err(|e| sqlite_error_code(&e))?;
        for row in rows {
            let (rid, has_p) = row.map_err(|e| sqlite_error_code(&e))?;
            recorded.insert(rid);
            if has_p == 0 {
                without_postlude += 1;
            }
        }
        let unrecorded_open = manifest
            .operations
            .iter()
            .filter(|op| op.phase != "settled" && !recorded.contains(&op.request_id))
            .count();
        let reserve = unrecorded_open * EXEC_SLOT + without_postlude * RESOURCE_EDIT_POSTLUDE_BYTES;
        if (total_bytes as usize).saturating_add(reserve) > RESOURCE_EDIT_EXECUTION_TOTAL_BYTES {
            return Err("RESOURCE_EDIT_EXECUTION_LIMIT");
        }
        Ok(())
    }

    fn validate_executions(
        conn: &Connection,
        manifest: &PersistedManifest,
    ) -> Result<(), &'static str> {
        let mut stmt = conn
            .prepare(
                "SELECT requestId, value, digest, postlude, postludeDigest FROM execution_results",
            )
            .map_err(|e| sqlite_error_code(&e))?;
        let rows = stmt
            .query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, Option<String>>(3)?,
                    r.get::<_, Option<String>>(4)?,
                ))
            })
            .map_err(|e| sqlite_error_code(&e))?;
        for row in rows {
            let (rid, val, dig, post, pdig) = row.map_err(|e| sqlite_error_code(&e))?;
            let op = manifest.all_operations().find(|op| op.request_id == rid);
            let _ =
                Self::decode_execution_row(&rid, &val, &dig, post.as_deref(), pdig.as_deref(), op)?;
        }
        Self::ensure_execution_budget(conn, manifest)
    }

    fn load_manifest(
        &self,
        ctx: &WorkspaceDbContext,
        epoch: &str,
    ) -> Result<PersistedManifest, &'static str> {
        let row: Option<(i64, String)> = ctx
            .conn
            .query_row("SELECT revision, value FROM manifest WHERE id=1", [], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .optional()
            .map_err(|e| sqlite_error_code(&e))?;
        let Some((rev, raw_str)) = row else {
            let mut non_empty = false;
            for table in ["delivery_snapshots", "operation_bodies", "blobs"] {
                let n: i64 = ctx
                    .conn
                    .query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |r| r.get(0))
                    .map_err(|e| sqlite_error_code(&e))?;
                if n > 0 {
                    non_empty = true;
                }
            }
            if ctx.schema_version == 2 {
                let n: i64 = ctx
                    .conn
                    .query_row("SELECT COUNT(*) FROM execution_results", [], |r| r.get(0))
                    .map_err(|e| sqlite_error_code(&e))?;
                if n > 0 {
                    non_empty = true;
                }
            }
            if non_empty {
                return Err("RESOURCE_EDIT_STORAGE_UNAVAILABLE");
            }
            return Ok(PersistedManifest::empty(&ctx.workspace_id));
        };

        if raw_str.len() > MANIFEST_BYTES {
            return Err("RESOURCE_EDIT_STORAGE_UNAVAILABLE");
        }
        let parsed: Value =
            serde_json::from_str(&raw_str).map_err(|_| "RESOURCE_EDIT_STORAGE_UNAVAILABLE")?;
        let manifest = validate_and_recover_manifest(&parsed, &ctx.workspace_id, epoch)
            .ok_or("RESOURCE_EDIT_STORAGE_UNAVAILABLE")?;
        if manifest.revision as i64 != rev {
            return Err("RESOURCE_EDIT_STORAGE_UNAVAILABLE");
        }

        // Verify all draft blobs exist.
        for draft in &manifest.drafts {
            for hash in [&draft.base_blob, &draft.text_blob] {
                let exists: Option<i64> = ctx
                    .conn
                    .query_row("SELECT 1 FROM blobs WHERE digest=?1", params![hash], |r| {
                        r.get(0)
                    })
                    .optional()
                    .map_err(|e| sqlite_error_code(&e))?;
                if exists.is_none() {
                    return Err("RESOURCE_EDIT_STORAGE_UNAVAILABLE");
                }
            }
        }

        // Verify operation_bodies referential integrity.
        {
            let mut stmt = ctx
                .conn
                .prepare("SELECT requestId, baseBlob, proposedBlob FROM operation_bodies")
                .map_err(|e| sqlite_error_code(&e))?;
            let rows = stmt
                .query_map([], |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                    ))
                })
                .map_err(|e| sqlite_error_code(&e))?;
            for row in rows {
                let (rid, base_b, prop_b) = row.map_err(|e| sqlite_error_code(&e))?;
                let Some(op) = manifest.operations.iter().find(|o| o.request_id == rid) else {
                    return Err("RESOURCE_EDIT_STORAGE_UNAVAILABLE");
                };
                if op.target.base.content_version != base_b || op.proposed_version != prop_b {
                    return Err("RESOURCE_EDIT_STORAGE_UNAVAILABLE");
                }
                for h in [&base_b, &prop_b] {
                    let exists: Option<i64> = ctx
                        .conn
                        .query_row("SELECT 1 FROM blobs WHERE digest=?1", params![h], |r| {
                            r.get(0)
                        })
                        .optional()
                        .map_err(|e| sqlite_error_code(&e))?;
                    if exists.is_none() {
                        return Err("RESOURCE_EDIT_STORAGE_UNAVAILABLE");
                    }
                }
            }
        }
        for op in &manifest.operations {
            if op.phase != "settled" {
                let exists: Option<i64> = ctx
                    .conn
                    .query_row(
                        "SELECT 1 FROM operation_bodies WHERE requestId=?1",
                        params![&op.request_id],
                        |r| r.get(0),
                    )
                    .optional()
                    .map_err(|e| sqlite_error_code(&e))?;
                if exists.is_none() {
                    return Err("RESOURCE_EDIT_STORAGE_UNAVAILABLE");
                }
            }
        }

        // Verify delivery snapshots.
        {
            let mut stmt = ctx
                .conn
                .prepare("SELECT id, value, blob FROM delivery_snapshots")
                .map_err(|e| sqlite_error_code(&e))?;
            let rows = stmt
                .query_map([], |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, Option<String>>(2)?,
                    ))
                })
                .map_err(|e| sqlite_error_code(&e))?;
            let mut count = 0usize;
            let mut total_bytes = 0usize;
            let mut retained = 0usize;
            for row in rows {
                let (id, val, blob) = row.map_err(|e| sqlite_error_code(&e))?;
                count += 1;
                total_bytes += val.len();
                let parsed: Value =
                    serde_json::from_str(&val).map_err(|_| "RESOURCE_EDIT_STORAGE_UNAVAILABLE")?;
                let snap =
                    normalize_snapshot(&parsed).ok_or("RESOURCE_EDIT_STORAGE_UNAVAILABLE")?;
                if snap.id != id
                    || snap.target.recipient.workspace_id != ctx.workspace_id
                    || snap.purpose != "delivery"
                {
                    return Err("RESOURCE_EDIT_STORAGE_UNAVAILABLE");
                }
                if snap.availability == "retained" {
                    retained += 1;
                    if blob.as_deref() != Some(snap.version.as_str()) {
                        return Err("RESOURCE_EDIT_STORAGE_UNAVAILABLE");
                    }
                    let exists: Option<i64> = ctx
                        .conn
                        .query_row(
                            "SELECT 1 FROM blobs WHERE digest=?1",
                            params![&snap.version],
                            |r| r.get(0),
                        )
                        .optional()
                        .map_err(|e| sqlite_error_code(&e))?;
                    if exists.is_none() {
                        return Err("RESOURCE_EDIT_STORAGE_UNAVAILABLE");
                    }
                } else if blob.is_some() {
                    return Err("RESOURCE_EDIT_STORAGE_UNAVAILABLE");
                }
            }
            if count > 1024 || total_bytes > MANIFEST_BYTES || retained > 32 {
                return Err("RESOURCE_EDIT_STORAGE_UNAVAILABLE");
            }
        }

        if ctx.schema_version == 2 {
            Self::validate_executions(&ctx.conn, &manifest)?;
        }
        Ok(manifest)
    }

    fn hydrate_draft(
        conn: &Connection,
        meta: &DraftMetadata,
    ) -> Result<ResourceTextDraft, &'static str> {
        Ok(ResourceTextDraft {
            id: meta.id.clone(),
            target: meta.target.clone(),
            base_text: Self::read_blob(conn, &meta.base_blob)?,
            text: Self::read_blob(conn, &meta.text_blob)?,
            revision: meta.revision,
            created_at: meta.created_at.clone(),
            updated_at: meta.updated_at.clone(),
        })
    }

    fn encode_draft(draft: &ResourceTextDraft) -> DraftMetadata {
        DraftMetadata {
            id: draft.id.clone(),
            target: draft.target.clone(),
            revision: draft.revision,
            created_at: draft.created_at.clone(),
            updated_at: draft.updated_at.clone(),
            base_blob: sha256_prefixed(draft.base_text.as_bytes()),
            text_blob: sha256_prefixed(draft.text.as_bytes()),
        }
    }

    fn collect_unused_blobs(
        conn: &Connection,
        manifest: &PersistedManifest,
    ) -> Result<u64, &'static str> {
        let mut used = HashSet::new();
        for d in &manifest.drafts {
            used.insert(d.base_blob.clone());
            used.insert(d.text_blob.clone());
        }
        {
            let mut stmt = conn
                .prepare("SELECT baseBlob, proposedBlob FROM operation_bodies")
                .map_err(|e| sqlite_error_code(&e))?;
            let rows = stmt
                .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
                .map_err(|e| sqlite_error_code(&e))?;
            for row in rows {
                let (b, p) = row.map_err(|e| sqlite_error_code(&e))?;
                used.insert(b);
                used.insert(p);
            }
        }
        {
            let mut stmt = conn
                .prepare("SELECT blob FROM delivery_snapshots WHERE blob IS NOT NULL")
                .map_err(|e| sqlite_error_code(&e))?;
            let rows = stmt
                .query_map([], |r| r.get::<_, String>(0))
                .map_err(|e| sqlite_error_code(&e))?;
            for row in rows {
                used.insert(row.map_err(|e| sqlite_error_code(&e))?);
            }
        }
        let mut to_delete: Vec<(String, u64)> = Vec::new();
        {
            let mut stmt = conn
                .prepare("SELECT digest, bytes FROM blobs")
                .map_err(|e| sqlite_error_code(&e))?;
            let rows = stmt
                .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))
                .map_err(|e| sqlite_error_code(&e))?;
            for row in rows {
                let (dig, bytes) = row.map_err(|e| sqlite_error_code(&e))?;
                if !used.contains(&dig) {
                    to_delete.push((dig, bytes.max(0) as u64));
                }
            }
        }
        let mut removed = 0u64;
        for (dig, bytes) in to_delete {
            conn.execute("DELETE FROM blobs WHERE digest=?1", params![&dig])
                .map_err(|e| sqlite_error_code(&e))?;
            removed += bytes;
        }
        Ok(removed)
    }

    fn write_manifest(conn: &Connection, manifest: &PersistedManifest) -> Result<(), &'static str> {
        Self::ensure_execution_budget(conn, manifest)?;
        let value =
            serde_json::to_string(manifest).map_err(|_| "RESOURCE_EDIT_STORAGE_UNAVAILABLE")?;
        let reserved = manifest
            .operations
            .iter()
            .filter(|op| op.phase != "settled")
            .count()
            * RECEIPT_RESERVE;
        if value.len().saturating_add(reserved) > MANIFEST_BYTES {
            return Err("RESOURCE_EDIT_MANIFEST_LIMIT");
        }
        conn.execute(
            "INSERT OR REPLACE INTO manifest VALUES(1, ?1, ?2)",
            params![manifest.revision as i64, &value],
        )
        .map_err(|e| sqlite_error_code(&e))?;
        Ok(())
    }

    fn all_snapshots(
        conn: &Connection,
        manifest: &PersistedManifest,
    ) -> Result<Vec<ResourceTextSnapshot>, &'static str> {
        let mut retained = HashSet::new();
        {
            let mut stmt = conn
                .prepare("SELECT requestId FROM operation_bodies")
                .map_err(|e| sqlite_error_code(&e))?;
            let rows = stmt
                .query_map([], |r| r.get::<_, String>(0))
                .map_err(|e| sqlite_error_code(&e))?;
            for row in rows {
                retained.insert(row.map_err(|e| sqlite_error_code(&e))?);
            }
        }
        let mut rows = Vec::new();
        for op in manifest.all_operations() {
            if op.phase == "settled"
                && let Some(receipt) = &op.receipt
                && receipt.outcome == "applied"
            {
                let availability = if retained.contains(&op.request_id) {
                    "retained"
                } else {
                    "cleaned"
                };
                for purpose in ["before", "after"] {
                    let id_hash =
                        sha256_prefixed(format!("{}:{purpose}", op.request_id).as_bytes());
                    let id = format!("snapshot-{}", &id_hash[7..]);
                    let version = if purpose == "before" {
                        op.target.base.content_version.clone()
                    } else {
                        op.proposed_version.clone()
                    };
                    rows.push(ResourceTextSnapshot {
                        id,
                        target: op.target.clone(),
                        version,
                        created_at: op.updated_at.clone(),
                        purpose: purpose.into(),
                        availability: availability.into(),
                        evidence_ref: receipt.evidence_ref.clone().unwrap_or_default(),
                        tool_call_id: receipt.tool_call_id.clone(),
                        operation_id: Some(op.request_id.clone()),
                        artifact_ref: None,
                    });
                }
            }
        }
        {
            let mut stmt = conn
                .prepare("SELECT value FROM delivery_snapshots")
                .map_err(|e| sqlite_error_code(&e))?;
            let d_rows = stmt
                .query_map([], |r| r.get::<_, String>(0))
                .map_err(|e| sqlite_error_code(&e))?;
            for row in d_rows {
                let raw_s = row.map_err(|e| sqlite_error_code(&e))?;
                let parsed: Value = serde_json::from_str(&raw_s)
                    .map_err(|_| "RESOURCE_EDIT_STORAGE_UNAVAILABLE")?;
                let snap =
                    normalize_snapshot(&parsed).ok_or("RESOURCE_EDIT_STORAGE_UNAVAILABLE")?;
                rows.push(snap);
            }
        }
        rows.sort_by(|a, b| {
            b.created_at
                .cmp(&a.created_at)
                .then_with(|| a.id.cmp(&b.id))
        });
        Ok(rows)
    }

    fn with_tx<F, R>(
        &self,
        workspace_id: &str,
        create: bool,
        claim: bool,
        action: F,
    ) -> Result<R, &'static str>
    where
        F: FnOnce(
            Option<&mut WorkspaceDbContext>,
            Option<PersistedManifest>,
            &str,
        ) -> Result<R, &'static str>,
    {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let Some(ctx) = self.connect(&mut inner, workspace_id, create)? else {
            return action(None, None, &self.host_epoch);
        };
        let begin_sql = if claim { "BEGIN IMMEDIATE" } else { "BEGIN" };
        ctx.conn
            .execute_batch(begin_sql)
            .map_err(|e| sqlite_error_code(&e))?;
        let res = (|| {
            let epoch = self.claim_or_read_owner(&ctx.conn, claim)?;
            let manifest = self.load_manifest(ctx, &epoch)?;
            action(Some(ctx), Some(manifest), &epoch)
        })();
        match res {
            Ok(val) => {
                if let Err(err) = ctx.conn.execute_batch("COMMIT") {
                    let _ = ctx.conn.execute_batch("ROLLBACK");
                    return Err(sqlite_error_code(&err));
                }
                Ok(val)
            }
            Err(code) => {
                let _ = ctx.conn.execute_batch("ROLLBACK");
                Err(code)
            }
        }
    }

    // -----------------------------------------------------------------------
    // Public Storage Operations
    // -----------------------------------------------------------------------

    pub(crate) fn inspect(&self, workspace_id: &str) -> Result<InspectResult, &'static str> {
        self.with_tx(workspace_id, false, false, |ctx, manifest, _| {
            let Some(ctx) = ctx else {
                return Ok(InspectResult {
                    manifest: PersistedManifest::empty(workspace_id),
                    host_owned_here: false,
                });
            };
            let my_pid = i64::from(std::process::id());
            let owned: Option<i64> = ctx
                .conn
                .query_row(
                    "SELECT 1 FROM host_owner WHERE id=1 AND pid=?1 AND epoch=?2",
                    params![my_pid, &self.host_epoch],
                    |r| r.get(0),
                )
                .optional()
                .map_err(|e| sqlite_error_code(&e))?;
            Ok(InspectResult {
                manifest: manifest.unwrap_or_else(|| PersistedManifest::empty(workspace_id)),
                host_owned_here: owned.is_some(),
            })
        })
    }

    pub(crate) fn read_draft(
        &self,
        workspace_id: &str,
        draft_id: &str,
    ) -> Result<(ResourceTextDraft, u64), &'static str> {
        self.with_tx(workspace_id, false, false, |ctx, manifest, _| {
            let (Some(ctx), Some(manifest)) = (ctx, manifest) else {
                return Err("RESOURCE_EDIT_DRAFT_MISSING");
            };
            let meta = manifest
                .drafts
                .iter()
                .find(|d| d.id == draft_id)
                .ok_or("RESOURCE_EDIT_DRAFT_MISSING")?;
            let draft = Self::hydrate_draft(&ctx.conn, meta)?;
            Ok((draft, manifest.revision))
        })
    }

    pub(crate) fn apply(
        &self,
        workspace_id: &str,
        event: ReduceEvent,
    ) -> Result<ApplySuccess, &'static str> {
        self.with_tx(workspace_id, true, true, |ctx, manifest, _| {
            let ctx = ctx.ok_or("RESOURCE_EDIT_STORAGE_UNAVAILABLE")?;
            let manifest = manifest.ok_or("RESOURCE_EDIT_STORAGE_UNAVAILABLE")?;

            let selected_meta = match &event {
                ReduceEvent::Open { id, target, .. } => manifest
                    .drafts
                    .iter()
                    .find(|d| d.id == *id || d.target == *target)
                    .cloned(),
                ReduceEvent::Acquire { draft_id, .. }
                | ReduceEvent::Edit { draft_id, .. }
                | ReduceEvent::Discard { draft_id, .. }
                | ReduceEvent::Reserve { draft_id, .. } => {
                    manifest.drafts.iter().find(|d| d.id == *draft_id).cloned()
                }
                _ => None,
            };
            if matches!(event, ReduceEvent::Open { .. })
                && selected_meta.is_none()
                && manifest.drafts.len() >= RESOURCE_TEXT_DRAFT_LIMIT
            {
                return Err("RESOURCE_EDIT_DRAFT_LIMIT");
            }
            let selected_id = selected_meta.as_ref().map(|d| d.id.clone());
            let hydrated = match &selected_meta {
                Some(m) => Some(Self::hydrate_draft(&ctx.conn, m)?),
                None => None,
            };

            let draft_ids: HashSet<&str> = manifest.drafts.iter().map(|d| d.id.as_str()).collect();
            let active_writers: Vec<WriterBinding> = ctx
                .writers
                .iter()
                .filter(|w| draft_ids.contains(w.draft_id.as_str()))
                .cloned()
                .collect();

            let state = ResourceEditState {
                workspace_id: workspace_id.to_owned(),
                host_epoch: self.host_epoch.clone(),
                revision: manifest.revision,
                drafts: hydrated.into_iter().collect(),
                operations: manifest.operations.clone(),
                retired_operations: manifest.retired_operations.clone(),
                writer_sequence: ctx.writer_sequence,
                writers: active_writers,
            };

            let is_reserve_req = match &event {
                ReduceEvent::Reserve { request_id, .. } => Some(request_id.clone()),
                _ => None,
            };
            let is_archive_req = match &event {
                ReduceEvent::Archive { request_id } => Some(request_id.clone()),
                _ => None,
            };

            let outcome = reduce_resource_edit(state, event)?;
            if outcome.persist {
                let mut next_drafts: Vec<DraftMetadata> = manifest
                    .drafts
                    .iter()
                    .filter(|d| selected_id.as_deref() != Some(d.id.as_str()))
                    .cloned()
                    .collect();
                for d in &outcome.state.drafts {
                    next_drafts.push(Self::encode_draft(d));
                }
                let next_manifest = PersistedManifest {
                    schema_version: 1,
                    workspace_id: workspace_id.to_owned(),
                    revision: outcome.state.revision,
                    drafts: next_drafts,
                    operations: outcome.state.operations.clone(),
                    retired_operations: outcome.state.retired_operations.clone(),
                };
                if let Some(req_id) = is_reserve_req
                    && !manifest.operations.iter().any(|o| o.request_id == req_id)
                    && let Some(op) = &outcome.operation
                {
                    ctx.conn
                        .execute(
                            "INSERT INTO operation_bodies VALUES(?1, ?2, ?3)",
                            params![
                                &op.request_id,
                                &op.target.base.content_version,
                                &op.proposed_version
                            ],
                        )
                        .map_err(|e| sqlite_error_code(&e))?;
                }
                if let Some(req_id) = is_archive_req {
                    ctx.conn
                        .execute(
                            "DELETE FROM operation_bodies WHERE requestId=?1",
                            params![&req_id],
                        )
                        .map_err(|e| sqlite_error_code(&e))?;
                }
                Self::collect_unused_blobs(&ctx.conn, &next_manifest)?;
                for d in &outcome.state.drafts {
                    Self::put_blob(&ctx.conn, &d.base_text)?;
                    Self::put_blob(&ctx.conn, &d.text)?;
                }
                Self::write_manifest(&ctx.conn, &next_manifest)?;
            }

            // Commit will succeed after returning; update in-memory writer leases now.
            ctx.writers = outcome.state.writers;
            ctx.writer_sequence = outcome.state.writer_sequence;

            Ok(ApplySuccess {
                draft: outcome.draft,
                writer: outcome.writer,
                operation: outcome.operation,
                execute: outcome.execute,
                changed: outcome.persist,
            })
        })
    }

    pub(crate) fn operation_text(
        &self,
        workspace_id: &str,
        request_id: &str,
    ) -> Result<OperationTextResult, &'static str> {
        self.with_tx(workspace_id, false, false, |ctx, manifest, _| {
            let (Some(ctx), Some(manifest)) = (ctx, manifest) else {
                return Err("RESOURCE_EDIT_OPERATION_MISSING");
            };
            let op = manifest
                .all_operations()
                .find(|o| o.request_id == request_id)
                .cloned()
                .ok_or("RESOURCE_EDIT_OPERATION_MISSING")?;
            let row: Option<(String, String)> = ctx
                .conn
                .query_row(
                    "SELECT baseBlob, proposedBlob FROM operation_bodies WHERE requestId=?1",
                    params![request_id],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()
                .map_err(|e| sqlite_error_code(&e))?;
            let Some((base_blob, proposed_blob)) = row else {
                return Err("RESOURCE_EDIT_BODY_CLEANED");
            };
            Ok(OperationTextResult {
                operation: op,
                base_text: Self::read_blob(&ctx.conn, &base_blob)?,
                text: Self::read_blob(&ctx.conn, &proposed_blob)?,
            })
        })
    }

    pub(crate) fn cleanup(
        &self,
        workspace_id: &str,
        request_ids: &[String],
    ) -> Result<u64, &'static str> {
        if request_ids.len() > 64 || request_ids.iter().any(|id| !is_token(id)) {
            return Err("RESOURCE_EDIT_INVALID_REQUEST");
        }
        self.with_tx(workspace_id, false, true, |ctx, manifest, _| {
            let (Some(ctx), Some(manifest)) = (ctx, manifest) else {
                return if request_ids.is_empty() {
                    Ok(0)
                } else {
                    Err("RESOURCE_EDIT_OPERATION_MISSING")
                };
            };
            for id in request_ids {
                let settled = manifest
                    .all_operations()
                    .any(|op| op.request_id == *id && op.phase == "settled");
                if !settled {
                    return Err("RESOURCE_EDIT_OPERATION_PENDING");
                }
            }
            for id in request_ids {
                ctx.conn
                    .execute(
                        "DELETE FROM operation_bodies WHERE requestId=?1",
                        params![id],
                    )
                    .map_err(|e| sqlite_error_code(&e))?;
            }
            Self::collect_unused_blobs(&ctx.conn, &manifest)
        })
    }

    pub(crate) fn list_snapshots(
        &self,
        workspace_id: &str,
        cursor: Option<&str>,
        limit: usize,
    ) -> Result<(Vec<ResourceTextSnapshot>, usize, Option<String>), &'static str> {
        if !(1..=64).contains(&limit) || cursor.is_some_and(|c| !is_token(c)) {
            return Err("RESOURCE_EDIT_INVALID_REQUEST");
        }
        self.with_tx(workspace_id, false, false, |ctx, manifest, _| {
            let rows = match (ctx, manifest) {
                (Some(ctx), Some(manifest)) => Self::all_snapshots(&ctx.conn, &manifest)?,
                _ => Vec::new(),
            };
            let total = rows.len();
            let offset = match cursor {
                None => 0,
                Some(c) => match rows.iter().position(|r| r.id == c) {
                    Some(idx) => idx + 1,
                    None => return Err("RESOURCE_EDIT_CURSOR_EXPIRED"),
                },
            };
            let end = (offset + limit).min(total);
            let items = rows[offset..end].to_vec();
            let next_cursor = if end < total {
                items.last().map(|s| s.id.clone())
            } else {
                None
            };
            Ok((items, total, next_cursor))
        })
    }

    pub(crate) fn snapshot_info(
        &self,
        workspace_id: &str,
        id: &str,
    ) -> Result<ResourceTextSnapshot, &'static str> {
        self.with_tx(workspace_id, false, false, |ctx, manifest, _| {
            let (Some(ctx), Some(manifest)) = (ctx, manifest) else {
                return Err("RESOURCE_EDIT_SNAPSHOT_MISSING");
            };
            Self::all_snapshots(&ctx.conn, &manifest)?
                .into_iter()
                .find(|s| s.id == id)
                .ok_or("RESOURCE_EDIT_SNAPSHOT_MISSING")
        })
    }

    pub(crate) fn read_snapshot(
        &self,
        workspace_id: &str,
        id: &str,
    ) -> Result<(ResourceTextSnapshot, Option<String>), &'static str> {
        self.with_tx(workspace_id, false, false, |ctx, manifest, _| {
            let (Some(ctx), Some(manifest)) = (ctx, manifest) else {
                return Err("RESOURCE_EDIT_SNAPSHOT_MISSING");
            };
            let snap = Self::all_snapshots(&ctx.conn, &manifest)?
                .into_iter()
                .find(|s| s.id == id)
                .ok_or("RESOURCE_EDIT_SNAPSHOT_MISSING")?;
            if snap.availability == "retained" {
                let content = Self::read_blob(&ctx.conn, &snap.version)?;
                Ok((snap, Some(content)))
            } else {
                Ok((snap, None))
            }
        })
    }

    pub(crate) fn clear_delivery(
        &self,
        workspace_id: &str,
        id: &str,
    ) -> Result<(ResourceTextSnapshot, u64), &'static str> {
        self.with_tx(workspace_id, false, true, |ctx, manifest, _| {
            let (Some(ctx), Some(manifest)) = (ctx, manifest) else {
                return Err("RESOURCE_EDIT_SNAPSHOT_MISSING");
            };
            let raw: Option<String> = ctx
                .conn
                .query_row(
                    "SELECT value FROM delivery_snapshots WHERE id=?1",
                    params![id],
                    |r| r.get(0),
                )
                .optional()
                .map_err(|e| sqlite_error_code(&e))?;
            let Some(raw_str) = raw else {
                return Err("RESOURCE_EDIT_SNAPSHOT_MISSING");
            };
            let mut val: Value =
                serde_json::from_str(&raw_str).map_err(|_| "RESOURCE_EDIT_STORAGE_UNAVAILABLE")?;
            val["availability"] = json!("cleaned");
            let snap = normalize_snapshot(&val).ok_or("RESOURCE_EDIT_STORAGE_UNAVAILABLE")?;
            let encoded =
                serde_json::to_string(&snap).map_err(|_| "RESOURCE_EDIT_STORAGE_UNAVAILABLE")?;
            ctx.conn
                .execute(
                    "UPDATE delivery_snapshots SET value=?1, blob=NULL WHERE id=?2",
                    params![&encoded, id],
                )
                .map_err(|e| sqlite_error_code(&e))?;
            let removed = Self::collect_unused_blobs(&ctx.conn, &manifest)?;
            Ok((snap, removed))
        })
    }

    pub(crate) fn record_execution(
        &self,
        workspace_id: &str,
        record: &ResourceEditExecutionRecord,
    ) -> Result<ExecutionLookup, &'static str> {
        if record.workspace_id != workspace_id || record.schema_version != 1 {
            return Err("RESOURCE_EDIT_INVALID_EXECUTION");
        }
        self.with_tx(workspace_id, false, true, |ctx, manifest, _| {
            let (Some(ctx), Some(manifest)) = (ctx, manifest) else {
                return Err("RESOURCE_EDIT_EXECUTION_MISMATCH");
            };
            let op = manifest
                .all_operations()
                .find(|o| o.request_id == record.request_id)
                .ok_or("RESOURCE_EDIT_EXECUTION_MISMATCH")?;
            if !execution_matches_operation(record, op) {
                return Err("RESOURCE_EDIT_EXECUTION_MISMATCH");
            }
            let encoded =
                serde_json::to_string(record).map_err(|_| "RESOURCE_EDIT_INVALID_EXECUTION")?;
            if encoded.len() > RESOURCE_EDIT_EXECUTION_BYTES {
                return Err("RESOURCE_EDIT_INVALID_EXECUTION");
            }
            let existing: Option<(String, String, Option<String>, Option<String>)> = ctx
                .conn
                .query_row(
                    "SELECT value, digest, postlude, postludeDigest FROM execution_results WHERE requestId=?1",
                    params![&record.request_id],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
                )
                .optional()
                .map_err(|e| sqlite_error_code(&e))?;
            if let Some((val, dig, post, pdig)) = existing {
                let old = Self::decode_execution_row(
                    &record.request_id,
                    &val,
                    &dig,
                    post.as_deref(),
                    pdig.as_deref(),
                    Some(op),
                )?;
                return if serde_json::to_string(&old.record).ok().as_deref()
                    == Some(encoded.as_str())
                {
                    Ok(old)
                } else {
                    Err("RESOURCE_EDIT_EXECUTION_CONFLICT")
                };
            }
            if !matches!(op.phase.as_str(), "running" | "uncertain") {
                return Err("RESOURCE_EDIT_NOT_STARTED");
            }
            let proposed_blob: Option<String> = ctx
                .conn
                .query_row(
                    "SELECT proposedBlob FROM operation_bodies WHERE requestId=?1",
                    params![&record.request_id],
                    |r| r.get(0),
                )
                .optional()
                .map_err(|e| sqlite_error_code(&e))?;
            let Some(proposed_blob) = proposed_blob else {
                return Err("RESOURCE_EDIT_BODY_CLEANED");
            };
            let content = Self::read_blob(&ctx.conn, &proposed_blob)?;
            let expected_arg_digest = sha256_prefixed(
                replace_argument_payload_json(
                    &op.request_id,
                    &op.target,
                    &content,
                    &op.proposed_version,
                )
                .as_bytes(),
            );
            if expected_arg_digest != record.call.arguments_digest {
                return Err("RESOURCE_EDIT_EXECUTION_MISMATCH");
            }
            let dig = sha256_prefixed(encoded.as_bytes());
            ctx.conn
                .execute(
                    "INSERT INTO execution_results(requestId, value, digest) VALUES(?1, ?2, ?3)",
                    params![&record.request_id, &encoded, &dig],
                )
                .map_err(|e| sqlite_error_code(&e))?;
            Self::ensure_execution_budget(&ctx.conn, &manifest)?;
            Ok(ExecutionLookup {
                record: record.clone(),
                postlude: None,
            })
        })
    }

    pub(crate) fn record_execution_postlude(
        &self,
        workspace_id: &str,
        postlude: &ResourceEditPostlude,
    ) -> Result<ExecutionLookup, &'static str> {
        let encoded =
            serde_json::to_string(postlude).map_err(|_| "RESOURCE_EDIT_INVALID_POSTLUDE")?;
        if encoded.len() > RESOURCE_EDIT_POSTLUDE_BYTES {
            return Err("RESOURCE_EDIT_INVALID_POSTLUDE");
        }
        self.with_tx(workspace_id, false, true, |ctx, manifest, _| {
            let (Some(ctx), Some(manifest)) = (ctx, manifest) else {
                return Err("RESOURCE_EDIT_EXECUTION_MISSING");
            };
            let op = manifest
                .all_operations()
                .find(|o| o.request_id == postlude.request_id)
                .ok_or("RESOURCE_EDIT_EXECUTION_MISSING")?;
            let row: Option<(String, String, Option<String>, Option<String>)> = ctx
                .conn
                .query_row(
                    "SELECT value, digest, postlude, postludeDigest FROM execution_results WHERE requestId=?1",
                    params![&postlude.request_id],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
                )
                .optional()
                .map_err(|e| sqlite_error_code(&e))?;
            let Some((val, dig, existing_post, existing_pdig)) = row else {
                return Err("RESOURCE_EDIT_EXECUTION_MISSING");
            };
            let saved = Self::decode_execution_row(
                &postlude.request_id,
                &val,
                &dig,
                existing_post.as_deref(),
                existing_pdig.as_deref(),
                Some(op),
            )?;
            if postlude.payload_hash != saved.record.payload_hash {
                return Err("RESOURCE_EDIT_EXECUTION_MISMATCH");
            }
            if let Some(prev) = &saved.postlude {
                if serde_json::to_string(prev).ok().as_deref() == Some(encoded.as_str()) {
                    return Ok(saved);
                }
                if !(prev.status == "unconfirmed" && postlude.status == "recorded") {
                    return Err("RESOURCE_EDIT_EXECUTION_CONFLICT");
                }
            }
            let pdig = sha256_prefixed(encoded.as_bytes());
            ctx.conn
                .execute(
                    "UPDATE execution_results SET postlude=?1, postludeDigest=?2 WHERE requestId=?3",
                    params![&encoded, &pdig, &postlude.request_id],
                )
                .map_err(|e| sqlite_error_code(&e))?;
            Self::ensure_execution_budget(&ctx.conn, &manifest)?;
            Ok(ExecutionLookup {
                record: saved.record,
                postlude: Some(postlude.clone()),
            })
        })
    }

    pub(crate) fn execution_result(
        &self,
        workspace_id: &str,
        request_id: &str,
    ) -> Result<ExecutionLookup, &'static str> {
        self.with_tx(workspace_id, false, false, |ctx, manifest, _| {
            let (Some(ctx), Some(manifest)) = (ctx, manifest) else {
                return Err("RESOURCE_EDIT_EXECUTION_MISSING");
            };
            let op = manifest
                .all_operations()
                .find(|o| o.request_id == request_id)
                .ok_or("RESOURCE_EDIT_EXECUTION_MISSING")?;
            let row: Option<(String, String, Option<String>, Option<String>)> = ctx
                .conn
                .query_row(
                    "SELECT value, digest, postlude, postludeDigest FROM execution_results WHERE requestId=?1",
                    params![request_id],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
                )
                .optional()
                .map_err(|e| sqlite_error_code(&e))?;
            let Some((val, dig, post, pdig)) = row else {
                return Err("RESOURCE_EDIT_EXECUTION_MISSING");
            };
            Self::decode_execution_row(
                request_id,
                &val,
                &dig,
                post.as_deref(),
                pdig.as_deref(),
                Some(op),
            )
        })
    }

    pub(crate) fn release_view(&self, workspace_id: &str, handle: &ResourceEditViewHandle) {
        let should_release_host = {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            let Some(ctx) = inner.contexts.get_mut(workspace_id) else {
                return;
            };
            let gen_val = json!(handle.generation);
            ctx.writers.retain(|w| {
                !(w.writer.view_id == handle.view_id
                    && w.writer.window_id == handle.window_id
                    && w.writer.generation == gen_val)
            });
            ctx.writers.is_empty()
        };
        if should_release_host {
            let my_pid = i64::from(std::process::id());
            let _ = self.with_tx(workspace_id, false, true, |ctx, manifest, _| {
                if let (Some(ctx), Some(manifest)) = (ctx, manifest)
                    && !manifest.operations.iter().any(|op| op.phase != "settled")
                {
                    let _ = ctx.conn.execute(
                        "DELETE FROM host_owner WHERE id=1 AND pid=?1 AND epoch=?2",
                        params![my_pid, &self.host_epoch],
                    );
                }
                Ok(())
            });
        }
    }

    pub(crate) fn shutdown(&self) {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.disposed = true;
        let my_pid = i64::from(std::process::id());
        for (_, mut ctx) in inner.contexts.drain() {
            let _ = ctx.conn.execute(
                "DELETE FROM host_owner WHERE id=1 AND pid=?1 AND epoch=?2",
                params![my_pid, &self.host_epoch],
            );
            ctx.writers.clear();
            drop(ctx.conn);
        }
    }
}

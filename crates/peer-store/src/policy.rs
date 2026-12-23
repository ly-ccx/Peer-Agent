use crate::{StoreError, files, valid_id};
use peer_protocol::{BotAccessPolicy, JsonLimits, LocalAccessLevel, decode_json_bounded};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior};
use std::{
    cell::RefCell,
    collections::HashMap,
    fs,
    path::{Path, PathBuf},
    sync::{Arc, OnceLock, RwLock},
    time::{Duration, UNIX_EPOCH},
};

mod initialize;
pub mod vault_rules;
pub(crate) mod vault_store;
pub use initialize::PolicyInitialization;

const MAX_SAFE_INTEGER: u64 = 9_007_199_254_740_991;

type DbKey = (u64, u64);
type MainStamp = (u64, u128);
type ProfileStamp = (u64, u64, u64, u128, i128);

struct CachedPolicyEntry {
    profile_stamp: ProfileStamp,
    policy: Arc<BotAccessPolicy>,
}

struct CachedDbPolicies {
    data_version: i64,
    main_stamp: MainStamp,
    entries: HashMap<String, CachedPolicyEntry>,
}

struct CachedRoConn {
    conn: Connection,
    data_version: i64,
    main_stamp: MainStamp,
}

fn policy_cache() -> &'static RwLock<HashMap<DbKey, CachedDbPolicies>> {
    static CACHE: OnceLock<RwLock<HashMap<DbKey, CachedDbPolicies>>> = OnceLock::new();
    CACHE.get_or_init(|| RwLock::new(HashMap::new()))
}

thread_local! {
    static POLICY_RO_CONNS: RefCell<HashMap<DbKey, CachedRoConn>> = RefCell::new(HashMap::new());
}

fn profile_stamp(path: &Path) -> Result<ProfileStamp, StoreError> {
    let meta = fs::symlink_metadata(path).map_err(|err| {
        if err.kind() == std::io::ErrorKind::NotFound {
            StoreError::NotFound
        } else {
            StoreError::PolicyUnavailable
        }
    })?;
    if !meta.is_file() {
        return Err(StoreError::NotFound);
    }
    let mtime_ns = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let ctime_ns =
            i128::from(meta.ctime()).saturating_mul(1_000_000_000) + i128::from(meta.ctime_nsec());
        Ok((meta.dev(), meta.ino(), meta.len(), mtime_ns, ctime_ns))
    }
    #[cfg(not(unix))]
    {
        Ok((0, 0, meta.len(), mtime_ns, 0))
    }
}

fn read_data_version(conn: &Connection) -> Result<i64, StoreError> {
    conn.prepare_cached("PRAGMA data_version")
        .map_err(policy_sql_error)?
        .query_row([], |r| r.get(0))
        .map_err(policy_sql_error)
}

fn is_corrupt_error(err: &rusqlite::Error) -> bool {
    matches!(
        err.sqlite_error_code(),
        Some(rusqlite::ErrorCode::DatabaseCorrupt | rusqlite::ErrorCode::NotADatabase)
    )
}

/// Releases cached SQLite page memory on the calling thread's persistent policy
/// read connection (ADR 170 §3.5).
pub fn shrink_policy_reader_memory() {
    POLICY_RO_CONNS.with(|slot| {
        for entry in slot.borrow().values() {
            let _ = entry.conn.execute_batch("PRAGMA shrink_memory;");
        }
    });
}

pub struct PolicyStore {
    home: PathBuf,
}

#[derive(Debug, PartialEq, Eq)]
pub enum PolicyUpdateError {
    Store(StoreError),
    Conflict(BotAccessPolicy),
}
impl From<StoreError> for PolicyUpdateError {
    fn from(error: StoreError) -> Self {
        Self::Store(error)
    }
}

impl PolicyStore {
    pub fn new(data_home: impl AsRef<Path>) -> Self {
        Self {
            home: data_home.as_ref().to_owned(),
        }
    }
    /// ADR 127's separate, user-saved per-Bot unknown-outcome policy. Neither
    /// Full access nor an arbitrary model argument can delegate claim closure.
    pub fn read_unknown_outcome_policy(
        &self,
        workspace: &str,
    ) -> Result<(serde_json::Value, String), StoreError> {
        let conversation = self.profile(workspace)?;
        let path = self
            .home
            .join("projects")
            .join(workspace)
            .join("profile.json");
        let before = files::identity(&path)?.ok_or(StoreError::NotFound)?;
        let bytes = files::read(&path, 1_048_576)?.ok_or(StoreError::NotFound)?;
        let profile = decode_json_bounded(
            &bytes,
            JsonLimits {
                bytes: 1_048_576,
                nodes: 4096,
                depth: 64,
                string_bytes: 1_048_576,
            },
        )
        .map_err(|_| StoreError::PolicyUnavailable)?
        .value;
        if profile["agentConversationId"] != conversation {
            return Err(StoreError::OutOfScope);
        }
        let stored = &profile["unknownOutcomePolicy"];
        let policy = if stored.is_null() {
            serde_json::json!({"workspaceId":workspace,"agentConversationId":conversation,"tier":"ask"})
        } else {
            if !stored.is_object()
                || !matches!(stored["tier"].as_str(), Some("ask" | "bot_verified"))
                || stored["policyId"]
                    .as_str()
                    .is_none_or(|s| s.is_empty() || s.len() > 4096)
                || stored["revision"].as_f64().is_none_or(|n| {
                    n.fract() != 0.0 || !(1.0..=9_007_199_254_740_991.0).contains(&n)
                })
                || stored["updatedAt"].as_str().is_none_or(str::is_empty)
            {
                return Err(StoreError::PolicyUnavailable);
            }
            let mut p = serde_json::json!({"workspaceId":workspace,"agentConversationId":conversation,"tier":stored["tier"],"policyId":stored["policyId"],"revision":stored["revision"],"updatedAt":stored["updatedAt"]});
            if stored["delegatedAt"]
                .as_str()
                .is_some_and(|s| !s.is_empty())
            {
                p["delegatedAt"] = stored["delegatedAt"].clone();
            }
            p
        };
        if files::identity(&path)?.as_ref() != Some(&before)
            || self.profile(workspace)? != conversation
        {
            return Err(StoreError::VersionChanged);
        }
        Ok((policy, files::fingerprint(&[Some(before)])))
    }

    fn profile(&self, workspace_id: &str) -> Result<String, StoreError> {
        if !valid_id(workspace_id, true) {
            return Err(StoreError::InvalidInput);
        }
        let path = self
            .home
            .join("projects")
            .join(workspace_id)
            .join("profile.json");
        let bytes = files::read(&path, 1_048_576)?.ok_or(StoreError::NotFound)?;
        let profile = decode_json_bounded(
            &bytes,
            JsonLimits {
                bytes: 1_048_576,
                nodes: 4096,
                depth: 64,
                string_bytes: 1_048_576,
            },
        )
        .map_err(|_| StoreError::PolicyUnavailable)?
        .value;
        if profile["workspaceId"].as_str() != Some(workspace_id)
            || profile["displayName"].as_str().is_none_or(str::is_empty)
            || !(profile["avatar"].is_object() || profile["avatar"].is_array())
            || profile
                .get("status")
                .is_some_and(|status| !status.is_null() && status.as_str() != Some("active"))
        {
            return Err(StoreError::NotFound);
        }
        profile["agentConversationId"]
            .as_str()
            .filter(|id| valid_id(id, false))
            .map(str::to_owned)
            .ok_or(StoreError::NotFound)
    }

    fn open_existing(&self, write: bool) -> Result<Connection, StoreError> {
        let file = crate::sqlite_file::SqliteFile::existing(
            &self.home.join("project-runtime/bot-access.sqlite"),
        )
        .map_err(|err| match err {
            crate::sqlite_file::SqliteFileError::Busy => StoreError::LockBusy,
            crate::sqlite_file::SqliteFileError::Changed => StoreError::VersionChanged,
            crate::sqlite_file::SqliteFileError::Unavailable => StoreError::PolicyUnavailable,
        })?;
        let opened = if write {
            file.open(true, Duration::from_secs(3))
        } else {
            file.open_policy_read(Duration::from_secs(3))
        };
        opened.map_err(|err| match err {
            crate::sqlite_file::SqliteFileError::Busy => StoreError::LockBusy,
            crate::sqlite_file::SqliteFileError::Changed => StoreError::VersionChanged,
            crate::sqlite_file::SqliteFileError::Unavailable => StoreError::PolicyUnavailable,
        })
    }

    fn connect(&self, write: bool) -> Result<Connection, StoreError> {
        let preflight = self.open_existing(false)?;
        preflight
            .execute_batch("BEGIN DEFERRED")
            .map_err(policy_sql_error)?;
        initialize::require_initialized(&preflight)?;
        if !write {
            return Ok(preflight);
        }
        drop(preflight);
        let connection = self.open_existing(true)?;
        initialize::require_initialized(&connection)?;
        Ok(connection)
    }

    /// Reads an existing initialized policy using a persistent per-thread read-only
    /// connection, one-time schema validation, `PRAGMA data_version` cross-process
    /// invalidation, and a write-through in-process cache.
    ///
    /// Never runs `PRAGMA quick_check`, `sqlite_schema`, or `PRAGMA table_info` on
    /// the hot path; `quick_check` runs only on cold first open or upon catching
    /// `SQLITE_CORRUPT` / `SQLITE_NOTADB`.
    pub fn read_existing(&self, workspace_id: &str) -> Result<BotAccessPolicy, StoreError> {
        if !valid_id(workspace_id, true) {
            return Err(StoreError::InvalidInput);
        }
        let p_path = self
            .home
            .join("projects")
            .join(workspace_id)
            .join("profile.json");
        let p_stamp = profile_stamp(&p_path)?;
        let db_path = self.home.join("project-runtime/bot-access.sqlite");
        let db_key =
            crate::sqlite_file::database_identity(&db_path).ok_or(StoreError::PolicyUnavailable)?;
        let main_stamp =
            crate::sqlite_file::main_file_stamp(&db_path).ok_or(StoreError::PolicyUnavailable)?;

        let dv = POLICY_RO_CONNS.with(|slot| -> Result<i64, StoreError> {
            let mut map = slot.borrow_mut();
            let needs_open = map.get(&db_key).is_none_or(|c| c.main_stamp != main_stamp);
            if needs_open {
                let conn = self.open_existing(false)?;
                // Verify schema once on cold open or main-file replacement, never per read.
                initialize::require_initialized(&conn)?;
                let dv = read_data_version(&conn)?;
                if map.len() > 64 {
                    map.clear();
                }
                map.insert(
                    db_key,
                    CachedRoConn {
                        conn,
                        data_version: dv,
                        main_stamp,
                    },
                );
                return Ok(dv);
            }
            let entry = map.get_mut(&db_key).ok_or(StoreError::PolicyUnavailable)?;
            match read_data_version(&entry.conn) {
                Ok(dv) => {
                    entry.data_version = dv;
                    Ok(dv)
                }
                Err(_) => {
                    map.remove(&db_key);
                    if let Ok(mut cache) = policy_cache().write() {
                        cache.remove(&db_key);
                    }
                    crate::sqlite_file::invalidate_quick_check(&db_path);
                    Err(StoreError::PolicyUnavailable)
                }
            }
        })?;

        if let Ok(cache) = policy_cache().read()
            && let Some(db_entry) = cache.get(&db_key)
            && db_entry.data_version == dv
            && db_entry.main_stamp == main_stamp
            && let Some(cached) = db_entry.entries.get(workspace_id)
            && cached.profile_stamp == p_stamp
        {
            return Ok((*cached.policy).clone());
        }

        // Single profile read (eliminates historical double `self.profile()`).
        let conversation = self.profile(workspace_id)?;
        let policy = POLICY_RO_CONNS.with(|slot| -> Result<BotAccessPolicy, StoreError> {
            let mut map = slot.borrow_mut();
            let entry = map.get(&db_key).ok_or(StoreError::PolicyUnavailable)?;
            match current_cached(&entry.conn, workspace_id) {
                Ok(Some(policy)) => Ok(policy),
                Ok(None) => Err(StoreError::PolicyUnavailable),
                Err((err, corrupt)) => {
                    if corrupt {
                        let _ = entry
                            .conn
                            .query_row("PRAGMA quick_check", [], |r| r.get::<_, String>(0));
                        map.remove(&db_key);
                        if let Ok(mut cache) = policy_cache().write() {
                            cache.remove(&db_key);
                        }
                        crate::sqlite_file::invalidate_quick_check(&db_path);
                    }
                    Err(err)
                }
            }
        })?;
        if policy.conversation_id != conversation {
            return Err(StoreError::OutOfScope);
        }
        if profile_stamp(&p_path).ok() == Some(p_stamp)
            && let Ok(mut cache) = policy_cache().write()
        {
            if cache.len() > 64 {
                cache.clear();
            }
            let db_entry = cache.entry(db_key).or_insert_with(|| CachedDbPolicies {
                data_version: dv,
                main_stamp,
                entries: HashMap::new(),
            });
            if db_entry.data_version != dv || db_entry.main_stamp != main_stamp {
                db_entry.entries.clear();
                db_entry.data_version = dv;
                db_entry.main_stamp = main_stamp;
            }
            db_entry.entries.insert(
                workspace_id.to_owned(),
                CachedPolicyEntry {
                    profile_stamp: p_stamp,
                    policy: Arc::new(policy.clone()),
                },
            );
        }
        Ok(policy)
    }

    /// Local policy administration port; not a Tool Call or PermissionGrant.
    /// No CLI/Provider entry exposes this while P2 admission remains unfinished.
    pub fn update_existing(
        &self,
        workspace_id: &str,
        expected_revision: u64,
        level: LocalAccessLevel,
        updated_at: &str,
    ) -> Result<BotAccessPolicy, PolicyUpdateError> {
        if expected_revision == 0 || expected_revision >= MAX_SAFE_INTEGER {
            return Err(StoreError::InvalidInput.into());
        }
        let conversation = self.profile(workspace_id)?;
        let mut connection = self.connect(true)?;
        let transaction = connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|_| StoreError::PolicyUnavailable)?;
        initialize::require_initialized(&transaction)?;
        let before = current(&transaction, workspace_id)?;
        if before.conversation_id != conversation || self.profile(workspace_id)? != conversation {
            return Err(StoreError::OutOfScope.into());
        }
        if before.revision != expected_revision {
            return Err(PolicyUpdateError::Conflict(before));
        }
        if before.access_level != level {
            transaction
                .execute(
                    "INSERT INTO access_policy VALUES(?1,?2,?3,?4,?5,'local_ui')",
                    rusqlite::params![
                        workspace_id,
                        conversation,
                        before.revision + 1,
                        level.as_str(),
                        updated_at
                    ],
                )
                .map_err(|_| StoreError::PolicyUnavailable)?;
        }
        transaction
            .commit()
            .map_err(|_| StoreError::PolicyUnavailable)?;
        finish_write(&connection)?;
        let db_path = self.home.join("project-runtime/bot-access.sqlite");
        if let Some(db_key) = crate::sqlite_file::database_identity(&db_path)
            && let Ok(mut cache) = policy_cache().write()
        {
            // Force refresh through the persistent RO connection on the next read
            // so `data_version` and any concurrent cross-process updates stay exact.
            cache.remove(&db_key);
        }
        if before.access_level != level {
            crate::authority_events::policy_committed(&self.home, workspace_id);
        }
        self.read_existing(workspace_id).map_err(Into::into)
    }
}

fn finish_write(connection: &Connection) -> Result<(), StoreError> {
    // A successful admitted transaction keeps the existing WAL-close behavior.
    // Rejected/rolled-back candidates retain NO_CKPT_ON_CLOSE.
    connection
        .set_db_config(
            rusqlite::config::DbConfig::SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE,
            false,
        )
        .map_err(|_| StoreError::PolicyUnavailable)?;
    Ok(())
}

pub(super) fn policy_sql_error(err: rusqlite::Error) -> StoreError {
    if matches!(
        err.sqlite_error_code(),
        Some(rusqlite::ErrorCode::DatabaseBusy | rusqlite::ErrorCode::DatabaseLocked)
    ) {
        StoreError::LockBusy
    } else {
        StoreError::PolicyUnavailable
    }
}

fn current(connection: &Connection, workspace_id: &str) -> Result<BotAccessPolicy, StoreError> {
    current_optional(connection, workspace_id)?.ok_or(StoreError::PolicyUnavailable)
}
fn current_cached(
    connection: &Connection,
    workspace_id: &str,
) -> Result<Option<BotAccessPolicy>, (StoreError, bool)> {
    let mut stmt = connection
        .prepare_cached(
            "SELECT workspaceId,conversationId,revision,accessLevel,updatedAt,source FROM access_policy WHERE workspaceId=?1 ORDER BY revision DESC LIMIT 1",
        )
        .map_err(|e| {
            let corrupt = is_corrupt_error(&e);
            (policy_sql_error(e), corrupt)
        })?;
    let row: Option<(String, String, i64, String, String, String)> = stmt
        .query_row([workspace_id], |row| {
            Ok((
                row.get(0)?,
                row.get(1)?,
                row.get(2)?,
                row.get(3)?,
                row.get(4)?,
                row.get(5)?,
            ))
        })
        .optional()
        .map_err(|e| {
            let corrupt = is_corrupt_error(&e);
            (policy_sql_error(e), corrupt)
        })?;
    let Some(row) = row else {
        return Ok(None);
    };
    decode_policy_row(workspace_id, row)
        .map(Some)
        .map_err(|e| (e, false))
}
fn decode_policy_row(
    workspace_id: &str,
    row: (String, String, i64, String, String, String),
) -> Result<BotAccessPolicy, StoreError> {
    let level = match row.3.as_str() {
        "ask_before_local" => LocalAccessLevel::AskBeforeLocal,
        "session_local" => LocalAccessLevel::SessionLocal,
        "restricted_local" => LocalAccessLevel::RestrictedLocal,
        "full_local" => LocalAccessLevel::FullLocal,
        _ => return Err(StoreError::PolicyUnavailable),
    };
    if row.0 != workspace_id
        || row.2 <= 0
        || row.2 as u64 > MAX_SAFE_INTEGER
        || !matches!(row.5.as_str(), "legacy_migration" | "new_bot" | "local_ui")
    {
        return Err(StoreError::PolicyUnavailable);
    }
    Ok(BotAccessPolicy {
        workspace_id: row.0,
        conversation_id: row.1,
        revision: row.2 as u64,
        access_level: level,
        updated_at: row.4,
        source: row.5,
    })
}
fn current_optional(
    connection: &Connection,
    workspace_id: &str,
) -> Result<Option<BotAccessPolicy>, StoreError> {
    let row: Option<(String, String, i64, String, String, String)> = connection.query_row(
        "SELECT workspaceId,conversationId,revision,accessLevel,updatedAt,source FROM access_policy WHERE workspaceId=?1 ORDER BY revision DESC LIMIT 1",
        [workspace_id], |row| Ok((row.get(0)?,row.get(1)?,row.get(2)?,row.get(3)?,row.get(4)?,row.get(5)?))).optional()
        .map_err(policy_sql_error)?;
    row.map(|row| decode_policy_row(workspace_id, row))
        .transpose()
}

impl PolicyStore {
    /// Resolve the current Bot principal independently of physical conversation history.
    /// Only profiles predating registration use the legacy metadata lookup.
    pub fn registered_bot_metadata(
        &self,
        w: &str,
        locator: &str,
    ) -> Result<Option<serde_json::Value>, StoreError> {
        if self.profile(w)? != locator {
            return Err(StoreError::OutOfScope);
        }
        let root = self.home.join("projects");
        let path = root.join(w).join("profile.json");
        let before = files::identity(&path)?.ok_or(StoreError::NotFound)?;
        let profile: serde_json::Value =
            serde_json::from_slice(&files::read(&path, 1_048_576)?.ok_or(StoreError::NotFound)?)
                .map_err(|_| StoreError::PolicyUnavailable)?;
        if profile["registrationId"].is_null() {
            return Ok(None);
        }
        let bot = profile["registrationId"]
            .as_str()
            .filter(|s| !s.is_empty())
            .ok_or(StoreError::OutOfScope)?;
        let l = crate::matter::MatterStore::new(&self.home)
            .read(w, |r| {
                r.ok_or(crate::matter::MatterStoreError::NotFound)?
                    .registered_logical(bot)
            })
            .map_err(|_| StoreError::OutOfScope)?;
        let registry = root.join("registry.json");
        let id = files::identity(&registry)?.ok_or(StoreError::NotFound)?;
        let data: serde_json::Value = serde_json::from_slice(
            &files::read(&registry, 16 * 1024 * 1024)?.ok_or(StoreError::NotFound)?,
        )
        .map_err(|_| StoreError::PolicyUnavailable)?;
        let mut rows = data["projects"]
            .as_array()
            .ok_or(StoreError::OutOfScope)?
            .iter()
            .filter(|row| row["workspaceId"] == w);
        let row = rows.next().ok_or(StoreError::OutOfScope)?;
        let folder = row["path"].as_str().ok_or(StoreError::OutOfScope)?;
        let real = row["realPath"].as_str().ok_or(StoreError::OutOfScope)?;
        if rows.next().is_some()
            || !Path::new(folder).is_absolute()
            || !Path::new(folder).is_dir()
            || std::fs::canonicalize(folder).ok().as_deref() != Some(Path::new(real))
            || files::identity(&registry)?.as_ref() != Some(&id)
            || files::identity(&path)?.as_ref() != Some(&before)
            || self.profile(w)? != locator
        {
            return Err(StoreError::OutOfScope);
        }
        Ok(Some(
            serde_json::json!({"id":l,"workspaceId":w,"role":"project_agent","mode":"project_agent","workspacePath":folder,"registrationId":bot,"registrationLocator":locator}),
        ))
    }
}

#[cfg(test)]
mod r43_tests {
    use super::*;

    #[test]
    fn r43_policy_sql_error_distinguishes_busy_and_policy_read_handles_wal() {
        assert_eq!(
            policy_sql_error(rusqlite::Error::SqliteFailure(
                rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_BUSY),
                None,
            )),
            StoreError::LockBusy
        );
        assert_eq!(
            policy_sql_error(rusqlite::Error::SqliteFailure(
                rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_LOCKED),
                None,
            )),
            StoreError::LockBusy
        );
        assert_eq!(
            policy_sql_error(rusqlite::Error::SqliteFailure(
                rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_CORRUPT),
                None,
            )),
            StoreError::PolicyUnavailable
        );

        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("bot-access.sqlite");
        let wconn = Connection::open(&db).unwrap();
        wconn
            .execute_batch(
                "PRAGMA journal_mode=WAL;
                 CREATE TABLE vault_rules (id INTEGER PRIMARY KEY, val TEXT);
                 INSERT INTO vault_rules VALUES (1, 'v1');",
            )
            .unwrap();
        let f1 = crate::sqlite_file::SqliteFile::existing(&db).unwrap();
        let c1 = f1.open_policy_read(Duration::from_millis(500)).unwrap();
        drop(c1);
        // Write to unrelated WAL table `vault_rules` without checkpointing main DB.
        wconn
            .execute("INSERT INTO vault_rules VALUES (2, 'v2')", [])
            .unwrap();
        let f2 = crate::sqlite_file::SqliteFile::existing(&db).unwrap();
        let c2 = f2.open_policy_read(Duration::from_millis(500)).unwrap();
        let count: i64 = c2
            .query_row("SELECT count(*) FROM vault_rules", [], |r| r.get(0))
            .unwrap();
        assert_eq!(count, 2);
    }

    #[test]
    fn r43_vault_split_migration_and_concurrent_policy_read_bench() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path();
        let ws = "ws-vault-split";
        let conv = "conv-vault-split";
        let proj = home.join("projects").join(ws);
        fs::create_dir_all(&proj).unwrap();
        fs::write(
            proj.join("profile.json"),
            serde_json::to_vec(&serde_json::json!({
                "workspaceId": ws,
                "displayName": "Vault Test",
                "agentConversationId": conv,
                "avatar": {}
            }))
            .unwrap(),
        )
        .unwrap();

        let store = PolicyStore::new(home);
        store
            .initialize(
                LocalAccessLevel::AskBeforeLocal,
                "2026-12-23T00:00:00Z",
                None,
            )
            .unwrap();

        // Seed legacy vault_* rows directly inside bot-access.sqlite before split.
        let legacy_db = home.join("project-runtime/bot-access.sqlite");
        let rule = peer_protocol::vault::VaultApprovalRule {
            id: "rule-legacy-1".to_owned(),
            bot_scope: peer_protocol::vault::VaultBotScope::Bot {
                bot_id: ws.to_owned(),
            },
            capability: "local.file.read".to_owned(),
            scope_constraint: peer_protocol::vault::VaultScopeConstraint::Subtree {
                path: "/tmp/example".to_owned(),
            },
            decision: peer_protocol::vault::VaultRuleDecision::AllowAlways,
            created_at: "2026-12-23T00:00:00Z".to_owned(),
            last_matched_at: None,
            match_count: 0,
            revision: 1,
            revoked_at: None,
            source: peer_protocol::vault::VaultRuleSource::LocalUser,
        };
        let rule_json = serde_json::to_string(&rule).unwrap();
        {
            let lconn = Connection::open(&legacy_db).unwrap();
            lconn
                .execute_batch(include_str!("policy/vault_rules.sql"))
                .unwrap();
            lconn
                .execute(
                    "INSERT INTO vault_rules VALUES(?1,?2,?3,1,0,?4)",
                    rusqlite::params![rule.id, ws, rule.capability, rule_json],
                )
                .unwrap();
            lconn
                .execute(
                    "INSERT INTO vault_rule_events(sequence,rule_id,event,at,document) VALUES(1,?1,'upsert','2026-12-23T00:00:00Z',?2)",
                    rusqlite::params![rule.id, rule_json],
                )
                .unwrap();
            lconn
                .execute(
                    "INSERT INTO vault_rule_matches VALUES(?1,'legacy-call-1')",
                    [&rule.id],
                )
                .unwrap();
            lconn
                .execute(
                    "INSERT INTO vault_rule_operations VALUES('op-legacy-1','fp-1','{}')",
                    [],
                )
                .unwrap();
            lconn
                .execute(
                    "INSERT INTO vault_approval_intents VALUES('intent-1','appr-1','{}','null')",
                    [],
                )
                .unwrap();
        }

        vault_store::reset_migrated_cache_for_test();
        let migrated = store.vault_rules(true).unwrap();
        assert_eq!(migrated.len(), 1);
        assert_eq!(migrated[0].id, rule.id);
        let vault_db = vault_store::vault_path(home);
        assert!(vault_db.is_file());
        let backup = home.join("project-runtime/bot-access.sqlite.pre-vault-split.bak");
        assert!(backup.is_file());

        // Verify all 5 tables arrived in vault.sqlite and legacy rows stay intact.
        let vconn = Connection::open(&vault_db).unwrap();
        let lconn = Connection::open(&legacy_db).unwrap();
        for tbl in [
            "vault_rules",
            "vault_rule_events",
            "vault_rule_matches",
            "vault_rule_operations",
            "vault_approval_intents",
        ] {
            let vc: i64 = vconn
                .query_row(&format!("SELECT COUNT(*) FROM {tbl}"), [], |r| r.get(0))
                .unwrap();
            let lc: i64 = lconn
                .query_row(&format!("SELECT COUNT(*) FROM {tbl}"), [], |r| r.get(0))
                .unwrap();
            assert_eq!(vc, 1, "vault.sqlite missing row in {tbl}");
            assert_eq!(lc, 1, "legacy bot-access.sqlite must preserve {tbl}");
        }
        let marker: String = vconn
            .query_row(
                "SELECT value FROM vault_meta WHERE key='migrated_from_bot_access'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(marker, "1");
        // Re-running migration must remain strictly idempotent.
        vault_store::reset_migrated_cache_for_test();
        assert!(vault_store::migrate_vault_if_legacy_present(home).is_ok());
        let vc_after: i64 = vconn
            .query_row("SELECT COUNT(*) FROM vault_rules", [], |r| r.get(0))
            .unwrap();
        assert_eq!(vc_after, 1);

        // Warm persistent policy reader and verify zero quick_check invalidations under
        // concurrent heavy vault_rule_matches writes.
        crate::sqlite_file::clear_quick_check_cache_for_test(&legacy_db);
        let initial = store.read_existing(ws).unwrap();
        assert_eq!(initial.access_level, LocalAccessLevel::AskBeforeLocal);
        let qc_before = crate::sqlite_file::quick_check_runs_for(&legacy_db);

        let home_writer = home.to_owned();
        let ws_writer = ws.to_owned();
        let rule_id = rule.id.clone();
        let writer = std::thread::spawn(move || {
            let wconn = Connection::open(vault_store::vault_path(&home_writer)).unwrap();
            wconn.busy_timeout(Duration::from_secs(3)).unwrap();
            for i in 0..120u32 {
                let call_id = format!("hammer-call-{i}");
                wconn
                    .execute(
                        "INSERT OR IGNORE INTO vault_rule_matches VALUES(?1,?2)",
                        rusqlite::params![rule_id, call_id],
                    )
                    .unwrap();
                if i % 20 == 0 {
                    let _ = ws_writer.len();
                }
            }
        });

        let mut samples_ns = Vec::with_capacity(1000);
        for _ in 0..1000 {
            let t0 = std::time::Instant::now();
            let got = store.read_existing(ws).unwrap();
            samples_ns.push(t0.elapsed().as_nanos() as u64);
            assert_eq!(got.revision, 1);
        }
        writer.join().unwrap();
        let qc_after = crate::sqlite_file::quick_check_runs_for(&legacy_db);
        assert_eq!(
            qc_after - qc_before,
            0,
            "concurrent vault.sqlite writes must trigger 0 bot-access.sqlite quick_checks"
        );
        samples_ns.sort_unstable();
        let p50_us = samples_ns[samples_ns.len() / 2] as f64 / 1_000.0;
        let p95_us = samples_ns[samples_ns.len() * 95 / 100] as f64 / 1_000.0;
        let p99_us = samples_ns[samples_ns.len() * 99 / 100] as f64 / 1_000.0;
        eprintln!(
            "BENCH policy_read_under_vault_writes: n=1000 p50={p50_us:.2}us p95={p95_us:.2}us p99={p99_us:.2}us qc_delta={}",
            qc_after - qc_before
        );
        assert!(p99_us < 1_000.0, "expected sub-ms P99, got {p99_us:.2}us");

        // External process write simulation: PRAGMA data_version invalidates cache immediately.
        lconn
            .execute(
                "INSERT INTO access_policy VALUES(?1,?2,2,'session_local','2026-12-23T00:01:00Z','local_ui')",
                rusqlite::params![ws, conv],
            )
            .unwrap();
        let updated = store.read_existing(ws).unwrap();
        assert_eq!(updated.revision, 2);
        assert_eq!(updated.access_level, LocalAccessLevel::SessionLocal);
        shrink_policy_reader_memory();
    }
}

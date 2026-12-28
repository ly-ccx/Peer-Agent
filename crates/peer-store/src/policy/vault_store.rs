//! Isolated physical storage for high-frequency `vault_*` tables (ADR 170 §2).
//!
//! Splits `vault_rules`, `vault_rule_events`, `vault_rule_matches`,
//! `vault_rule_operations`, and `vault_approval_intents` out of
//! `project-runtime/bot-access.sqlite` into `project-runtime/vault.sqlite` so
//! Vault matching traffic never invalidates `bot-access.sqlite` WAL stamps or
//! `PRAGMA quick_check` caches.
//!
//! Lossless migration contract:
//! - On first open of `vault.sqlite` (or when `vault_meta` lacks the migration
//!   completion marker), if legacy `bot-access.sqlite` contains non-empty
//!   `vault_*` rows, creates a read-only backup (`bot-access.sqlite.pre-vault-split.bak`)
//!   and copies all rows idempotently in a single `IMMEDIATE` transaction.
//! - Original `vault_*` tables and rows in `bot-access.sqlite` are NEVER deleted.

use crate::StoreError;
use peer_protocol::{
    JsonLimits, decode_unique_json,
    vault::{
        VaultApprovalRule, VaultBotScope, VaultRuleDecision, VaultRuleSource, VaultScopeConstraint,
    },
};
use rusqlite::{Connection, OpenFlags, OptionalExtension, TransactionBehavior, config::DbConfig};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    cell::RefCell,
    collections::{BTreeMap, HashMap, HashSet},
    fs, io,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

pub(crate) const VAULT_DB_NAME: &str = "vault.sqlite";
pub(super) const VAULT_READ_TIMEOUT: Duration = Duration::from_secs(3);
const LEGACY_DB_NAME: &str = "bot-access.sqlite";
const BACKUP_DB_NAME: &str = "bot-access.sqlite.pre-vault-split.bak";
const MIGRATION_KEY: &str = "migrated_from_bot_access";
const MIGRATION_COUNTS_KEY: &str = "migration_row_counts";
const VAULT_SCHEMA: &str = include_str!("vault_rules.sql");
const VAULT_META_SQL: &str = "CREATE TABLE IF NOT EXISTS vault_meta (key TEXT PRIMARY KEY NOT NULL, value TEXT NOT NULL) STRICT;";
const VAULT_TABLES: [&str; 5] = [
    "vault_rules",
    "vault_rule_events",
    "vault_rule_matches",
    "vault_rule_operations",
    "vault_approval_intents",
];
const MAX_VAULT_JSON_BYTES: usize = 1_048_576;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum VaultContentClass {
    CleanEmpty,
    ProvablyGlobalOrClassicOnly,
    HasBotOrMigratedEvidence,
    AmbiguousScope,
    Corrupt,
}

fn migrated_identities() -> &'static Mutex<HashSet<(u64, u64)>> {
    static SET: OnceLock<Mutex<HashSet<(u64, u64)>>> = OnceLock::new();
    SET.get_or_init(|| Mutex::new(HashSet::new()))
}

pub(crate) fn vault_path(home: &Path) -> PathBuf {
    home.join("project-runtime").join(VAULT_DB_NAME)
}

fn legacy_path(home: &Path) -> PathBuf {
    home.join("project-runtime").join(LEGACY_DB_NAME)
}

fn file_identity(path: &Path) -> Option<(u64, u64)> {
    let meta = fs::symlink_metadata(path).ok()?;
    if !meta.is_file() {
        return None;
    }
    #[cfg(unix)]
    {
        Some(crate::platform::metadata_dev_ino(&meta))
    }
    #[cfg(windows)]
    {
        crate::platform::physical_file_key(path).ok()
    }
}

fn canonical_db_path(path: &Path) -> Result<PathBuf, StoreError> {
    let parent = fs::canonicalize(path.parent().ok_or(StoreError::PolicyUnavailable)?)
        .map_err(|_| StoreError::PolicyUnavailable)?;
    let name = path.file_name().ok_or(StoreError::PolicyUnavailable)?;
    Ok(parent.join(name))
}

thread_local! {
    static ACTIVE_READ_DEADLINE_HIT: RefCell<Option<Arc<AtomicBool>>> =
        const { RefCell::new(None) };
}

struct ReadDeadlineGuard {
    prev: Option<Arc<AtomicBool>>,
}

impl ReadDeadlineGuard {
    fn enter(hit: Arc<AtomicBool>) -> Self {
        let prev = ACTIVE_READ_DEADLINE_HIT.with(|cell| cell.borrow_mut().replace(hit));
        Self { prev }
    }
}

impl Drop for ReadDeadlineGuard {
    fn drop(&mut self) {
        let prev = self.prev.take();
        let _ = ACTIVE_READ_DEADLINE_HIT.try_with(|cell| {
            *cell.borrow_mut() = prev;
        });
    }
}

struct DisarmGuard<'a>(&'a Connection);

impl Drop for DisarmGuard<'_> {
    fn drop(&mut self) {
        disarm_read_deadline(self.0);
    }
}

pub(super) fn active_read_deadline_hit() -> bool {
    ACTIVE_READ_DEADLINE_HIT
        .try_with(|cell| {
            cell.borrow()
                .as_ref()
                .is_some_and(|flag| flag.swap(false, Ordering::AcqRel))
        })
        .unwrap_or(false)
}

pub(super) fn active_read_sql_error(err: rusqlite::Error) -> StoreError {
    super::policy_read_sql_error(err, active_read_deadline_hit())
}

fn arm_read_deadline(conn: &Connection, deadline: Instant) -> Result<Arc<AtomicBool>, StoreError> {
    if Instant::now() >= deadline {
        return Err(StoreError::LockBusy);
    }
    conn.busy_timeout(deadline.saturating_duration_since(Instant::now()))
        .map_err(|_| StoreError::PolicyUnavailable)?;
    let deadline_hit = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&deadline_hit);
    conn.progress_handler(
        256,
        Some(move || {
            if Instant::now() >= deadline {
                flag.store(true, Ordering::Release);
                true
            } else {
                false
            }
        }),
    );
    Ok(deadline_hit)
}

fn disarm_read_deadline(conn: &Connection) {
    conn.progress_handler(0, None::<fn() -> bool>);
}

pub(super) fn with_read_deadline_ref<T, E>(
    conn: &Connection,
    deadline: Instant,
    map_store: impl FnOnce(StoreError) -> E,
    f: impl FnOnce(&Connection, &AtomicBool) -> Result<T, E>,
) -> Result<T, E> {
    let hit = match arm_read_deadline(conn, deadline) {
        Ok(hit) => hit,
        Err(err) => return Err(map_store(err)),
    };
    let _disarm = DisarmGuard(conn);
    let _scope = ReadDeadlineGuard::enter(Arc::clone(&hit));
    f(conn, &hit)
}

fn configure_conn(conn: &Connection) -> Result<(), StoreError> {
    let deadline = crate::ReadDeadline::after(VAULT_READ_TIMEOUT);
    if Instant::now() >= deadline {
        return Err(StoreError::LockBusy);
    }
    conn.set_db_config(DbConfig::SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE, true)
        .map_err(|_| StoreError::PolicyUnavailable)?;
    conn.busy_timeout(deadline.saturating_duration_since(Instant::now()))
        .map_err(|_| StoreError::PolicyUnavailable)?;
    conn.execute_batch(
        "PRAGMA trusted_schema=OFF; PRAGMA cache_size=-4096; PRAGMA temp_store=MEMORY;",
    )
    .map_err(super::policy_sql_error)?;
    Ok(())
}

pub(super) struct PinnedRoSqlite {
    initial_version: i64,
    pub(super) conn: Connection,
    pub(super) file: crate::sqlite_file::SqliteFile,
    pub(super) path: PathBuf,
    pub(super) identity: (u64, u64),
}

impl PinnedRoSqlite {
    pub(super) fn check_version(&self, deadline: Instant) -> Result<(), StoreError> {
        self.check_version_since(self.initial_version, deadline)
    }

    fn check_version_since(&self, observed: i64, deadline: Instant) -> Result<(), StoreError> {
        self.check_current()?;
        let current: i64 = with_read_deadline_ref(
            &self.conn,
            deadline,
            |err| err,
            |db, hit| {
                db.query_row("PRAGMA main.data_version", [], |r| r.get(0))
                    .map_err(|e| super::policy_read_sql_error(e, hit.load(Ordering::Acquire)))
            },
        )?;
        if current != observed {
            return Err(StoreError::VersionChanged);
        }
        self.check_current()
    }

    pub(super) fn check_current(&self) -> Result<(), StoreError> {
        match fs::symlink_metadata(&self.path) {
            Ok(meta) if !super::progress::is_symlink_or_reparse(&meta) && meta.is_file() => {
                if meta.len() == 0 {
                    return Err(StoreError::PolicyUnavailable);
                }
            }
            Ok(_) => return Err(StoreError::PolicyUnavailable),
            Err(err) if err.kind() == io::ErrorKind::NotFound => {
                return Err(StoreError::PolicyUnavailable);
            }
            Err(_) => return Err(StoreError::PolicyUnavailable),
        }
        self.file.check_current().map_err(super::sqlite_error)?;
        if crate::sqlite_file::database_identity(&self.path) != Some(self.identity) {
            return Err(StoreError::VersionChanged);
        }
        Ok(())
    }

    pub(super) fn invalidate_quick_check_on_db_error(&self, err: StoreError) -> StoreError {
        if err == StoreError::PolicyUnavailable
            && crate::sqlite_file::database_identity(&self.path) == Some(self.identity)
        {
            crate::sqlite_file::invalidate_quick_check(&self.path);
        }
        err
    }
}

pub(super) fn open_ro_sqlite_until(
    path: &Path,
    deadline: Instant,
) -> Result<Option<PinnedRoSqlite>, StoreError> {
    if Instant::now() >= deadline {
        return Err(StoreError::LockBusy);
    }
    match fs::symlink_metadata(path) {
        Ok(meta) if !super::progress::is_symlink_or_reparse(&meta) && meta.is_file() => {
            if meta.len() == 0 {
                return Err(StoreError::PolicyUnavailable);
            }
        }
        Ok(_) => return Err(StoreError::PolicyUnavailable),
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(StoreError::PolicyUnavailable),
    }
    let resolved = canonical_db_path(path)?;
    let identity =
        crate::sqlite_file::database_identity(&resolved).ok_or(StoreError::PolicyUnavailable)?;
    let file = crate::sqlite_file::SqliteFile::existing(&resolved).map_err(super::sqlite_error)?;
    let remaining = deadline.saturating_duration_since(Instant::now());
    if remaining.is_zero() {
        return Err(StoreError::LockBusy);
    }
    // Admission belongs to the caller for the entire bracket. Do not queue
    // a second time while opening its cold SQLite handles.
    let conn = file
        .open_policy_read(remaining)
        .map_err(super::sqlite_error)?;
    let initial_version = conn
        .query_row("PRAGMA main.data_version", [], |r| r.get(0))
        .map_err(super::policy_sql_error)?;
    let pinned_db = PinnedRoSqlite {
        initial_version,
        conn,
        file,
        path: resolved,
        identity,
    };
    with_read_deadline_ref(
        &pinned_db.conn,
        deadline,
        |err| err,
        |c, hit| {
            c.execute_batch("PRAGMA trusted_schema=OFF; PRAGMA temp_store=MEMORY;")
                .map_err(|err| {
                    let mapped = super::policy_read_sql_error(err, hit.load(Ordering::Acquire));
                    pinned_db.invalidate_quick_check_on_db_error(mapped)
                })
        },
    )?;
    pinned_db.check_current()?;
    if Instant::now() >= deadline {
        return Err(StoreError::LockBusy);
    }
    Ok(Some(pinned_db))
}

fn open_legacy_readonly(path: &Path) -> Result<Option<Connection>, StoreError> {
    Ok(
        open_ro_sqlite_until(path, crate::ReadDeadline::after(VAULT_READ_TIMEOUT))?
            .map(|pinned| pinned.conn),
    )
}

fn table_count_with_deadline(
    conn: &Connection,
    name: &str,
    deadline_hit: &AtomicBool,
) -> Result<i64, StoreError> {
    let sql = match name {
        "vault_rules" => "SELECT COUNT(*) FROM vault_rules",
        "vault_rule_events" => "SELECT COUNT(*) FROM vault_rule_events",
        "vault_rule_matches" => "SELECT COUNT(*) FROM vault_rule_matches",
        "vault_rule_operations" => "SELECT COUNT(*) FROM vault_rule_operations",
        "vault_approval_intents" => "SELECT COUNT(*) FROM vault_approval_intents",
        _ => return Err(StoreError::InvalidInput),
    };
    conn.query_row(sql, [], |row| row.get(0))
        .map_err(|err| super::policy_read_sql_error(err, deadline_hit.load(Ordering::Acquire)))
}

fn table_exists(conn: &Connection, name: &str) -> Result<bool, StoreError> {
    conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='table' AND name=?1)",
        [name],
        |row| row.get(0),
    )
    .map_err(super::policy_sql_error)
}

fn table_count(conn: &Connection, name: &str) -> Result<i64, StoreError> {
    let sql = match name {
        "vault_rules" => "SELECT COUNT(*) FROM vault_rules",
        "vault_rule_events" => "SELECT COUNT(*) FROM vault_rule_events",
        "vault_rule_matches" => "SELECT COUNT(*) FROM vault_rule_matches",
        "vault_rule_operations" => "SELECT COUNT(*) FROM vault_rule_operations",
        "vault_approval_intents" => "SELECT COUNT(*) FROM vault_approval_intents",
        _ => return Err(StoreError::InvalidInput),
    };
    conn.query_row(sql, [], |row| row.get(0))
        .map_err(super::policy_sql_error)
}

fn decode_unique_vault_json(raw: &str) -> Result<Value, StoreError> {
    decode_unique_json(
        raw.as_bytes(),
        JsonLimits {
            bytes: MAX_VAULT_JSON_BYTES,
            nodes: 65_536,
            depth: 64,
            string_bytes: MAX_VAULT_JSON_BYTES,
        },
    )
    .map(|decoded| decoded.value)
    .map_err(|_| StoreError::PolicyUnavailable)
}

fn parse_migration_counts_map(raw: &str) -> Result<BTreeMap<String, u64>, StoreError> {
    let val = decode_unique_vault_json(raw)?;
    let Some(obj) = val.as_object() else {
        return Err(StoreError::PolicyUnavailable);
    };
    let mut out = BTreeMap::new();
    for (k, v) in obj {
        if !VAULT_TABLES.contains(&k.as_str()) {
            return Err(StoreError::PolicyUnavailable);
        }
        let Some(cnt) = v.as_u64() else {
            return Err(StoreError::PolicyUnavailable);
        };
        out.insert(k.clone(), cnt);
    }
    Ok(out)
}

fn parse_migration_counts(raw: &str) -> Result<bool, StoreError> {
    Ok(!parse_migration_counts_map(raw)?.is_empty())
}

fn is_sha256_hex(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn sha256_json<T: serde::Serialize>(value: &T) -> Result<String, StoreError> {
    let encoded = serde_json::to_string(value).map_err(|_| StoreError::PolicyUnavailable)?;
    Ok(format!("{:x}", Sha256::digest(encoded.as_bytes())))
}

fn browser_grant_key(workspace: &str, grant: &str) -> Result<String, StoreError> {
    Ok(format!(
        "browser-grant\x1e{}",
        sha256_json(&(workspace, grant))?
    ))
}

fn browser_call_key(conversation: &str, call: &str) -> Result<String, StoreError> {
    Ok(format!(
        "browser-image\x1e{}",
        sha256_json(&(conversation, call))?
    ))
}

fn browser_revoke_signature(
    workspace: &str,
    conversation: &str,
    call: &str,
) -> Result<String, StoreError> {
    sha256_json(&("revoke_browser_call", workspace, conversation, call))
}

pub(super) fn is_valid_global_rule(rule: &VaultApprovalRule) -> bool {
    matches!(rule.bot_scope, VaultBotScope::Global)
        && !rule.id.is_empty()
        && !rule.capability.is_empty()
        && rule.revision >= 1
        && !rule.created_at.is_empty()
        && rule.decision != VaultRuleDecision::AllowAlways
        && rule.source == VaultRuleSource::LocalUser
        && !matches!(
            rule.scope_constraint,
            VaultScopeConstraint::ExternalDirectoryV1 { .. }
        )
}

pub(super) fn inspect_vault_file_until(
    vault_path: &Path,
    deadline: Instant,
    cancelled: Option<&AtomicBool>,
) -> Result<Option<VaultContentClass>, StoreError> {
    if cancelled.is_some_and(|c| c.load(Ordering::Acquire)) {
        return Err(StoreError::Cancelled);
    }
    let Some(pinned_db) = open_ro_sqlite_until(vault_path, deadline)? else {
        return Ok(None);
    };
    let class = inspect_vault_db_conn(&pinned_db.conn, deadline, cancelled)
        .map_err(|err| pinned_db.invalidate_quick_check_on_db_error(err))?;
    if class == VaultContentClass::Corrupt {
        crate::sqlite_file::invalidate_quick_check(&pinned_db.path);
    }
    pinned_db.check_current()?;
    Ok(Some(class))
}

fn inspect_vault_db_conn(
    conn: &Connection,
    deadline: Instant,
    cancelled: Option<&AtomicBool>,
) -> Result<VaultContentClass, StoreError> {
    with_read_deadline_ref(
        conn,
        deadline,
        |err| err,
        |conn, hit| {
            let sql_err = |err| super::policy_read_sql_error(err, hit.load(Ordering::Acquire));
            let check_step = || -> Result<(), StoreError> {
                if cancelled.is_some_and(|c| c.load(Ordering::Acquire)) {
                    return Err(StoreError::Cancelled);
                }
                if Instant::now() >= deadline {
                    return Err(StoreError::LockBusy);
                }
                Ok(())
            };
            check_step()?;
            let tx = conn.unchecked_transaction().map_err(sql_err)?;
            let mut tables = HashSet::new();
            {
                let mut stmt = tx
                    .prepare("SELECT type, name FROM sqlite_schema WHERE name NOT LIKE 'sqlite_%'")
                    .map_err(sql_err)?;
                let mut rows = stmt.query([]).map_err(sql_err)?;
                while let Some(row) = rows.next().map_err(sql_err)? {
                    check_step()?;
                    let kind: String = row.get(0).map_err(sql_err)?;
                    let name: String = row.get(1).map_err(sql_err)?;
                    match kind.as_str() {
                        "table" => {
                            if name != "vault_meta" && !VAULT_TABLES.contains(&name.as_str()) {
                                return Ok(VaultContentClass::Corrupt);
                            }
                            tables.insert(name);
                        }
                        "index" => {}
                        _ => return Ok(VaultContentClass::Corrupt),
                    }
                }
            }
            let has_meta = tables.contains("vault_meta");
            let has_all_five = VAULT_TABLES.iter().all(|t| tables.contains(*t));
            if !has_meta {
                return Ok(VaultContentClass::Corrupt);
            }
            let migrated: Option<String> = tx
                .query_row(
                    "SELECT value FROM vault_meta WHERE key=?1",
                    [MIGRATION_KEY],
                    |row| row.get(0),
                )
                .optional()
                .map_err(sql_err)?;
            let counts: Option<String> = tx
                .query_row(
                    "SELECT value FROM vault_meta WHERE key=?1",
                    [MIGRATION_COUNTS_KEY],
                    |row| row.get(0),
                )
                .optional()
                .map_err(sql_err)?;
            let migrated_nonzero = match counts.as_deref() {
                Some(raw) => match parse_migration_counts(raw) {
                    Ok(nz) => nz,
                    Err(_) => return Ok(VaultContentClass::Corrupt),
                },
                None => false,
            };
            if migrated.as_deref() == Some("1") && migrated_nonzero && !has_all_five {
                return Ok(VaultContentClass::HasBotOrMigratedEvidence);
            }
            if migrated.as_deref() != Some("1") || !has_all_five {
                return Ok(VaultContentClass::Corrupt);
            }

            let mut any_rows = false;
            let mut has_bot_or_migrated = migrated_nonzero;
            let mut has_ambiguous = false;

            // 1. `vault_rules`: strictly validate schema & Global vs Bot consistency.
            {
                let mut stmt = tx
                    .prepare(
                        "SELECT id, bot_id, capability, revision, revoked, document FROM vault_rules",
                    )
                    .map_err(sql_err)?;
                let mut rows = stmt.query([]).map_err(sql_err)?;
                while let Some(row) = rows.next().map_err(sql_err)? {
                    check_step()?;
                    any_rows = true;
                    let id: String = row.get(0).map_err(sql_err)?;
                    let bot_id: Option<String> = row.get(1).map_err(sql_err)?;
                    let capability: String = row.get(2).map_err(sql_err)?;
                    let revision: i64 = row.get(3).map_err(sql_err)?;
                    let revoked: i64 = row.get(4).map_err(sql_err)?;
                    let document: String = row.get(5).map_err(sql_err)?;
                    let Ok(val) = decode_unique_vault_json(&document) else {
                        return Ok(VaultContentClass::Corrupt);
                    };
                    let Ok(rule) = serde_json::from_value::<VaultApprovalRule>(val) else {
                        return Ok(VaultContentClass::Corrupt);
                    };
                    if id.is_empty()
                        || capability.is_empty()
                        || revision < 1
                        || rule.id != id
                        || rule.capability != capability
                        || rule.revision != revision as u64
                        || rule.revoked_at.is_some() != (revoked != 0)
                    {
                        return Ok(VaultContentClass::Corrupt);
                    }
                    match (bot_id.as_deref(), &rule.bot_scope) {
                        (None, VaultBotScope::Global) => {
                            if !is_valid_global_rule(&rule) {
                                return Ok(VaultContentClass::Corrupt);
                            }
                        }
                        (Some(col_bot), VaultBotScope::Bot { bot_id })
                            if !col_bot.is_empty() && col_bot == bot_id =>
                        {
                            has_bot_or_migrated = true;
                        }
                        _ => return Ok(VaultContentClass::Corrupt),
                    }
                }
            }

            // 2. `vault_rule_events`: Global upsert/revoke only; activate or Bot marks Bot evidence.
            {
                let mut stmt = tx
                    .prepare("SELECT rule_id, event, at, document FROM vault_rule_events")
                    .map_err(sql_err)?;
                let mut rows = stmt.query([]).map_err(sql_err)?;
                while let Some(row) = rows.next().map_err(sql_err)? {
                    check_step()?;
                    any_rows = true;
                    let rule_id: String = row.get(0).map_err(sql_err)?;
                    let event: String = row.get(1).map_err(sql_err)?;
                    let at: String = row.get(2).map_err(sql_err)?;
                    let document: String = row.get(3).map_err(sql_err)?;
                    if !matches!(event.as_str(), "upsert" | "revoke" | "activate") || at.is_empty()
                    {
                        return Ok(VaultContentClass::Corrupt);
                    }
                    let Ok(val) = decode_unique_vault_json(&document) else {
                        return Ok(VaultContentClass::Corrupt);
                    };
                    let Ok(rule) = serde_json::from_value::<VaultApprovalRule>(val) else {
                        return Ok(VaultContentClass::Corrupt);
                    };
                    if rule.id != rule_id {
                        return Ok(VaultContentClass::Corrupt);
                    }
                    match &rule.bot_scope {
                        VaultBotScope::Global => {
                            if event == "activate" || !is_valid_global_rule(&rule) {
                                return Ok(VaultContentClass::Corrupt);
                            }
                        }
                        VaultBotScope::Bot { bot_id } if !bot_id.is_empty() => {
                            has_bot_or_migrated = true;
                        }
                        _ => return Ok(VaultContentClass::Corrupt),
                    }
                }
            }

            // 3. `vault_rule_matches`: only written for Bot principals.
            let has_matches: bool = tx
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM vault_rule_matches)",
                    [],
                    |row| row.get(0),
                )
                .map_err(sql_err)?;
            if has_matches {
                any_rows = true;
                has_bot_or_migrated = true;
            }

            // 4. `vault_approval_intents`: Bot-only pending decisions (known or unknown).
            {
                let mut stmt = tx
                    .prepare("SELECT binding, rule FROM vault_approval_intents")
                    .map_err(sql_err)?;
                let mut rows = stmt.query([]).map_err(sql_err)?;
                while let Some(row) = rows.next().map_err(sql_err)? {
                    check_step()?;
                    any_rows = true;
                    let binding_raw: String = row.get(0).map_err(sql_err)?;
                    let rule_raw: String = row.get(1).map_err(sql_err)?;
                    let Ok(binding) = decode_unique_vault_json(&binding_raw) else {
                        return Ok(VaultContentClass::Corrupt);
                    };
                    if decode_unique_vault_json(&rule_raw).is_err() {
                        return Ok(VaultContentClass::Corrupt);
                    }
                    if binding.get("workspace").and_then(Value::as_str).is_some() {
                        has_bot_or_migrated = true;
                    } else {
                        has_ambiguous = true;
                    }
                }
            }

            // 5. `vault_rule_operations`: distinguish valid Global rule receipts,
            //    Classic browser receipts (including cryptographically bound post-revoke
            //    history with zero format change), Bot receipts, and unknown/ambiguous receipts.
            let mut classic_grant_keys = HashSet::new();
            let mut bot_grant_keys = HashSet::new();
            let mut classic_revoke_sigs: HashMap<(String, String), String> = HashMap::new();
            let mut bot_revoke_sigs: HashSet<(String, String)> = HashSet::new();
            let mut revoked_grant_keys = HashSet::new();
            let mut deferred_browser_grants: Vec<(String, String)> = Vec::new();
            let mut deferred_classic_revocations: Vec<(String, String)> = Vec::new();
            {
                let mut stmt = tx
                    .prepare("SELECT operation_id, fingerprint, receipt FROM vault_rule_operations")
                    .map_err(sql_err)?;
                let mut rows = stmt.query([]).map_err(sql_err)?;
                while let Some(row) = rows.next().map_err(sql_err)? {
                    check_step()?;
                    any_rows = true;
                    let op_id: String = row.get(0).map_err(sql_err)?;
                    let fp: String = row.get(1).map_err(sql_err)?;
                    let raw: String = row.get(2).map_err(sql_err)?;
                    let Ok(val) = decode_unique_vault_json(&raw) else {
                        return Ok(VaultContentClass::Corrupt);
                    };
                    match fp.as_str() {
                        "browser_owner" => {
                            let obj = val.as_object();
                            let ws = obj.and_then(|m| m.get("workspace")).and_then(Value::as_str);
                            let conv = obj
                                .and_then(|m| m.get("conversation"))
                                .and_then(Value::as_str);
                            let call = obj.and_then(|m| m.get("call")).and_then(Value::as_str);
                            let grant = obj.and_then(|m| m.get("grant")).and_then(Value::as_str);
                            if let (Some(m), Some(ws), Some(conv), Some(call), Some(grant)) =
                                (obj, ws, conv, call, grant)
                                && m.len() == 4
                                && !ws.is_empty()
                                && !conv.is_empty()
                                && !call.is_empty()
                                && !grant.is_empty()
                                && op_id == format!("{}/owner", browser_call_key(conv, call)?)
                            {
                                let gk = browser_grant_key(ws, grant)?;
                                let sig = browser_revoke_signature(ws, conv, call)?;
                                if super::vault_rules::browser::is_classic_owner(ws) {
                                    classic_grant_keys.insert(gk.clone());
                                    classic_revoke_sigs.insert((sig, call.to_owned()), gk);
                                } else if ws.starts_with('@') {
                                    has_ambiguous = true;
                                } else {
                                    bot_grant_keys.insert(gk);
                                    bot_revoke_sigs.insert((sig, call.to_owned()));
                                    has_bot_or_migrated = true;
                                }
                            } else {
                                has_ambiguous = true;
                            }
                        }
                        "browser_image" => {
                            if let Ok(binding) = serde_json::from_value::<
                                super::vault_rules::browser::ImageGrantBinding,
                            >(val)
                                && op_id
                                    == browser_call_key(
                                        &binding.conversation_id,
                                        &binding.tool_call_id,
                                    )?
                            {
                                let gk =
                                    browser_grant_key(&binding.workspace_id, &binding.grant_id)?;
                                let sig = browser_revoke_signature(
                                    &binding.workspace_id,
                                    &binding.conversation_id,
                                    &binding.tool_call_id,
                                )?;
                                if super::vault_rules::browser::is_classic_owner(
                                    &binding.workspace_id,
                                ) {
                                    if binding.rule.is_some()
                                        || binding.related_origins.iter().any(|r| r.rule.is_some())
                                    {
                                        return Ok(VaultContentClass::Corrupt);
                                    }
                                    classic_grant_keys.insert(gk.clone());
                                    classic_revoke_sigs.insert((sig, binding.tool_call_id), gk);
                                } else if binding.workspace_id.starts_with('@') {
                                    has_ambiguous = true;
                                } else {
                                    bot_grant_keys.insert(gk);
                                    bot_revoke_sigs.insert((sig, binding.tool_call_id));
                                    has_bot_or_migrated = true;
                                }
                            } else {
                                has_ambiguous = true;
                            }
                        }
                        "browser_observation" => {
                            if let Ok(obs) = serde_json::from_value::<
                                super::vault_rules::browser::ObservationReceipt,
                            >(val)
                                && op_id
                                    == format!(
                                        "{}/observation",
                                        browser_call_key(
                                            &obs.observation.conversation_id,
                                            &obs.observation.tool_call_id
                                        )?
                                    )
                            {
                                let b = &obs.observation;
                                let gk = browser_grant_key(&b.workspace_id, &b.grant_id)?;
                                let sig = browser_revoke_signature(
                                    &b.workspace_id,
                                    &b.conversation_id,
                                    &b.tool_call_id,
                                )?;
                                if super::vault_rules::browser::is_classic_owner(&b.workspace_id) {
                                    if b.rule.is_some()
                                        || b.related_origins.iter().any(|r| r.rule.is_some())
                                    {
                                        return Ok(VaultContentClass::Corrupt);
                                    }
                                    classic_grant_keys.insert(gk.clone());
                                    classic_revoke_sigs.insert((sig, b.tool_call_id.clone()), gk);
                                } else if b.workspace_id.starts_with('@') {
                                    has_ambiguous = true;
                                } else {
                                    bot_grant_keys.insert(gk);
                                    bot_revoke_sigs.insert((sig, b.tool_call_id.clone()));
                                    has_bot_or_migrated = true;
                                }
                            } else {
                                has_ambiguous = true;
                            }
                        }
                        "browser_transfer" => {
                            if let Ok(tr) = serde_json::from_value::<
                                super::vault_rules::browser::TransferReceipt,
                            >(val)
                                && op_id
                                    == format!(
                                        "{}/transfer",
                                        browser_call_key(
                                            &tr.binding.conversation_id,
                                            &tr.binding.tool_call_id
                                        )?
                                    )
                            {
                                let b = &tr.binding;
                                let gk = browser_grant_key(&b.workspace_id, &b.grant_id)?;
                                let sig = browser_revoke_signature(
                                    &b.workspace_id,
                                    &b.conversation_id,
                                    &b.tool_call_id,
                                )?;
                                if super::vault_rules::browser::is_classic_owner(&b.workspace_id) {
                                    if b.rule.is_some()
                                        || b.related_origins.iter().any(|r| r.rule.is_some())
                                    {
                                        return Ok(VaultContentClass::Corrupt);
                                    }
                                    classic_grant_keys.insert(gk.clone());
                                    classic_revoke_sigs.insert((sig, b.tool_call_id.clone()), gk);
                                } else if b.workspace_id.starts_with('@') {
                                    has_ambiguous = true;
                                } else {
                                    bot_grant_keys.insert(gk);
                                    bot_revoke_sigs.insert((sig, b.tool_call_id.clone()));
                                    has_bot_or_migrated = true;
                                }
                            } else {
                                has_ambiguous = true;
                            }
                        }
                        "browser_goal_image" => {
                            if let Ok(goal) = serde_json::from_value::<
                                super::vault_rules::browser::GoalImageReceipt,
                            >(val)
                                && op_id
                                    == format!(
                                        "{}/goal",
                                        browser_call_key(&goal.conversation, &goal.tool_call)?
                                    )
                            {
                                let gk = browser_grant_key(&goal.owner, &goal.grant)?;
                                let sig = browser_revoke_signature(
                                    &goal.owner,
                                    &goal.conversation,
                                    &goal.tool_call,
                                )?;
                                if super::vault_rules::browser::is_classic_owner(&goal.owner) {
                                    classic_grant_keys.insert(gk.clone());
                                    classic_revoke_sigs.insert((sig, goal.tool_call), gk);
                                } else if goal.owner.starts_with('@') {
                                    has_ambiguous = true;
                                } else {
                                    bot_grant_keys.insert(gk);
                                    bot_revoke_sigs.insert((sig, goal.tool_call));
                                    has_bot_or_migrated = true;
                                }
                            } else {
                                has_ambiguous = true;
                            }
                        }
                        "browser_grant" | "browser_dispatch_scope" => {
                            deferred_browser_grants.push((op_id, fp));
                        }
                        "browser_revoke" => {
                            if val == Value::Bool(true)
                                && let Some(base) = op_id.strip_suffix("/revoke")
                            {
                                revoked_grant_keys.insert(base.to_owned());
                                deferred_browser_grants.push((op_id, fp));
                            } else {
                                has_ambiguous = true;
                            }
                        }
                        "browser_profile_retired" => {
                            has_ambiguous = true;
                        }
                        _ if fp.starts_with("peer-json:1:vault-approval:")
                            || (val.is_object()
                                && val.get("ok").and_then(Value::as_bool).is_some()
                                && (val.get("approval").is_some()
                                    || val.get("code").is_some())) =>
                        {
                            has_bot_or_migrated = true;
                        }
                        _ if is_sha256_hex(&fp) => {
                            if let Some(obj) = val.as_object()
                                && obj.len() == 3
                                && obj.get("ok") == Some(&Value::Bool(true))
                                && obj.get("revoked") == Some(&Value::Bool(true))
                                && let Some(call) = obj
                                    .get("toolCallId")
                                    .and_then(Value::as_str)
                                    .filter(|s| !s.is_empty())
                            {
                                deferred_classic_revocations.push((fp, call.to_owned()));
                            } else if let Ok(rule) =
                                serde_json::from_value::<VaultApprovalRule>(val)
                            {
                                match &rule.bot_scope {
                                    VaultBotScope::Global => {
                                        if !is_valid_global_rule(&rule) {
                                            return Ok(VaultContentClass::Corrupt);
                                        }
                                    }
                                    VaultBotScope::Bot { bot_id } if !bot_id.is_empty() => {
                                        has_bot_or_migrated = true;
                                    }
                                    _ => return Ok(VaultContentClass::Corrupt),
                                }
                            } else {
                                has_ambiguous = true;
                            }
                        }
                        _ => {
                            has_ambiguous = true;
                        }
                    }
                }
            }
            for (op_id, fp) in deferred_browser_grants {
                check_step()?;
                let base = match fp.as_str() {
                    "browser_grant" => Some(op_id.as_str()),
                    "browser_dispatch_scope" => op_id.strip_suffix("/scope"),
                    "browser_revoke" => op_id.strip_suffix("/revoke"),
                    _ => None,
                };
                if let Some(base) = base {
                    if classic_grant_keys.contains(base) {
                        continue;
                    }
                    if bot_grant_keys.contains(base) {
                        has_bot_or_migrated = true;
                        continue;
                    }
                }
                has_ambiguous = true;
            }
            for (fp, call) in deferred_classic_revocations {
                check_step()?;
                let key = (fp, call);
                if let Some(gk) = classic_revoke_sigs.get(&key)
                    && revoked_grant_keys.contains(gk)
                {
                    continue;
                }
                if bot_revoke_sigs.contains(&key) {
                    has_bot_or_migrated = true;
                    continue;
                }
                has_ambiguous = true;
            }
            check_step()?;
            if has_bot_or_migrated {
                Ok(VaultContentClass::HasBotOrMigratedEvidence)
            } else if has_ambiguous {
                Ok(VaultContentClass::AmbiguousScope)
            } else if !any_rows {
                Ok(VaultContentClass::CleanEmpty)
            } else {
                Ok(VaultContentClass::ProvablyGlobalOrClassicOnly)
            }
        },
    )
}

struct LegacyVaultRuleRow {
    id: String,
    bot_id: Option<String>,
    capability: String,
    revision: i64,
    revoked: i64,
    document: String,
}

#[derive(Default)]
struct LegacyVaultSnapshot {
    counts: BTreeMap<&'static str, u64>,
    rules: Vec<LegacyVaultRuleRow>,
}

fn read_legacy_vault_snapshot_in_tx(
    tx: &Connection,
    deadline: Instant,
    hit: &AtomicBool,
) -> Result<LegacyVaultSnapshot, StoreError> {
    let sql_err = |err| super::policy_read_sql_error(err, hit.load(Ordering::Acquire));
    let mut present = Vec::new();
    {
        let mut stmt = tx
            .prepare(
                "SELECT name FROM sqlite_schema WHERE type='table' AND name IN ('vault_rules','vault_rule_events','vault_rule_matches','vault_rule_operations','vault_approval_intents')",
            )
            .map_err(sql_err)?;
        let mut rows = stmt.query([]).map_err(sql_err)?;
        while let Some(row) = rows.next().map_err(sql_err)? {
            let name: String = row.get(0).map_err(sql_err)?;
            if let Some(&known) = VAULT_TABLES.iter().find(|&&t| t == name.as_str()) {
                present.push(known);
            }
        }
    }
    if present.is_empty() {
        return Ok(LegacyVaultSnapshot::default());
    }
    let mut snapshot = LegacyVaultSnapshot::default();
    for tbl in present {
        let count = table_count_with_deadline(tx, tbl, hit)?;
        if count < 0 {
            return Err(StoreError::PolicyUnavailable);
        }
        if count > 0 {
            snapshot.counts.insert(tbl, count as u64);
        }
        if Instant::now() >= deadline {
            return Err(StoreError::LockBusy);
        }
    }
    if snapshot.counts.get("vault_rules").copied().unwrap_or(0) > 0 {
        let mut stmt = tx
            .prepare("SELECT id, bot_id, capability, revision, revoked, document FROM vault_rules")
            .map_err(sql_err)?;
        let mut rows = stmt.query([]).map_err(sql_err)?;
        while let Some(row) = rows.next().map_err(sql_err)? {
            snapshot.rules.push(LegacyVaultRuleRow {
                id: row.get(0).map_err(sql_err)?,
                bot_id: row.get(1).map_err(sql_err)?,
                capability: row.get(2).map_err(sql_err)?,
                revision: row.get(3).map_err(sql_err)?,
                revoked: row.get(4).map_err(sql_err)?,
                document: row.get(5).map_err(sql_err)?,
            });
            if Instant::now() >= deadline {
                return Err(StoreError::LockBusy);
            }
        }
    }
    Ok(snapshot)
}

fn validate_vault_db_for_authority_conn(
    vault_db: &PinnedRoSqlite,
    legacy_vault: &LegacyVaultSnapshot,
    deadline: Instant,
) -> Result<(), StoreError> {
    with_read_deadline_ref(
        &vault_db.conn,
        deadline,
        |err| err,
        |conn, hit| {
            let sql_err = |err| {
                let mapped = super::policy_read_sql_error(err, hit.load(Ordering::Acquire));
                vault_db.invalidate_quick_check_on_db_error(mapped)
            };
            let tx = conn.unchecked_transaction().map_err(sql_err)?;
            let mut tables = HashSet::new();
            {
                let mut stmt = tx
                    .prepare("SELECT type, name FROM sqlite_schema WHERE name NOT LIKE 'sqlite_%'")
                    .map_err(sql_err)?;
                let mut rows = stmt.query([]).map_err(sql_err)?;
                while let Some(row) = rows.next().map_err(sql_err)? {
                    let kind: String = row.get(0).map_err(sql_err)?;
                    let name: String = row.get(1).map_err(sql_err)?;
                    match kind.as_str() {
                        "table" => {
                            if name != "vault_meta" && !VAULT_TABLES.contains(&name.as_str()) {
                                vault_db.invalidate_quick_check_on_db_error(
                                    StoreError::PolicyUnavailable,
                                );
                                return Err(StoreError::PolicyUnavailable);
                            }
                            tables.insert(name);
                        }
                        "index" => {}
                        _ => {
                            vault_db
                                .invalidate_quick_check_on_db_error(StoreError::PolicyUnavailable);
                            return Err(StoreError::PolicyUnavailable);
                        }
                    }
                    if Instant::now() >= deadline {
                        return Err(StoreError::LockBusy);
                    }
                }
            }
            if !tables.contains("vault_meta") || !VAULT_TABLES.iter().all(|t| tables.contains(*t)) {
                vault_db.invalidate_quick_check_on_db_error(StoreError::PolicyUnavailable);
                return Err(StoreError::PolicyUnavailable);
            }
            let migrated: Option<String> = tx
                .query_row(
                    "SELECT value FROM vault_meta WHERE key=?1",
                    [MIGRATION_KEY],
                    |row| row.get(0),
                )
                .optional()
                .map_err(sql_err)?;
            if migrated.as_deref() != Some("1") {
                vault_db.invalidate_quick_check_on_db_error(StoreError::PolicyUnavailable);
                return Err(StoreError::PolicyUnavailable);
            }
            let recorded_counts = match tx
                .query_row(
                    "SELECT value FROM vault_meta WHERE key=?1",
                    [MIGRATION_COUNTS_KEY],
                    |row| row.get::<_, String>(0),
                )
                .optional()
                .map_err(sql_err)?
            {
                Some(raw) => parse_migration_counts_map(&raw)
                    .map_err(|err| vault_db.invalidate_quick_check_on_db_error(err))?,
                None => BTreeMap::new(),
            };
            // Verify append-only migrated table counts are never truncated below migration records.
            for (tbl, &recorded) in &recorded_counts {
                if recorded > 0 && tbl != "vault_approval_intents" {
                    let actual = table_count_with_deadline(&tx, tbl, hit)
                        .map_err(|err| vault_db.invalidate_quick_check_on_db_error(err))?;
                    if actual < 0 || (actual as u64) < recorded {
                        return Err(StoreError::PolicyUnavailable);
                    }
                }
            }
            // Dual-DB coexistence guard (B2 / K2): an empty or incomplete `vault.sqlite`
            // MUST NEVER silently mask unmigrated legacy `bot-access.sqlite` rows (e.g. Deny)
            // or resurrect revoked legacy permissions, and we never union both DBs.
            if !legacy_vault.counts.is_empty() {
                for (&tbl, &legacy_cnt) in &legacy_vault.counts {
                    let Some(&recorded) = recorded_counts.get(tbl) else {
                        return Err(StoreError::PolicyUnavailable);
                    };
                    if recorded < legacy_cnt {
                        return Err(StoreError::PolicyUnavailable);
                    }
                    if tbl != "vault_approval_intents" {
                        let actual = table_count_with_deadline(&tx, tbl, hit)
                            .map_err(|err| vault_db.invalidate_quick_check_on_db_error(err))?;
                        if actual < 0 || (actual as u64) < legacy_cnt {
                            return Err(StoreError::PolicyUnavailable);
                        }
                    }
                }
                for lr in &legacy_vault.rules {
                    let existing: Option<(Option<String>, String, i64, i64, String)> = tx
                        .query_row(
                            "SELECT bot_id, capability, revision, revoked, document FROM vault_rules WHERE id=?1",
                            [&lr.id],
                            |row| {
                                Ok((
                                    row.get(0)?,
                                    row.get(1)?,
                                    row.get(2)?,
                                    row.get(3)?,
                                    row.get(4)?,
                                ))
                            },
                        )
                        .optional()
                        .map_err(sql_err)?;
                    let Some((v_bot, v_cap, v_rev, v_revoked, v_doc)) = existing else {
                        return Err(StoreError::PolicyUnavailable);
                    };
                    if v_bot != lr.bot_id
                        || v_cap != lr.capability
                        || lr.revision > v_rev
                        || (lr.revision == v_rev
                            && (lr.revoked != v_revoked || lr.document != v_doc))
                        || (lr.revoked != 0 && v_revoked == 0)
                    {
                        return Err(StoreError::PolicyUnavailable);
                    }
                    if Instant::now() >= deadline {
                        return Err(StoreError::LockBusy);
                    }
                }
            }
            if Instant::now() >= deadline {
                return Err(StoreError::LockBusy);
            }
            Ok(())
        },
    )
}

fn ensure_readonly_backup(src: &Connection, runtime_dir: &Path) -> Result<(), StoreError> {
    let runtime_dir = fs::canonicalize(runtime_dir).map_err(|_| StoreError::PolicyUnavailable)?;
    let backup = runtime_dir.join(BACKUP_DB_NAME);
    if backup.exists() {
        return Ok(());
    }
    let tmp = runtime_dir.join(format!(
        "{BACKUP_DB_NAME}.{}.{}.tmp",
        std::process::id(),
        uuid::Uuid::new_v4().simple()
    ));
    let created = crate::platform::create_new_private_file(&tmp)
        .map_err(|_| StoreError::PolicyUnavailable)?;
    if !created {
        return Ok(());
    }
    let res = (|| -> Result<(), StoreError> {
        let mut dst = Connection::open_with_flags(
            &tmp,
            OpenFlags::SQLITE_OPEN_READ_WRITE
                | OpenFlags::SQLITE_OPEN_NOFOLLOW
                | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )
        .map_err(super::policy_sql_error)?;
        {
            let bkp =
                rusqlite::backup::Backup::new(src, &mut dst).map_err(super::policy_sql_error)?;
            bkp.step(-1).map_err(super::policy_sql_error)?;
        }
        drop(dst);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(&tmp, fs::Permissions::from_mode(0o400));
        }
        if !backup.exists() {
            fs::rename(&tmp, &backup).map_err(|_| StoreError::PolicyUnavailable)?;
        } else {
            let _ = fs::remove_file(&tmp);
        }
        Ok(())
    })();
    if res.is_err() {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(&tmp, fs::Permissions::from_mode(0o600));
        }
        let _ = fs::remove_file(&tmp);
    }
    res
}

fn is_migrated(conn: &Connection) -> Result<bool, StoreError> {
    if !table_exists(conn, "vault_meta")? {
        return Ok(false);
    }
    let marker: Option<String> = conn
        .query_row(
            "SELECT value FROM vault_meta WHERE key=?1",
            [MIGRATION_KEY],
            |row| row.get(0),
        )
        .optional()
        .map_err(super::policy_sql_error)?;
    Ok(marker.as_deref() == Some("1"))
}

fn migrate_if_needed(
    home: &Path,
    conn: &mut Connection,
    identity: (u64, u64),
    source: Option<&BotAuthorityBracket>,
) -> Result<(), StoreError> {
    let cached = migrated_identities()
        .lock()
        .is_ok_and(|set| set.contains(&identity));
    if cached && is_migrated(conn)? {
        return Ok(());
    }
    let tx = conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(super::policy_sql_error)?;
    tx.execute_batch(VAULT_SCHEMA)
        .map_err(super::policy_sql_error)?;
    tx.execute_batch(VAULT_META_SQL)
        .map_err(super::policy_sql_error)?;
    if is_migrated(&tx)? {
        tx.commit().map_err(super::policy_sql_error)?;
        if let Ok(mut set) = migrated_identities().lock() {
            if set.len() > 256 {
                set.clear();
            }
            set.insert(identity);
        }
        return Ok(());
    }

    let legacy_db = legacy_path(home);
    let mut counts = serde_json::Map::new();
    let standalone = if source.is_none() {
        open_legacy_readonly(&legacy_db)?
    } else {
        None
    };
    let legacy = source
        .and_then(BotAuthorityBracket::legacy_db)
        .map(|p| &p.conn)
        .or(standalone.as_ref());
    if let Some(legacy) = legacy {
        let legacy_conn = legacy
            .unchecked_transaction()
            .map_err(super::policy_sql_error)?;
        let mut present = Vec::new();
        let mut total_rows = 0i64;
        for name in VAULT_TABLES {
            if table_exists(&legacy_conn, name)? {
                let c = table_count(&legacy_conn, name)?;
                total_rows = total_rows.saturating_add(c);
                present.push((name, c));
            }
        }
        if total_rows > 0 {
            let runtime_dir = home.join("project-runtime");
            ensure_readonly_backup(&legacy_conn, &runtime_dir)?;
            for &(name, expected) in &present {
                match name {
                    "vault_rules" => {
                        let mut src = legacy_conn
                            .prepare("SELECT id,bot_id,capability,revision,revoked,document FROM vault_rules")
                            .map_err(super::policy_sql_error)?;
                        let mut dst = tx
                            .prepare("INSERT OR IGNORE INTO vault_rules(id,bot_id,capability,revision,revoked,document) VALUES(?1,?2,?3,?4,?5,?6)")
                            .map_err(super::policy_sql_error)?;
                        let mut rows = src.query([]).map_err(super::policy_sql_error)?;
                        while let Some(row) = rows.next().map_err(super::policy_sql_error)? {
                            dst.execute(rusqlite::params![
                                row.get::<_, String>(0).map_err(super::policy_sql_error)?,
                                row.get::<_, Option<String>>(1)
                                    .map_err(super::policy_sql_error)?,
                                row.get::<_, String>(2).map_err(super::policy_sql_error)?,
                                row.get::<_, i64>(3).map_err(super::policy_sql_error)?,
                                row.get::<_, i64>(4).map_err(super::policy_sql_error)?,
                                row.get::<_, String>(5).map_err(super::policy_sql_error)?,
                            ])
                            .map_err(super::policy_sql_error)?;
                        }
                    }
                    "vault_rule_events" => {
                        let mut src = legacy_conn
                            .prepare(
                                "SELECT sequence,rule_id,event,at,document FROM vault_rule_events",
                            )
                            .map_err(super::policy_sql_error)?;
                        let mut dst = tx
                            .prepare("INSERT OR IGNORE INTO vault_rule_events(sequence,rule_id,event,at,document) VALUES(?1,?2,?3,?4,?5)")
                            .map_err(super::policy_sql_error)?;
                        let mut rows = src.query([]).map_err(super::policy_sql_error)?;
                        while let Some(row) = rows.next().map_err(super::policy_sql_error)? {
                            dst.execute(rusqlite::params![
                                row.get::<_, i64>(0).map_err(super::policy_sql_error)?,
                                row.get::<_, String>(1).map_err(super::policy_sql_error)?,
                                row.get::<_, String>(2).map_err(super::policy_sql_error)?,
                                row.get::<_, String>(3).map_err(super::policy_sql_error)?,
                                row.get::<_, String>(4).map_err(super::policy_sql_error)?,
                            ])
                            .map_err(super::policy_sql_error)?;
                        }
                    }
                    "vault_rule_matches" => {
                        let mut src = legacy_conn
                            .prepare("SELECT rule_id,call_id FROM vault_rule_matches")
                            .map_err(super::policy_sql_error)?;
                        let mut dst = tx
                            .prepare("INSERT OR IGNORE INTO vault_rule_matches(rule_id,call_id) VALUES(?1,?2)")
                            .map_err(super::policy_sql_error)?;
                        let mut rows = src.query([]).map_err(super::policy_sql_error)?;
                        while let Some(row) = rows.next().map_err(super::policy_sql_error)? {
                            dst.execute(rusqlite::params![
                                row.get::<_, String>(0).map_err(super::policy_sql_error)?,
                                row.get::<_, String>(1).map_err(super::policy_sql_error)?,
                            ])
                            .map_err(super::policy_sql_error)?;
                        }
                    }
                    "vault_rule_operations" => {
                        let mut src = legacy_conn
                            .prepare("SELECT operation_id,fingerprint,receipt FROM vault_rule_operations")
                            .map_err(super::policy_sql_error)?;
                        let mut dst = tx
                            .prepare("INSERT OR IGNORE INTO vault_rule_operations(operation_id,fingerprint,receipt) VALUES(?1,?2,?3)")
                            .map_err(super::policy_sql_error)?;
                        let mut rows = src.query([]).map_err(super::policy_sql_error)?;
                        while let Some(row) = rows.next().map_err(super::policy_sql_error)? {
                            dst.execute(rusqlite::params![
                                row.get::<_, String>(0).map_err(super::policy_sql_error)?,
                                row.get::<_, String>(1).map_err(super::policy_sql_error)?,
                                row.get::<_, String>(2).map_err(super::policy_sql_error)?,
                            ])
                            .map_err(super::policy_sql_error)?;
                        }
                    }
                    "vault_approval_intents" => {
                        let mut src = legacy_conn
                            .prepare("SELECT operation_id,approval_id,binding,rule FROM vault_approval_intents")
                            .map_err(super::policy_sql_error)?;
                        let mut dst = tx
                            .prepare("INSERT OR IGNORE INTO vault_approval_intents(operation_id,approval_id,binding,rule) VALUES(?1,?2,?3,?4)")
                            .map_err(super::policy_sql_error)?;
                        let mut rows = src.query([]).map_err(super::policy_sql_error)?;
                        while let Some(row) = rows.next().map_err(super::policy_sql_error)? {
                            dst.execute(rusqlite::params![
                                row.get::<_, String>(0).map_err(super::policy_sql_error)?,
                                row.get::<_, String>(1).map_err(super::policy_sql_error)?,
                                row.get::<_, String>(2).map_err(super::policy_sql_error)?,
                                row.get::<_, String>(3).map_err(super::policy_sql_error)?,
                            ])
                            .map_err(super::policy_sql_error)?;
                        }
                    }
                    _ => return Err(StoreError::PolicyUnavailable),
                }
                let actual = table_count(&tx, name)?;
                if actual < expected {
                    return Err(StoreError::PolicyUnavailable);
                }
                counts.insert(name.to_owned(), serde_json::json!(actual));
            }
        }
    }
    let summary = serde_json::to_string(&counts).map_err(|_| StoreError::PolicyUnavailable)?;
    tx.execute(
        "INSERT OR REPLACE INTO vault_meta(key,value) VALUES(?1,'1'),(?2,?3)",
        rusqlite::params![MIGRATION_KEY, MIGRATION_COUNTS_KEY, summary],
    )
    .map_err(super::policy_sql_error)?;
    tx.commit().map_err(super::policy_sql_error)?;
    if let Ok(mut set) = migrated_identities().lock() {
        if set.len() > 256 {
            set.clear();
        }
        set.insert(identity);
    }
    Ok(())
}

/// Ensures `vault.sqlite` exists, is WAL-initialized (`synchronous=FULL`), and has
/// losslessly migrated any legacy `vault_*` rows from `bot-access.sqlite`.
pub(crate) fn open_vault_write(home: &Path) -> Result<Connection, StoreError> {
    open_vault_writer(home, None, None)
}

pub(super) fn open_guarded_vault_write(
    home: &Path,
    prior: Option<&VaultReadTarget>,
    source: &BotAuthorityBracket,
) -> Result<Connection, StoreError> {
    let expected = match prior {
        Some(VaultReadTarget::Split(db) | VaultReadTarget::Standalone(db)) => Some(db.identity),
        _ => None,
    };
    open_vault_writer(home, expected, Some(source))
}

// None is the explicit migration entry. A guarded write must either find the
// exact original Vault or win exclusive creation after observing its absence.
fn open_vault_writer(
    home: &Path,
    expected: Option<(u64, u64)>,
    source: Option<&BotAuthorityBracket>,
) -> Result<Connection, StoreError> {
    let runtime_dir = home.join("project-runtime");
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    if expected.is_none() {
        builder
            .create(&runtime_dir)
            .map_err(|_| StoreError::PolicyUnavailable)?;
    }
    let runtime_dir = fs::canonicalize(runtime_dir).map_err(|_| StoreError::PolicyUnavailable)?;
    let path = runtime_dir.join(VAULT_DB_NAME);
    let created = if let Some(id) = expected {
        if file_identity(&path) != Some(id) {
            return Err(StoreError::VersionChanged);
        }
        false
    } else {
        let created = crate::platform::create_new_private_file(&path)
            .map_err(|_| StoreError::PolicyUnavailable)?;
        if source.is_some() && !created {
            return Err(StoreError::VersionChanged);
        }
        created
    };
    if !created {
        let meta = fs::symlink_metadata(&path).map_err(|_| StoreError::PolicyUnavailable)?;
        if super::progress::is_symlink_or_reparse(&meta) || !meta.is_file() || meta.len() == 0 {
            return Err(StoreError::PolicyUnavailable);
        }
    }
    let identity = file_identity(&path).ok_or(StoreError::PolicyUnavailable)?;
    let mut conn = Connection::open_with_flags(
        &path,
        OpenFlags::SQLITE_OPEN_READ_WRITE
            | OpenFlags::SQLITE_OPEN_NOFOLLOW
            | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(super::policy_sql_error)?;
    configure_conn(&conn)?;
    let mode: String = conn
        .query_row("PRAGMA journal_mode=WAL", [], |r| r.get(0))
        .map_err(super::policy_sql_error)?;
    if !mode.eq_ignore_ascii_case("wal") {
        return Err(StoreError::PolicyUnavailable);
    }
    conn.pragma_update(None, "synchronous", "FULL")
        .map_err(super::policy_sql_error)?;
    if file_identity(&path) != Some(identity) || expected.is_some_and(|id| id != identity) {
        return Err(StoreError::VersionChanged);
    }
    if expected.is_none() {
        migrate_if_needed(home, &mut conn, identity, source)?;
    }
    Ok(conn)
}

pub(super) const MAX_JOINT_ATTEMPTS: usize = 3;

#[cfg(test)]
thread_local! {
    static H2_BEFORE_T3_HOOK: RefCell<Option<Box<dyn FnMut(usize)>>> =
        const { RefCell::new(None) };
}

#[cfg(test)]
pub(super) struct H2BeforeT3Guard;

#[cfg(test)]
impl Drop for H2BeforeT3Guard {
    fn drop(&mut self) {
        let _ = H2_BEFORE_T3_HOOK.try_with(|cell| {
            *cell.borrow_mut() = None;
        });
    }
}

#[cfg(test)]
pub(super) fn install_h2_before_t3_hook(hook: impl FnMut(usize) + 'static) -> H2BeforeT3Guard {
    H2_BEFORE_T3_HOOK.with(|cell| {
        *cell.borrow_mut() = Some(Box::new(hook));
    });
    H2BeforeT3Guard
}

struct TargetBotState {
    workspace: String,
    profile: super::ProfileSource,
    snapshot: super::PolicyRowSnapshot,
}

struct AuthorityBracketInner {
    progress: super::progress::ProgressWitness,
    home: PathBuf,
    pinned: super::progress::PinnedPolicyHome,
    runtime_dir: PathBuf,
    runtime_dir_id: (u64, u64),
    legacy_db: PinnedRoSqlite,
    dv_1: i64,
    db_epoch_1: Option<String>,
    meta_digest_1: [u8; 32],
    ws_digests_1: BTreeMap<String, [u8; 32]>,
    legacy_vault: LegacyVaultSnapshot,
    target_bot: Option<TargetBotState>,
}

fn any_other_workspace_changed(
    before: &BTreeMap<String, [u8; 32]>,
    after: &BTreeMap<String, [u8; 32]>,
    excluded: Option<&str>,
) -> bool {
    for (ws, digest) in before {
        if excluded == Some(ws.as_str()) {
            continue;
        }
        if after.get(ws) != Some(digest) {
            return true;
        }
    }
    for (ws, digest) in after {
        if excluded == Some(ws.as_str()) {
            continue;
        }
        if before.get(ws) != Some(digest) {
            return true;
        }
    }
    false
}

enum BracketKind {
    Vacuum(Option<super::progress::PinnedPolicyHome>),
    NoBotAuthority {
        pinned: super::progress::PinnedPolicyHome,
        runtime_dir: PathBuf,
        runtime_dir_id: (u64, u64),
    },
    Authority(Box<AuthorityBracketInner>),
}

/// Cross-DB `[t1, t2, t3]` joint observation bracket for `bot-access.sqlite` and
/// `vault.sqlite`. The caller retains its admission across every attempt.
pub(super) struct BotAuthorityBracket {
    home: PathBuf,
    deadline: Instant,
    #[cfg_attr(not(test), allow(dead_code))]
    attempt: usize,
    state: BracketKind,
}

pub(super) enum VaultReadTarget {
    Split(PinnedRoSqlite),
    LegacySingle,
    Standalone(PinnedRoSqlite),
}

pub(super) enum BracketFinish {
    Admitted,
    RetryUnrelatedWrite(Option<String>),
}

impl BotAuthorityBracket {
    pub(super) fn begin(
        home: &Path,
        target_workspace: Option<&str>,
        deadline: Instant,
        attempt: usize,
    ) -> Result<Self, StoreError> {
        if Instant::now() >= deadline {
            return Err(StoreError::LockBusy);
        }
        let Some(pinned) = super::progress::PinnedPolicyHome::resolve(home)? else {
            return Ok(Self {
                home: home.to_owned(),
                deadline,
                attempt,
                state: BracketKind::Vacuum(None),
            });
        };
        let Some((runtime_dir, runtime_dir_id)) =
            pinned.verified_subdir(super::progress::RUNTIME_DIR_NAME)?
        else {
            if super::progress::has_post_migration_witness(&pinned, None)?
                || super::progress::has_unproven_projects_readonly(&pinned)?
            {
                return Err(StoreError::PolicyUnavailable);
            }
            pinned.check_current()?;
            if Instant::now() >= deadline {
                return Err(StoreError::LockBusy);
            }
            return Ok(Self {
                home: home.to_owned(),
                deadline,
                attempt,
                state: BracketKind::Vacuum(Some(pinned)),
            });
        };
        let legacy_file = runtime_dir.join(LEGACY_DB_NAME);
        let Some(legacy_db) = open_ro_sqlite_until(&legacy_file, deadline)? else {
            return Ok(Self {
                home: home.to_owned(),
                deadline,
                attempt,
                state: BracketKind::NoBotAuthority {
                    pinned,
                    runtime_dir,
                    runtime_dir_id,
                },
            });
        };
        if let Some(ws) = target_workspace
            && !crate::valid_id(ws, true)
        {
            return Err(StoreError::InvalidInput);
        }
        let progress = super::progress::ProgressWitness::capture(&pinned)?;
        let (dv_1, db_epoch_1, meta_digest_1, snapshot_opt, ws_digests_1, legacy_vault) =
            with_read_deadline_ref(
                &legacy_db.conn,
                deadline,
                |err| err,
                |conn, hit| {
                    let sql_err = |err| {
                        let mapped = super::policy_read_sql_error(err, hit.load(Ordering::Acquire));
                        legacy_db.invalidate_quick_check_on_db_error(mapped)
                    };
                    let inv = |err| legacy_db.invalidate_quick_check_on_db_error(err);
                    let tx = conn.unchecked_transaction().map_err(sql_err)?;
                    let db_epoch =
                        super::initialize::require_initialized_with_deadline(&tx, Some(hit))
                            .map_err(inv)?;
                    let dv: i64 = tx
                        .query_row("PRAGMA main.data_version", [], |row| row.get(0))
                        .map_err(sql_err)?;
                    let meta_digest =
                        super::access_meta_digest_with_deadline(&tx, Some(hit)).map_err(inv)?;
                    let snapshot = match target_workspace {
                        Some(ws) => {
                            super::current_optional_with_row_meta_with_deadline(&tx, ws, Some(hit))
                                .map_err(inv)?
                        }
                        None => None,
                    };
                    let ws_digests =
                        super::policies_by_workspace_digest_with_deadline(&tx, Some(hit))
                            .map_err(inv)?;
                    let legacy_vault =
                        read_legacy_vault_snapshot_in_tx(&tx, deadline, hit).map_err(inv)?;
                    Ok((
                        dv,
                        db_epoch,
                        meta_digest,
                        snapshot,
                        ws_digests,
                        legacy_vault,
                    ))
                },
            )?;
        // Verify all authority, profile, principal, and physical invariants BEFORE
        // the deadline check so a late clock never overwrites real failure.
        super::progress::verify_progress_for_db(&pinned, db_epoch_1.as_deref())?;
        progress.check(&pinned)?;
        let target_bot = if let Some(ws) = target_workspace {
            let profile = super::PolicyStore::new(home).profile_source_pinned(&pinned, ws)?;
            let snapshot = snapshot_opt.ok_or(StoreError::PolicyUnavailable)?;
            if snapshot.policy.conversation_id != profile.conversation {
                return Err(StoreError::OutOfScope);
            }
            profile.check()?;
            Some(TargetBotState {
                workspace: ws.to_owned(),
                profile,
                snapshot,
            })
        } else {
            None
        };
        legacy_db.check_current()?;
        pinned.check_subdir_identity(super::progress::RUNTIME_DIR_NAME, runtime_dir_id)?;
        pinned.check_current()?;
        if Instant::now() >= deadline {
            return Err(StoreError::LockBusy);
        }
        Ok(Self {
            home: home.to_owned(),
            deadline,
            attempt,
            state: BracketKind::Authority(Box::new(AuthorityBracketInner {
                home: home.to_owned(),
                pinned,
                runtime_dir,
                runtime_dir_id,
                legacy_db,
                progress,
                dv_1,
                db_epoch_1,
                meta_digest_1,
                ws_digests_1,
                legacy_vault,
                target_bot,
            })),
        })
    }

    /// A Vault mutation must stay on its original source. Unlike a fresh
    /// query it cannot retry a changed observation and inherit the old intent.
    pub(super) fn check_write_source(&self) -> Result<(), StoreError> {
        if let BracketKind::Authority(inner) = &self.state {
            inner
                .pinned
                .check_subdir_identity(super::progress::RUNTIME_DIR_NAME, inner.runtime_dir_id)?;
            inner.progress.check(&inner.pinned)?;
            super::progress::verify_progress_for_db(&inner.pinned, inner.db_epoch_1.as_deref())?;
            inner.legacy_db.check_version(self.deadline)?;
            inner.pinned.check_current()?;
        } else if let BracketKind::NoBotAuthority {
            pinned,
            runtime_dir_id,
            ..
        } = &self.state
        {
            pinned.check_subdir_identity(super::progress::RUNTIME_DIR_NAME, *runtime_dir_id)?;
            if super::progress::read_progress_pinned(pinned)?.is_some()
                || !matches!(fs::symlink_metadata(legacy_path(&pinned.physical)), Err(e) if e.kind() == io::ErrorKind::NotFound)
            {
                return Err(StoreError::VersionChanged);
            }
            pinned.check_current()?;
        } else if let BracketKind::Vacuum(previous) = &self.state {
            if let Some(original) = previous {
                original.check_current()?;
            }
            if let Some(home) = super::progress::PinnedPolicyHome::resolve(&self.home)? {
                if super::progress::read_progress_pinned(&home)?.is_some()
                    || !matches!(fs::symlink_metadata(legacy_path(&home.physical)), Err(e) if e.kind() == io::ErrorKind::NotFound)
                    || super::progress::has_unproven_projects_readonly(&home)?
                {
                    return Err(StoreError::VersionChanged);
                }
            }
        }
        if Instant::now() >= self.deadline {
            return Err(StoreError::LockBusy);
        }
        Ok(())
    }

    pub(super) fn bind_subject(
        &self,
        workspace: &str,
    ) -> Result<(super::ProfileSource, peer_protocol::BotAccessPolicy), StoreError> {
        let BracketKind::Authority(inner) = &self.state else {
            let pinned = super::progress::PinnedPolicyHome::resolve_existing(&self.home)?;
            super::PolicyStore::new(&self.home).profile_source_pinned(&pinned, workspace)?;
            return Err(StoreError::PolicyUnavailable);
        };
        let profile =
            super::PolicyStore::new(&self.home).profile_source_pinned(&inner.pinned, workspace)?;
        let policy = self.subject_policy(workspace)?;
        if policy.conversation_id != profile.conversation {
            return Err(StoreError::OutOfScope);
        }
        profile.check()?;
        self.check_write_source()?;
        Ok((profile, policy))
    }

    pub(super) fn subject_policy(
        &self,
        workspace: &str,
    ) -> Result<peer_protocol::BotAccessPolicy, StoreError> {
        let BracketKind::Authority(inner) = &self.state else {
            return Err(StoreError::PolicyUnavailable);
        };
        with_read_deadline_ref(
            &inner.legacy_db.conn,
            self.deadline,
            |e| e,
            |c, hit| super::current_with_deadline(c, workspace, Some(hit)),
        )
    }

    pub(super) fn is_vacuum(&self) -> bool {
        matches!(self.state, BracketKind::Vacuum(_))
    }

    /// Borrow the subject pinned by begin. Only finish can admit the result.
    pub(super) fn target_policy(&self) -> Option<&peer_protocol::BotAccessPolicy> {
        let BracketKind::Authority(inner) = &self.state else {
            return None;
        };
        inner.target_bot.as_ref().map(|bot| &bot.snapshot.policy)
    }

    pub(super) fn has_bot_authority(&self) -> bool {
        matches!(self.state, BracketKind::Authority(_))
    }

    pub(super) fn legacy_db(&self) -> Option<&PinnedRoSqlite> {
        match &self.state {
            BracketKind::Authority(inner) => Some(&inner.legacy_db),
            _ => None,
        }
    }

    pub(super) fn into_legacy_conn(self) -> Option<Connection> {
        match self.state {
            BracketKind::Authority(inner) => Some(inner.legacy_db.conn),
            _ => None,
        }
    }

    pub(super) fn open_vault_read(
        &self,
        home: &Path,
    ) -> Result<Option<VaultReadTarget>, StoreError> {
        if home != self.home {
            return Err(StoreError::PolicyUnavailable);
        }
        if Instant::now() >= self.deadline {
            return Err(StoreError::LockBusy);
        }
        match &self.state {
            BracketKind::Vacuum(_) => Ok(None),
            BracketKind::NoBotAuthority {
                pinned,
                runtime_dir,
                runtime_dir_id,
            } => {
                let progress_present = super::progress::read_progress_pinned(pinned)?.is_some();
                let vault_file = runtime_dir.join(VAULT_DB_NAME);
                let Some(vault_db) = open_ro_sqlite_until(&vault_file, self.deadline)? else {
                    if progress_present
                        || super::progress::has_post_migration_witness(pinned, None)?
                        || super::progress::has_unproven_projects_readonly(pinned)?
                    {
                        return Err(StoreError::PolicyUnavailable);
                    }
                    pinned.check_subdir_identity(
                        super::progress::RUNTIME_DIR_NAME,
                        *runtime_dir_id,
                    )?;
                    pinned.check_current()?;
                    if Instant::now() >= self.deadline {
                        return Err(StoreError::LockBusy);
                    }
                    return Ok(None);
                };
                if progress_present
                    || super::progress::has_non_vault_post_migration_witness_until(
                        pinned,
                        None,
                        self.deadline,
                    )?
                    || super::progress::has_unproven_projects_readonly(pinned)?
                {
                    return Err(StoreError::PolicyUnavailable);
                }
                let class = inspect_vault_db_conn(&vault_db.conn, self.deadline, None)
                    .map_err(|err| vault_db.invalidate_quick_check_on_db_error(err))?;
                match class {
                    VaultContentClass::CleanEmpty
                    | VaultContentClass::ProvablyGlobalOrClassicOnly => {
                        vault_db.check_current()?;
                        pinned.check_subdir_identity(
                            super::progress::RUNTIME_DIR_NAME,
                            *runtime_dir_id,
                        )?;
                        pinned.check_current()?;
                        if Instant::now() >= self.deadline {
                            return Err(StoreError::LockBusy);
                        }
                        Ok(Some(VaultReadTarget::Standalone(vault_db)))
                    }
                    VaultContentClass::Corrupt => {
                        vault_db.invalidate_quick_check_on_db_error(StoreError::PolicyUnavailable);
                        Err(StoreError::PolicyUnavailable)
                    }
                    VaultContentClass::HasBotOrMigratedEvidence
                    | VaultContentClass::AmbiguousScope => Err(StoreError::PolicyUnavailable),
                }
            }
            BracketKind::Authority(inner) => {
                let vault_file = inner.runtime_dir.join(VAULT_DB_NAME);
                if let Some(vault_db) = open_ro_sqlite_until(&vault_file, self.deadline)? {
                    validate_vault_db_for_authority_conn(
                        &vault_db,
                        &inner.legacy_vault,
                        self.deadline,
                    )?;
                    vault_db.check_current()?;
                    if Instant::now() >= self.deadline {
                        return Err(StoreError::LockBusy);
                    }
                    Ok(Some(VaultReadTarget::Split(vault_db)))
                } else if !inner.legacy_vault.counts.is_empty() {
                    Ok(Some(VaultReadTarget::LegacySingle))
                } else {
                    Ok(None)
                }
            }
        }
    }

    pub(super) fn resolve_bot_revision_mid(
        &self,
        workspace: &str,
    ) -> Result<Option<u64>, StoreError> {
        let BracketKind::Authority(inner) = &self.state else {
            return Err(StoreError::PolicyUnavailable);
        };
        if let Some(tb) = &inner.target_bot
            && tb.workspace == workspace
        {
            return Ok(Some(tb.snapshot.policy.revision));
        }
        if !crate::valid_id(workspace, true) {
            return Err(StoreError::InvalidInput);
        }
        let (dv_mid, snap_opt) = with_read_deadline_ref(
            &inner.legacy_db.conn,
            self.deadline,
            |err| err,
            |conn, hit| {
                let sql_err = |err| {
                    let mapped = super::policy_read_sql_error(err, hit.load(Ordering::Acquire));
                    inner.legacy_db.invalidate_quick_check_on_db_error(mapped)
                };
                let inv = |err| inner.legacy_db.invalidate_quick_check_on_db_error(err);
                let tx = conn.unchecked_transaction().map_err(sql_err)?;
                let snap =
                    super::current_optional_with_row_meta_with_deadline(&tx, workspace, Some(hit))
                        .map_err(inv)?;
                let dv: i64 = tx
                    .query_row("PRAGMA main.data_version", [], |row| row.get(0))
                    .map_err(sql_err)?;
                Ok((dv, snap))
            },
        )?;
        let profile =
            super::PolicyStore::new(&inner.home).profile_source_pinned(&inner.pinned, workspace)?;
        let snap = snap_opt.ok_or(StoreError::PolicyUnavailable)?;
        if snap.policy.conversation_id != profile.conversation {
            return Err(StoreError::OutOfScope);
        }
        profile.check()?;
        if dv_mid != inner.dv_1 {
            return Ok(None);
        }
        Ok(Some(snap.policy.revision))
    }

    pub(super) fn resolve_bot_revision_in_legacy_tx(
        &self,
        tx: &Connection,
        workspace: &str,
        hit: &AtomicBool,
    ) -> Result<u64, StoreError> {
        let BracketKind::Authority(inner) = &self.state else {
            return Err(StoreError::PolicyUnavailable);
        };
        if let Some(tb) = &inner.target_bot
            && tb.workspace == workspace
        {
            return Ok(tb.snapshot.policy.revision);
        }
        if !crate::valid_id(workspace, true) {
            return Err(StoreError::InvalidInput);
        }
        let snap = super::current_optional_with_row_meta_with_deadline(tx, workspace, Some(hit))
            .map_err(|err| inner.legacy_db.invalidate_quick_check_on_db_error(err))?
            .ok_or(StoreError::PolicyUnavailable)?;
        let profile =
            super::PolicyStore::new(&inner.home).profile_source_pinned(&inner.pinned, workspace)?;
        if snap.policy.conversation_id != profile.conversation {
            return Err(StoreError::OutOfScope);
        }
        profile.check()?;
        Ok(snap.policy.revision)
    }

    /// Last admissible point (`t3`): verifies `pinned`, `runtime_dir`, physical
    /// identities of both DBs, `verify_progress_for_db`, `profile`, target-Bot
    /// row/rowid/count, and `PRAGMA main.data_version == dv_1` on the SAME
    /// `bot-access.sqlite` connection before admitting any `V(t2)`.
    pub(super) fn finish(
        &self,
        discovered_bot: Option<&str>,
        vault_target: Option<&VaultReadTarget>,
    ) -> Result<BracketFinish, StoreError> {
        #[cfg(test)]
        H2_BEFORE_T3_HOOK.with(|cell| {
            if let Some(hook) = cell.borrow_mut().as_mut() {
                hook(self.attempt);
            }
        });
        match &self.state {
            BracketKind::Vacuum(_) => {
                if Instant::now() >= self.deadline {
                    return Err(StoreError::LockBusy);
                }
                Ok(BracketFinish::Admitted)
            }
            BracketKind::NoBotAuthority {
                pinned,
                runtime_dir,
                runtime_dir_id,
            } => {
                if discovered_bot.is_some() {
                    return Err(StoreError::PolicyUnavailable);
                }
                if let Some(VaultReadTarget::Standalone(vdb)) = vault_target {
                    vdb.check_version(self.deadline)?;
                }
                match fs::symlink_metadata(runtime_dir.join(LEGACY_DB_NAME)) {
                    Err(err) if err.kind() == io::ErrorKind::NotFound => {}
                    _ => return Err(StoreError::VersionChanged),
                }
                pinned.check_subdir_identity(super::progress::RUNTIME_DIR_NAME, *runtime_dir_id)?;
                pinned.check_current()?;
                if Instant::now() >= self.deadline {
                    return Err(StoreError::LockBusy);
                }
                Ok(BracketFinish::Admitted)
            }
            BracketKind::Authority(inner) => {
                inner.pinned.check_current()?;
                inner.pinned.check_subdir_identity(
                    super::progress::RUNTIME_DIR_NAME,
                    inner.runtime_dir_id,
                )?;
                match vault_target {
                    Some(VaultReadTarget::Split(vdb)) => {
                        vdb.check_version(self.deadline)?;
                    }
                    None | Some(VaultReadTarget::LegacySingle) => {
                        match fs::symlink_metadata(inner.runtime_dir.join(VAULT_DB_NAME)) {
                            Err(err) if err.kind() == io::ErrorKind::NotFound => {}
                            _ => return Err(StoreError::VersionChanged),
                        }
                    }
                    Some(VaultReadTarget::Standalone(_)) => {
                        return Err(StoreError::PolicyUnavailable);
                    }
                }
                // Detect `drop_db`, symlink swap, or 0-byte replacement first.
                match fs::symlink_metadata(&inner.legacy_db.path) {
                    Ok(meta)
                        if !super::progress::is_symlink_or_reparse(&meta)
                            && meta.is_file()
                            && meta.len() > 0 => {}
                    _ => return Err(StoreError::PolicyUnavailable),
                }
                // Detect epoch/progress/device divergence (`swap_db_new_epoch` / `mid_generation_swap`).
                super::progress::verify_progress_for_db(
                    &inner.pinned,
                    inner.db_epoch_1.as_deref(),
                )?;
                // Detect same-path replacement or cloned-DB swap (`same_path_stale_handle` / `same_version_different_db`).
                inner.legacy_db.check_current()?;
                if let Some(tb) = &inner.target_bot {
                    if let Some(extra) = discovered_bot
                        && extra != tb.workspace
                    {
                        return Err(StoreError::OutOfScope);
                    }
                    tb.profile.check()?;
                } else if let Some(extra) = discovered_bot
                    && !crate::valid_id(extra, true)
                {
                    return Err(StoreError::InvalidInput);
                }
                let ws_for_check = inner
                    .target_bot
                    .as_ref()
                    .map(|b| b.workspace.as_str())
                    .or(discovered_bot);
                let (dv_2, db_epoch_2, meta_digest_2, snapshot_2, ws_digests_2) =
                    with_read_deadline_ref(
                        &inner.legacy_db.conn,
                        self.deadline,
                        |err| err,
                        |conn, hit| {
                            let sql_err = |err| {
                                let mapped =
                                    super::policy_read_sql_error(err, hit.load(Ordering::Acquire));
                                inner.legacy_db.invalidate_quick_check_on_db_error(mapped)
                            };
                            let inv = |err| inner.legacy_db.invalidate_quick_check_on_db_error(err);
                            let tx = conn.unchecked_transaction().map_err(sql_err)?;
                            let db_epoch = super::initialize::require_initialized_with_deadline(
                                &tx,
                                Some(hit),
                            )
                            .map_err(inv)?;
                            let dv: i64 = tx
                                .query_row("PRAGMA main.data_version", [], |row| row.get(0))
                                .map_err(sql_err)?;
                            let meta_digest =
                                super::access_meta_digest_with_deadline(&tx, Some(hit))
                                    .map_err(inv)?;
                            let snapshot = match ws_for_check {
                                Some(ws) => super::current_optional_with_row_meta_with_deadline(
                                    &tx,
                                    ws,
                                    Some(hit),
                                )
                                .map_err(inv)?,
                                None => None,
                            };
                            let ws_digests =
                                super::policies_by_workspace_digest_with_deadline(&tx, Some(hit))
                                    .map_err(inv)?;
                            Ok((dv, db_epoch, meta_digest, snapshot, ws_digests))
                        },
                    )?;
                if db_epoch_2 != inner.db_epoch_1 || meta_digest_2 != inner.meta_digest_1 {
                    return Err(StoreError::PolicyUnavailable);
                }
                if let Some(tb) = &inner.target_bot {
                    let snap2 = snapshot_2.ok_or(StoreError::PolicyUnavailable)?;
                    if snap2.policy.conversation_id != tb.profile.conversation {
                        return Err(StoreError::OutOfScope);
                    }
                    tb.profile.check()?;
                    if snap2 != tb.snapshot
                        || ws_digests_2.get(&tb.workspace) != inner.ws_digests_1.get(&tb.workspace)
                    {
                        return Err(StoreError::VersionChanged);
                    }
                } else if let Some(extra) = discovered_bot {
                    let profile = super::PolicyStore::new(&inner.home)
                        .profile_source_pinned(&inner.pinned, extra)?;
                    let snap2 = snapshot_2.ok_or(StoreError::PolicyUnavailable)?;
                    if snap2.policy.conversation_id != profile.conversation {
                        return Err(StoreError::OutOfScope);
                    }
                    profile.check()?;
                    if ws_digests_2.get(extra) != inner.ws_digests_1.get(extra) {
                        return Err(StoreError::VersionChanged);
                    }
                }
                inner.legacy_db.check_current()?;
                if let Some(VaultReadTarget::Split(vdb)) = vault_target {
                    vdb.check_version(self.deadline)?;
                }
                inner.pinned.check_subdir_identity(
                    super::progress::RUNTIME_DIR_NAME,
                    inner.runtime_dir_id,
                )?;
                inner.pinned.check_current()?;
                inner.progress.check(&inner.pinned)?;
                // t3 ran inside a read transaction. A commit during the digest
                // walk is visible only after that transaction has ended.
                inner.legacy_db.check_version_since(dv_2, self.deadline)?;
                if dv_2 == inner.dv_1 {
                    if Instant::now() >= self.deadline {
                        return Err(StoreError::LockBusy);
                    }
                    Ok(BracketFinish::Admitted)
                } else if any_other_workspace_changed(
                    &inner.ws_digests_1,
                    &ws_digests_2,
                    ws_for_check,
                ) {
                    if Instant::now() >= self.deadline {
                        return Err(StoreError::LockBusy);
                    }
                    Ok(BracketFinish::RetryUnrelatedWrite(
                        ws_for_check.map(str::to_owned),
                    ))
                } else {
                    // `dv_2 != dv_1` while no other Bot changed: same-Bot ABA
                    // (`DELETE` + `INSERT` reusing rowid) or unexplained policy DB commit.
                    Err(StoreError::VersionChanged)
                }
            }
        }
    }
}

/// Runs idempotent migration only if legacy `bot-access.sqlite` already holds
/// `vault_*` data (used during `PolicyStore::initialize`).
pub(crate) fn migrate_vault_if_legacy_present(home: &Path) -> Result<(), StoreError> {
    if file_identity(&vault_path(home)).is_some() {
        let conn = open_vault_write(home)?;
        super::finish_write(&conn)?;
        return Ok(());
    }
    let Some(legacy_conn) = open_legacy_readonly(&legacy_path(home))? else {
        return Ok(());
    };
    let mut has_any = false;
    for name in VAULT_TABLES {
        if table_exists(&legacy_conn, name)? && table_count(&legacy_conn, name)? > 0 {
            has_any = true;
            break;
        }
    }
    drop(legacy_conn);
    if has_any {
        let conn = open_vault_write(home)?;
        super::finish_write(&conn)?;
    }
    Ok(())
}

#[cfg(test)]
pub(crate) fn reset_migrated_cache_for_test() {
    if let Ok(mut set) = migrated_identities().lock() {
        set.clear();
    }
}

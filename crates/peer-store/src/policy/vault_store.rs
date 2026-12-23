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
use rusqlite::{Connection, OpenFlags, OptionalExtension, TransactionBehavior, config::DbConfig};
use std::{
    collections::HashSet,
    fs,
    path::{Path, PathBuf},
    sync::{Mutex, OnceLock},
    time::Duration,
};

pub(crate) const VAULT_DB_NAME: &str = "vault.sqlite";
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

fn configure_conn(conn: &Connection) -> Result<(), StoreError> {
    conn.set_db_config(DbConfig::SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE, true)
        .map_err(|_| StoreError::PolicyUnavailable)?;
    conn.busy_timeout(Duration::from_secs(3))
        .map_err(|_| StoreError::PolicyUnavailable)?;
    conn.execute_batch(
        "PRAGMA trusted_schema=OFF; PRAGMA cache_size=-4096; PRAGMA temp_store=MEMORY;",
    )
    .map_err(super::policy_sql_error)?;
    Ok(())
}

fn open_legacy_readonly(path: &Path) -> Result<Option<Connection>, StoreError> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_file() => {}
        Ok(_) => return Err(StoreError::PolicyUnavailable),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(StoreError::PolicyUnavailable),
    }
    let resolved = canonical_db_path(path)?;
    let conn = Connection::open_with_flags(
        &resolved,
        OpenFlags::SQLITE_OPEN_READ_ONLY
            | OpenFlags::SQLITE_OPEN_NOFOLLOW
            | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(super::policy_sql_error)?;
    configure_conn(&conn)?;
    Ok(Some(conn))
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

fn ensure_readonly_backup(legacy_db: &Path, runtime_dir: &Path) -> Result<(), StoreError> {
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
        let mut src = open_legacy_readonly(legacy_db)?.ok_or(StoreError::PolicyUnavailable)?;
        let mut dst = Connection::open_with_flags(
            &tmp,
            OpenFlags::SQLITE_OPEN_READ_WRITE
                | OpenFlags::SQLITE_OPEN_NOFOLLOW
                | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )
        .map_err(super::policy_sql_error)?;
        let _ = &mut src;
        {
            let bkp =
                rusqlite::backup::Backup::new(&src, &mut dst).map_err(super::policy_sql_error)?;
            bkp.step(-1).map_err(super::policy_sql_error)?;
        }
        drop(dst);
        drop(src);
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
) -> Result<(), StoreError> {
    if let Ok(set) = migrated_identities().lock()
        && set.contains(&identity)
    {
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
    if let Some(legacy_conn) = open_legacy_readonly(&legacy_db)? {
        legacy_conn
            .execute_batch("BEGIN DEFERRED")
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
            ensure_readonly_backup(&legacy_db, &runtime_dir)?;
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
    let runtime_dir = home.join("project-runtime");
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder
        .create(&runtime_dir)
        .map_err(|_| StoreError::PolicyUnavailable)?;
    let runtime_dir = fs::canonicalize(runtime_dir).map_err(|_| StoreError::PolicyUnavailable)?;
    let path = runtime_dir.join(VAULT_DB_NAME);
    let _created = crate::platform::create_new_private_file(&path)
        .map_err(|_| StoreError::PolicyUnavailable)?;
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
    migrate_if_needed(home, &mut conn, identity)?;
    Ok(conn)
}

/// Opens `vault.sqlite` for read-only access without mutating `bot-access.sqlite`.
///
/// If `vault.sqlite` has not yet been created and legacy `bot-access.sqlite`
/// contains non-empty `vault_*` rows, attempts one-time lossless migration into
/// `vault.sqlite` (falling back to read-only legacy read if the directory is
/// read-only). Returns `Ok(None)` when no Vault database or legacy rows exist.
pub(crate) fn open_vault_read(home: &Path) -> Result<Option<Connection>, StoreError> {
    let raw_path = vault_path(home);
    if let Some(identity) = file_identity(&raw_path) {
        let path = canonical_db_path(&raw_path)?;
        let already = migrated_identities()
            .lock()
            .ok()
            .is_some_and(|set| set.contains(&identity));
        let conn = Connection::open_with_flags(
            &path,
            OpenFlags::SQLITE_OPEN_READ_ONLY
                | OpenFlags::SQLITE_OPEN_NOFOLLOW
                | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )
        .map_err(super::policy_sql_error)?;
        configure_conn(&conn)?;
        if already || is_migrated(&conn)? {
            if !already && let Ok(mut set) = migrated_identities().lock() {
                if set.len() > 256 {
                    set.clear();
                }
                set.insert(identity);
            }
            return Ok(Some(conn));
        }
        drop(conn);
        let _ = open_vault_write(home)?;
        let conn = Connection::open_with_flags(
            &path,
            OpenFlags::SQLITE_OPEN_READ_ONLY
                | OpenFlags::SQLITE_OPEN_NOFOLLOW
                | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )
        .map_err(super::policy_sql_error)?;
        configure_conn(&conn)?;
        return Ok(Some(conn));
    }

    let legacy_db = legacy_path(home);
    let Some(legacy_conn) = open_legacy_readonly(&legacy_db)? else {
        return Ok(None);
    };
    let mut has_any = false;
    for name in VAULT_TABLES {
        if table_exists(&legacy_conn, name)? && table_count(&legacy_conn, name)? > 0 {
            has_any = true;
            break;
        }
    }
    if !has_any {
        return Ok(None);
    }
    drop(legacy_conn);
    // Attempt idempotent migration on first open; if the filesystem forbids
    // creating vault.sqlite, preserve availability via read-only legacy snapshot.
    if open_vault_write(home).is_ok() {
        let path = canonical_db_path(&raw_path)?;
        let conn = Connection::open_with_flags(
            &path,
            OpenFlags::SQLITE_OPEN_READ_ONLY
                | OpenFlags::SQLITE_OPEN_NOFOLLOW
                | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )
        .map_err(super::policy_sql_error)?;
        configure_conn(&conn)?;
        return Ok(Some(conn));
    }
    open_legacy_readonly(&legacy_db)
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

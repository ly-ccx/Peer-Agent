use super::{PolicyStore, append_policy, current_optional, finish_policy_write};
use super::{policy_read_sql_error, progress, progress::AUTHORITY_EPOCH_META_KEY};
use crate::{StoreError, valid_id};
use peer_protocol::{BotAccessPolicy, LocalAccessLevel};
use rusqlite::{OptionalExtension, TransactionBehavior};
use std::{
    fs,
    sync::atomic::{AtomicBool, Ordering},
};

#[derive(Debug)]
pub struct PolicyInitialization {
    pub created_authority: bool,
    pub migrated_profiles: usize,
    pub skipped_profiles: Vec<String>,
}
fn check_cancel(cancelled: Option<&AtomicBool>) -> Result<(), StoreError> {
    if cancelled.is_some_and(|c| c.load(Ordering::Acquire)) {
        Err(StoreError::Cancelled)
    } else {
        Ok(())
    }
}
fn validate_columns(
    connection: &rusqlite::Connection,
    sql: &str,
    expected: &[(&str, &str, i64, i64)],
    deadline_hit: Option<&AtomicBool>,
) -> Result<(), StoreError> {
    let map_err = |err| {
        policy_read_sql_error(
            err,
            deadline_hit.is_some_and(|flag| flag.load(Ordering::Acquire)),
        )
    };
    let mut statement = connection.prepare(sql).map_err(map_err)?;
    let mut rows = statement.query([]).map_err(map_err)?;
    let mut count = 0;
    while let Some(row) = rows.next().map_err(map_err)? {
        let Some((name, kind, not_null, primary_key)) = expected.get(count) else {
            return Err(StoreError::PolicyUnavailable);
        };
        if row.get::<_, String>(1).map_err(map_err)? != *name
            || !row
                .get::<_, String>(2)
                .map_err(map_err)?
                .eq_ignore_ascii_case(kind)
            || row.get::<_, i64>(3).map_err(map_err)? != *not_null
            || row.get::<_, i64>(5).map_err(map_err)? != *primary_key
        {
            return Err(StoreError::PolicyUnavailable);
        }
        count += 1;
    }
    if count != expected.len() {
        return Err(StoreError::PolicyUnavailable);
    }
    Ok(())
}

/// Inspects `bot-access.sqlite` schema and returns
/// `(user_version, access_meta['migrated'], access_meta['authority_epoch'])`.
pub(super) fn inspect_schema(
    connection: &rusqlite::Connection,
) -> Result<(i64, Option<String>, Option<String>), StoreError> {
    inspect_schema_with_deadline(connection, None)
}

pub(super) fn inspect_schema_with_deadline(
    connection: &rusqlite::Connection,
    deadline_hit: Option<&AtomicBool>,
) -> Result<(i64, Option<String>, Option<String>), StoreError> {
    let map_err = |err| {
        policy_read_sql_error(
            err,
            deadline_hit.is_some_and(|flag| flag.load(Ordering::Acquire)),
        )
    };
    let version: i64 = connection
        .query_row("PRAGMA user_version", [], |r| r.get(0))
        .map_err(map_err)?;
    if !matches!(version, 0 | 1) {
        return Err(StoreError::PolicyUnavailable);
    }
    let unexpected: i64 = connection
        .query_row(
            "SELECT count(*) FROM sqlite_schema WHERE name NOT LIKE 'sqlite_%' AND ((type='table' AND name NOT IN ('access_policy','access_meta','vault_rules','vault_rule_events','vault_rule_matches','vault_rule_operations','vault_approval_intents')) OR type IN ('view','trigger'))",
            [],
            |r| r.get(0),
        )
        .map_err(map_err)?;
    if unexpected != 0 {
        return Err(StoreError::PolicyUnavailable);
    }
    let policy_exists: bool = connection
        .query_row(
            "SELECT count(*)!=0 FROM sqlite_schema WHERE name='access_policy' AND type='table'",
            [],
            |r| r.get(0),
        )
        .map_err(map_err)?;
    if policy_exists {
        validate_columns(
            connection,
            "PRAGMA table_info(access_policy)",
            &[
                ("workspaceId", "TEXT", 1, 1),
                ("conversationId", "TEXT", 1, 0),
                ("revision", "INTEGER", 1, 2),
                ("accessLevel", "TEXT", 1, 0),
                ("updatedAt", "TEXT", 1, 0),
                ("source", "TEXT", 1, 0),
            ],
            deadline_hit,
        )?;
    }
    // Reject an unknown migration marker before changing a valid file's mode.
    let meta_exists: bool = connection
        .query_row(
            "SELECT count(*)!=0 FROM sqlite_schema WHERE name='access_meta' AND type='table'",
            [],
            |r| r.get(0),
        )
        .map_err(map_err)?;
    let (marker, epoch) = if meta_exists {
        validate_columns(
            connection,
            "PRAGMA table_info(access_meta)",
            &[("key", "TEXT", 0, 1), ("value", "TEXT", 1, 0)],
            deadline_hit,
        )?;
        let marker: Option<String> = connection
            .query_row(
                "SELECT value FROM access_meta WHERE key='migrated'",
                [],
                |r| r.get(0),
            )
            .optional()
            .map_err(map_err)?;
        let epoch: Option<String> = connection
            .query_row(
                "SELECT value FROM access_meta WHERE key=?1",
                [AUTHORITY_EPOCH_META_KEY],
                |r| r.get(0),
            )
            .optional()
            .map_err(map_err)?;
        (marker, epoch)
    } else {
        (None, None)
    };
    if marker.as_deref().is_some_and(|m| m != "1") {
        return Err(StoreError::PolicyUnavailable);
    }
    if epoch
        .as_deref()
        .is_some_and(|e| !progress::is_uuid_v4_canonical(e))
    {
        return Err(StoreError::PolicyUnavailable);
    }
    Ok((version, marker, epoch))
}

pub(super) fn require_initialized(
    connection: &rusqlite::Connection,
) -> Result<Option<String>, StoreError> {
    require_initialized_with_deadline(connection, None)
}

pub(super) fn require_initialized_with_deadline(
    connection: &rusqlite::Connection,
    deadline_hit: Option<&AtomicBool>,
) -> Result<Option<String>, StoreError> {
    let (version, marker, epoch) = inspect_schema_with_deadline(connection, deadline_hit)?;
    if version != 1 || marker.as_deref() != Some("1") {
        return Err(StoreError::PolicyUnavailable);
    }
    Ok(epoch)
}

impl PolicyStore {
    /// Explicit Host startup migration, never a side effect of read_existing.
    /// The legacy level comes from the existing host settings, not model input.
    pub fn initialize(
        &self,
        legacy_level: LocalAccessLevel,
        updated_at: &str,
        cancelled: Option<&AtomicBool>,
    ) -> Result<PolicyInitialization, StoreError> {
        check_cancel(cancelled)?;
        if updated_at.is_empty() || updated_at.len() > 1024 {
            return Err(StoreError::InvalidInput);
        }
        let directory = self.home.join("project-runtime");
        let mut builder = fs::DirBuilder::new();
        builder.recursive(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        builder
            .create(&directory)
            .map_err(|_| StoreError::PolicyUnavailable)?;
        let directory = fs::canonicalize(directory).map_err(|_| StoreError::PolicyUnavailable)?;
        let path = directory.join("bot-access.sqlite");
        let created_authority = crate::platform::create_new_private_file(&path)
            .map_err(|_| StoreError::PolicyUnavailable)?;
        let source = self.policy_file()?;
        let preflight = source
            .file
            .open_policy_read(std::time::Duration::from_secs(3))
            .map_err(super::sqlite_error)?;
        preflight
            .execute_batch("BEGIN DEFERRED")
            .map_err(|_| StoreError::PolicyUnavailable)?;
        let (version, marker, _) = inspect_schema(&preflight)?;
        if version == 1 && marker.as_deref() == Some("1") {
            source.check_current()?;
            let _ = super::vault_store::migrate_vault_if_legacy_present(&self.home);
            return Ok(PolicyInitialization {
                created_authority,
                migrated_profiles: 0,
                skipped_profiles: Vec::new(),
            });
        }
        drop(preflight);
        let mut connection = source
            .file
            .open(true, std::time::Duration::from_secs(3))
            .map_err(super::sqlite_error)?;
        inspect_schema(&connection)?;
        connection
            .pragma_update(None, "journal_mode", "WAL")
            .map_err(|_| StoreError::PolicyUnavailable)?;
        let mode: String = connection
            .query_row("PRAGMA journal_mode", [], |r| r.get(0))
            .map_err(|_| StoreError::PolicyUnavailable)?;
        if mode != "wal" {
            return Err(StoreError::PolicyUnavailable);
        }
        connection
            .pragma_update(None, "synchronous", "FULL")
            .map_err(|_| StoreError::PolicyUnavailable)?;
        check_cancel(cancelled)?;
        let transaction = connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|_| StoreError::PolicyUnavailable)?;
        inspect_schema(&transaction)?;
        transaction.execute_batch("CREATE TABLE IF NOT EXISTS access_policy(workspaceId TEXT NOT NULL,conversationId TEXT NOT NULL,revision INTEGER NOT NULL,accessLevel TEXT NOT NULL,updatedAt TEXT NOT NULL,source TEXT NOT NULL,PRIMARY KEY(workspaceId,revision));CREATE TABLE IF NOT EXISTS access_meta(key TEXT PRIMARY KEY,value TEXT NOT NULL);PRAGMA user_version=1;").map_err(|_|StoreError::PolicyUnavailable)?;
        let marker: Option<String> = transaction
            .query_row(
                "SELECT value FROM access_meta WHERE key='migrated'",
                [],
                |r| r.get(0),
            )
            .optional()
            .map_err(|_| StoreError::PolicyUnavailable)?;
        let mut result = PolicyInitialization {
            created_authority,
            migrated_profiles: 0,
            skipped_profiles: Vec::new(),
        };
        if marker.is_none() {
            // Imported data must not inherit a different device's global Full.
            let imported = match fs::symlink_metadata(directory.join("bot-access-imported.json")) {
                Ok(_) => true,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => false,
                _ => return Err(StoreError::PolicyUnavailable),
            };
            let level = if imported {
                LocalAccessLevel::AskBeforeLocal
            } else {
                legacy_level
            };
            let entries = match fs::read_dir(self.home.join("projects")) {
                Ok(entries) => Some(entries),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
                _ => return Err(StoreError::PolicyUnavailable),
            };
            let mut scanned = 0usize;
            if let Some(entries) = entries {
                for entry in entries {
                    check_cancel(cancelled)?;
                    scanned += 1;
                    if scanned > 4096 {
                        return Err(StoreError::PolicyLimit);
                    }
                    let entry = entry.map_err(|_| StoreError::PolicyUnavailable)?;
                    if !entry
                        .file_type()
                        .map_err(|_| StoreError::PolicyUnavailable)?
                        .is_dir()
                    {
                        continue;
                    }
                    let Some(id) = entry
                        .file_name()
                        .to_str()
                        .map(str::to_owned)
                        .filter(|id| valid_id(id, true))
                    else {
                        continue;
                    };
                    let conversation = match self.profile(&id) {
                        Ok(id) => id,
                        Err(_) => {
                            result.skipped_profiles.push(id);
                            continue;
                        }
                    };
                    let inserted=transaction.execute("INSERT OR IGNORE INTO access_policy VALUES(?1,?2,1,?3,?4,'legacy_migration')",rusqlite::params![id,conversation,level.as_str(),updated_at]).map_err(|_|StoreError::PolicyUnavailable)?;
                    result.migrated_profiles += inserted;
                }
            }
            transaction
                .execute("INSERT INTO access_meta VALUES('migrated','1')", [])
                .map_err(|_| StoreError::PolicyUnavailable)?;
        } else if marker.as_deref() != Some("1") {
            return Err(StoreError::PolicyUnavailable);
        }
        check_cancel(cancelled)?;
        source.check_current()?;
        transaction
            .commit()
            .map_err(|_| StoreError::PolicyUnavailable)?;
        finish_policy_write(&connection);
        source.check_current()?;
        let _ = super::vault_store::migrate_vault_if_legacy_present(&self.home);
        Ok(result)
    }

    /// Registers an existing active Bot only after the one-time migration has
    /// completed. A new Bot starts Ask even if the old global setting was Full.
    pub fn read_or_register(
        &self,
        workspace_id: &str,
        updated_at: &str,
    ) -> Result<BotAccessPolicy, StoreError> {
        if updated_at.is_empty() || updated_at.len() > 1024 {
            return Err(StoreError::InvalidInput);
        }
        let pinned = progress::PinnedPolicyHome::resolve_existing(&self.home)?;
        let profile = self.profile_source_pinned(&pinned, workspace_id)?;
        let conversation = &profile.conversation;
        let source = self.policy_file()?;
        let mut connection = self.connect_writer(&source)?;
        source.check_current()?;
        let transaction = connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|_| StoreError::PolicyUnavailable)?;
        require_initialized(&transaction)?;
        let policy = match current_optional(&transaction, workspace_id)? {
            Some(existing) => existing,
            None => {
                if &self.profile(workspace_id)? != conversation {
                    return Err(StoreError::OutOfScope);
                }
                append_policy(
                    &transaction,
                    BotAccessPolicy {
                        workspace_id: workspace_id.to_owned(),
                        conversation_id: conversation.clone(),
                        revision: 1,
                        access_level: LocalAccessLevel::AskBeforeLocal,
                        updated_at: updated_at.to_owned(),
                        source: "new_bot".to_owned(),
                    },
                )?
            }
        };
        if &policy.conversation_id != conversation || &self.profile(workspace_id)? != conversation {
            return Err(StoreError::OutOfScope);
        }
        profile.check()?;
        source.check_current()?;
        transaction
            .commit()
            .map_err(|_| StoreError::PolicyUnavailable)?;
        finish_policy_write(&connection);
        source.check_current()?;
        profile.check()?;
        Ok(policy)
    }
}

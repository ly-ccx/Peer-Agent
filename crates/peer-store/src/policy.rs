use crate::{
    StoreError, files,
    sqlite_file::{SqliteFile, database_identity},
    valid_id,
};
use peer_protocol::{BotAccessPolicy, JsonLimits, LocalAccessLevel, decode_unique_json};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior};
use sha2::{Digest, Sha256};
use std::{
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};

mod initialize;
pub(crate) mod progress;
mod reader;
#[cfg(test)]
mod receipt_tests;
pub mod vault_rules;
pub(crate) mod vault_store;
pub use initialize::PolicyInitialization;
const MAX_SAFE_INTEGER: u64 = 9_007_199_254_740_991;

struct ProfileSource {
    pinned: progress::PinnedPolicyHome,
    workspace_id: String,
    projects_dir_id: (u64, u64),
    ws_dir_id: (u64, u64),
    path: PathBuf,
    identity: files::FileIdentity,
    conversation: String,
    registration_id: Option<String>,
    is_global: bool,
    bytes: Vec<u8>,
}
impl ProfileSource {
    fn check(&self) -> Result<(), StoreError> {
        self.pinned.check_current()?;
        self.pinned.check_project_dir_identity(
            &self.workspace_id,
            self.projects_dir_id,
            self.ws_dir_id,
        )?;
        if files::raw_identity(&self.path)?.as_ref() != Some(&self.identity) {
            return Err(StoreError::VersionChanged);
        }
        if (!cfg!(unix)
            || (self.identity.modified_ns % 1_000_000_000 == 0
                && self.identity.changed_ns % 1_000_000_000 == 0))
            && files::read(&self.path, 1_048_576)?.as_ref() != Some(&self.bytes)
        {
            return Err(StoreError::VersionChanged);
        }
        Ok(())
    }
}

fn sqlite_error(err: crate::sqlite_file::SqliteFileError) -> StoreError {
    use crate::sqlite_file::SqliteFileError::*;
    match err {
        Busy => StoreError::LockBusy,
        Changed => StoreError::VersionChanged,
        Unavailable => StoreError::PolicyUnavailable,
    }
}

pub fn shrink_policy_reader_memory() {
    reader::shrink();
}

// Pin both the canonical physical home, the verified non-symlink project-runtime
// directory, and the database file identity before committing or disclosing a row.
pub(super) struct PolicyTarget {
    progress: progress::ProgressWitness,
    pinned: progress::PinnedPolicyHome,
    runtime_dir_id: (u64, u64),
    file: SqliteFile,
    path: PathBuf,
    id: (u64, u64),
}
impl PolicyTarget {
    fn check_current(&self) -> Result<(), StoreError> {
        self.pinned.check_current()?;
        self.pinned
            .check_subdir_identity(progress::RUNTIME_DIR_NAME, self.runtime_dir_id)?;
        self.progress.check(&self.pinned)?;
        self.file.check_current().map_err(sqlite_error)?;
        if database_identity(&self.path) != Some(self.id) {
            return Err(StoreError::VersionChanged);
        }
        Ok(())
    }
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
        let pinned = progress::PinnedPolicyHome::resolve_existing(&self.home)?;
        let profile_src = self.profile_source_pinned(&pinned, workspace)?;
        let conversation = profile_src.conversation.clone();
        let path = profile_src.path.clone();
        let before = files::identity(&path)?.ok_or(StoreError::NotFound)?;
        let bytes = files::read(&path, 1_048_576)?.ok_or(StoreError::NotFound)?;
        let profile = decode_unique_json(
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
            || profile_src.check().is_err()
            || self.profile_pinned(&pinned, workspace)? != conversation
        {
            return Err(StoreError::VersionChanged);
        }
        Ok((policy, files::fingerprint(&[Some(before)])))
    }

    fn profile(&self, workspace_id: &str) -> Result<String, StoreError> {
        let pinned = progress::PinnedPolicyHome::resolve_existing(&self.home)?;
        let conv = self.profile_pinned(&pinned, workspace_id)?;
        pinned.check_current()?;
        Ok(conv)
    }

    fn profile_pinned(
        &self,
        pinned: &progress::PinnedPolicyHome,
        workspace_id: &str,
    ) -> Result<String, StoreError> {
        Ok(self
            .profile_source_pinned(pinned, workspace_id)?
            .conversation)
    }

    fn profile_source_pinned(
        &self,
        pinned: &progress::PinnedPolicyHome,
        workspace_id: &str,
    ) -> Result<ProfileSource, StoreError> {
        self.profile_document_pinned(pinned, workspace_id, None)
    }

    fn profile_document_pinned(
        &self,
        pinned: &progress::PinnedPolicyHome,
        workspace_id: &str,
        prior: Option<&ProfileSource>,
    ) -> Result<ProfileSource, StoreError> {
        if !valid_id(workspace_id, true) {
            return Err(StoreError::InvalidInput);
        }
        let Some((ws_dir, projects_dir_id, ws_dir_id)) =
            pinned.verified_project_dir(workspace_id)?
        else {
            return Err(StoreError::NotFound);
        };
        let path = ws_dir.join("profile.json");
        use std::io::Read;
        let (file, identity) = files::open(&path, 1_048_576)?.ok_or(StoreError::NotFound)?;
        let mut bytes = Vec::with_capacity(identity.size as usize);
        file.take(1_048_577)
            .read_to_end(&mut bytes)
            .map_err(|_| StoreError::ReadFailed)?;
        if bytes.len() as u64 != identity.size
            || files::raw_identity(&path)?.as_ref() != Some(&identity)
        {
            return Err(StoreError::VersionChanged);
        }
        // The full bytes, physical directory/file identity, and path must match.
        // This skips parsing only, never opening the file or reading the policy row.
        if let Some(old) = prior
            && old.pinned == *pinned
            && old.projects_dir_id == projects_dir_id
            && old.ws_dir_id == ws_dir_id
            && old.identity == identity
            && old.path == path
            && old.bytes == bytes
        {
            return Ok(ProfileSource {
                pinned: pinned.clone(),
                workspace_id: workspace_id.to_owned(),
                projects_dir_id,
                ws_dir_id,
                path,
                identity,
                bytes,
                conversation: old.conversation.clone(),
                registration_id: old.registration_id.clone(),
                is_global: old.is_global,
            });
        }
        let profile = decode_unique_json(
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
        let is_global = profile["kind"].as_str() == Some("global");
        let conversation = profile["agentConversationId"]
            .as_str()
            .filter(|id| valid_id(id, false))
            .map(str::to_owned)
            .ok_or(StoreError::NotFound)?;
        Ok(ProfileSource {
            pinned: pinned.clone(),
            workspace_id: workspace_id.to_owned(),
            projects_dir_id,
            ws_dir_id,
            path,
            identity,
            conversation,
            registration_id: profile["registrationId"].as_str().map(str::to_owned),
            is_global,
            bytes,
        })
    }

    fn policy_file_pinned(
        &self,
        pinned: &progress::PinnedPolicyHome,
    ) -> Result<PolicyTarget, StoreError> {
        let Some((runtime_dir, runtime_dir_id)) =
            pinned.verified_subdir(progress::RUNTIME_DIR_NAME)?
        else {
            return Err(StoreError::PolicyUnavailable);
        };
        let path = runtime_dir.join(progress::POLICY_DB_NAME);
        let id = database_identity(&path).ok_or(StoreError::PolicyUnavailable)?;
        let file = SqliteFile::existing(&path).map_err(sqlite_error)?;
        let target = PolicyTarget {
            progress: progress::ProgressWitness::capture(pinned)?,
            pinned: pinned.clone(),
            runtime_dir_id,
            file,
            path,
            id,
        };
        target.check_current()?;
        Ok(target)
    }

    fn policy_file(&self) -> Result<PolicyTarget, StoreError> {
        let pinned = progress::PinnedPolicyHome::resolve_existing(&self.home)?;
        self.policy_file_pinned(&pinned)
    }

    pub(super) fn connect_writer(&self, target: &PolicyTarget) -> Result<Connection, StoreError> {
        // Both opens must be admitted against the original physical file and pinned home.
        target.check_current()?;
        let preflight = target
            .file
            .open_policy_read(Duration::from_secs(3))
            .map_err(sqlite_error)?;
        preflight
            .execute_batch("BEGIN DEFERRED")
            .map_err(policy_sql_error)?;
        let pre_epoch = initialize::require_initialized(&preflight)?;
        progress::verify_progress_for_db(&target.pinned, pre_epoch.as_deref())?;
        drop(preflight);
        let connection = target
            .file
            .open(true, Duration::from_secs(3))
            .map_err(sqlite_error)?;
        let epoch = initialize::require_initialized(&connection)?;
        progress::verify_progress_for_db(&target.pinned, epoch.as_deref())?;
        #[cfg(test)]
        if receipt_tests::ABORT_COMMIT.replace(false) {
            connection.commit_hook(Some(|| true));
        }
        Ok(connection)
    }

    /// A current, non-creating observation, never an execution grant.
    pub fn read_existing(&self, workspace_id: &str) -> Result<BotAccessPolicy, StoreError> {
        self.observe(workspace_id)
    }

    /// Use the regular pinned profile and policy reader. Capture only at
    /// dispatch. Validation checks the pinned row AND the current owner.
    pub fn capture_task_policy(
        &self,
        workspace: &str,
    ) -> Result<peer_protocol::TaskPolicyRevision, StoreError> {
        self.observe_task(workspace, None)
    }

    pub fn validate_task_policy(
        &self,
        expected: &peer_protocol::TaskPolicyRevision,
    ) -> Result<(), StoreError> {
        let checked = self.observe_task(&expected.policy.workspace_id, Some(expected.clone()))?;
        if &checked != expected {
            return Err(StoreError::OutOfScope);
        }
        Ok(())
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
        let pinned = progress::PinnedPolicyHome::resolve_existing(&self.home)?;
        let profile = self.profile_source_pinned(&pinned, workspace_id)?;
        let conversation = &profile.conversation;
        let source = self.policy_file_pinned(&pinned)?;
        let mut connection = self.connect_writer(&source)?;
        source.check_current()?;
        let transaction = connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(policy_sql_error)?;
        let db_epoch = initialize::require_initialized(&transaction)?;
        progress::verify_progress_for_db(&pinned, db_epoch.as_deref())?;
        let before = current(&transaction, workspace_id)?;
        if &before.conversation_id != conversation
            || &self.profile_pinned(&pinned, workspace_id)? != conversation
        {
            return Err(StoreError::OutOfScope.into());
        }
        if before.revision != expected_revision {
            #[cfg(test)]
            if let Some(hook) = ON_CONFLICT_RECHECK.take() {
                hook();
            }
            profile.check()?;
            source.check_current()?;
            progress::verify_progress_for_db(&pinned, db_epoch.as_deref())?;
            pinned.check_current()?;
            return Err(PolicyUpdateError::Conflict(before));
        }
        let changed = before.access_level != level;
        let receipt = if changed {
            append_policy(
                &transaction,
                BotAccessPolicy {
                    workspace_id: workspace_id.to_owned(),
                    conversation_id: conversation.clone(),
                    revision: before.revision + 1,
                    access_level: level,
                    updated_at: updated_at.to_owned(),
                    source: "local_ui".to_owned(),
                },
            )?
        } else {
            before
        };
        profile.check()?;
        source.check_current()?;
        progress::verify_progress_for_db(&pinned, db_epoch.as_deref())?;
        pinned.check_current()?;
        transaction.commit().map_err(policy_sql_error)?;
        finish_policy_write(&connection);
        if changed {
            crate::authority_events::policy_committed(&self.home, workspace_id);
        }
        // Recheck delivery identity, never substitute a later writer's head.
        source.check_current()?;
        profile.check()?;
        pinned.check_current()?;
        Ok(receipt)
    }
}

/// Return only the row actually stored by this transaction. A mismatch must
/// abort before commit, including a zero-row insert or a different head.
fn append_policy(
    transaction: &rusqlite::Transaction<'_>,
    expected: BotAccessPolicy,
) -> Result<BotAccessPolicy, StoreError> {
    let changed = transaction.execute(
        "INSERT INTO main.access_policy(workspaceId,conversationId,revision,accessLevel,updatedAt,source) VALUES(?1,?2,?3,?4,?5,?6)",
        rusqlite::params![expected.workspace_id,expected.conversation_id,expected.revision,expected.access_level.as_str(),expected.updated_at,expected.source],
    ).map_err(|_| StoreError::PolicyUnavailable)?;
    if changed != 1 {
        return Err(StoreError::PolicyUnavailable);
    }
    let actual = current(transaction, &expected.workspace_id)?;
    if actual != expected {
        return Err(StoreError::PolicyUnavailable);
    }
    Ok(actual)
}

/// Only after a confirmed commit. Restoring checkpoint-on-close is connection
/// housekeeping. Its failure cannot undo the commit or suppress invalidation.
fn restore_checkpoint(connection: &Connection) -> rusqlite::Result<bool> {
    connection.set_db_config(
        rusqlite::config::DbConfig::SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE,
        false,
    )
}

// Vault has separate receipt semantics. Preserve its existing error channel.
fn finish_write(connection: &Connection) -> Result<(), StoreError> {
    #[cfg(test)]
    if receipt_tests::FAIL_VAULT_CLOSE.replace(false) {
        return Err(StoreError::PolicyUnavailable);
    }
    restore_checkpoint(connection).map_err(|_| StoreError::PolicyUnavailable)?;
    Ok(())
}

fn finish_policy_write(connection: &Connection) {
    #[cfg(test)]
    if let Some(action) = receipt_tests::AFTER_COMMIT.take() {
        action();
    }
    #[cfg(test)]
    let result = if receipt_tests::FAIL_CLOSE.replace(false) {
        Err(rusqlite::Error::SqliteFailure(
            rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_ERROR),
            None,
        ))
    } else {
        restore_checkpoint(connection)
    };
    #[cfg(not(test))]
    let result = restore_checkpoint(connection);
    if let Err(error) = result {
        use std::io::Write;
        let _ = writeln!(
            std::io::stderr(),
            "policy: committed, checkpoint-on-close configuration failed ({:?})",
            error.sqlite_error_code()
        );
    }
}

pub(super) fn policy_sql_error(err: rusqlite::Error) -> StoreError {
    policy_read_sql_error(err, false)
}

/// Maps SQLite errors distinguishing busy/locked, proven deadline-triggered
/// `OperationInterrupted` (ONLY when `deadline_hit == true`), and true
/// corruption/unavailability. Unproven interrupts stay `PolicyUnavailable`.
pub(super) fn policy_read_sql_error(err: rusqlite::Error, deadline_hit: bool) -> StoreError {
    match err.sqlite_error_code() {
        Some(rusqlite::ErrorCode::DatabaseBusy | rusqlite::ErrorCode::DatabaseLocked) => {
            StoreError::LockBusy
        }
        Some(rusqlite::ErrorCode::OperationInterrupted) if deadline_hit => StoreError::LockBusy,
        _ => StoreError::PolicyUnavailable,
    }
}

fn current(connection: &Connection, workspace_id: &str) -> Result<BotAccessPolicy, StoreError> {
    current_with_deadline(connection, workspace_id, None)
}
fn current_with_deadline(
    connection: &Connection,
    workspace_id: &str,
    deadline_hit: Option<&AtomicBool>,
) -> Result<BotAccessPolicy, StoreError> {
    current_optional_with_deadline(connection, workspace_id, deadline_hit)?
        .ok_or(StoreError::PolicyUnavailable)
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
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct PolicyRowSnapshot {
    pub(super) policy: BotAccessPolicy,
    pub(super) rowid: i64,
    pub(super) workspace_row_count: i64,
}

fn current_optional(
    connection: &Connection,
    workspace_id: &str,
) -> Result<Option<BotAccessPolicy>, StoreError> {
    current_optional_with_deadline(connection, workspace_id, None)
}
fn current_optional_with_deadline(
    connection: &Connection,
    workspace_id: &str,
    deadline_hit: Option<&AtomicBool>,
) -> Result<Option<BotAccessPolicy>, StoreError> {
    let map_err = |err| {
        policy_read_sql_error(
            err,
            deadline_hit.is_some_and(|flag| flag.load(Ordering::Acquire)),
        )
    };
    let row: Option<(String, String, i64, String, String, String)> = connection
        .prepare_cached(
            "SELECT workspaceId,conversationId,revision,accessLevel,updatedAt,source FROM main.access_policy WHERE workspaceId=?1 ORDER BY revision DESC LIMIT 1",
        )
        .map_err(map_err)?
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
        .map_err(map_err)?;
    row.map(|row| decode_policy_row(workspace_id, row))
        .transpose()
}

pub(super) fn current_optional_with_row_meta_with_deadline(
    connection: &Connection,
    workspace_id: &str,
    deadline_hit: Option<&AtomicBool>,
) -> Result<Option<PolicyRowSnapshot>, StoreError> {
    let map_err = |err| {
        policy_read_sql_error(
            err,
            deadline_hit.is_some_and(|flag| flag.load(Ordering::Acquire)),
        )
    };
    let row: Option<(String, String, i64, String, String, String, i64)> = connection
        .prepare_cached(
            "SELECT workspaceId,conversationId,revision,accessLevel,updatedAt,source,rowid FROM main.access_policy WHERE workspaceId=?1 ORDER BY revision DESC LIMIT 1",
        )
        .map_err(map_err)?
        .query_row([workspace_id], |row| {
            Ok((
                row.get(0)?,
                row.get(1)?,
                row.get(2)?,
                row.get(3)?,
                row.get(4)?,
                row.get(5)?,
                row.get(6)?,
            ))
        })
        .optional()
        .map_err(map_err)?;
    let Some((ws, conv, rev, level, updated, source, rowid)) = row else {
        return Ok(None);
    };
    let policy = decode_policy_row(workspace_id, (ws, conv, rev, level, updated, source))?;
    let workspace_row_count: i64 = connection
        .prepare_cached("SELECT COUNT(*) FROM main.access_policy WHERE workspaceId=?1")
        .map_err(map_err)?
        .query_row([workspace_id], |row| row.get(0))
        .map_err(map_err)?;
    Ok(Some(PolicyRowSnapshot {
        policy,
        rowid,
        workspace_row_count,
    }))
}

pub(super) fn policies_by_workspace_digest_with_deadline(
    connection: &Connection,
    deadline_hit: Option<&AtomicBool>,
) -> Result<std::collections::BTreeMap<String, [u8; 32]>, StoreError> {
    let map_err = |err| {
        policy_read_sql_error(
            err,
            deadline_hit.is_some_and(|flag| flag.load(Ordering::Acquire)),
        )
    };
    let mut stmt = connection
        .prepare_cached(
            "SELECT workspaceId,conversationId,revision,accessLevel,updatedAt,source,rowid FROM main.access_policy ORDER BY workspaceId, revision, rowid",
        )
        .map_err(map_err)?;
    let mut rows = stmt.query([]).map_err(map_err)?;
    let mut out = std::collections::BTreeMap::new();
    let mut current_ws: Option<String> = None;
    let mut hasher = Sha256::new();
    while let Some(row) = rows.next().map_err(map_err)? {
        let ws: String = row.get(0).map_err(map_err)?;
        if current_ws.as_deref() != Some(ws.as_str()) {
            if let Some(prev_ws) = current_ws.replace(ws.clone()) {
                let mut digest = [0u8; 32];
                digest.copy_from_slice(&hasher.finalize());
                out.insert(prev_ws, digest);
                hasher = Sha256::new();
            }
        }
        hasher.update((ws.len() as u64).to_le_bytes());
        hasher.update(ws.as_bytes());
        for idx in [1usize, 3, 4, 5] {
            let s: String = row.get(idx).map_err(map_err)?;
            hasher.update((s.len() as u64).to_le_bytes());
            hasher.update(s.as_bytes());
        }
        let rev: i64 = row.get(2).map_err(map_err)?;
        let rowid: i64 = row.get(6).map_err(map_err)?;
        hasher.update(rev.to_le_bytes());
        hasher.update(rowid.to_le_bytes());
    }
    if let Some(prev_ws) = current_ws {
        let mut digest = [0u8; 32];
        digest.copy_from_slice(&hasher.finalize());
        out.insert(prev_ws, digest);
    }
    Ok(out)
}

pub(super) fn access_meta_digest_with_deadline(
    connection: &Connection,
    deadline_hit: Option<&AtomicBool>,
) -> Result<[u8; 32], StoreError> {
    let map_err = |err| {
        policy_read_sql_error(
            err,
            deadline_hit.is_some_and(|flag| flag.load(Ordering::Acquire)),
        )
    };
    let mut stmt = connection
        .prepare_cached("SELECT key, value FROM main.access_meta ORDER BY key")
        .map_err(map_err)?;
    let mut rows = stmt.query([]).map_err(map_err)?;
    let mut hasher = Sha256::new();
    while let Some(row) = rows.next().map_err(map_err)? {
        let key: String = row.get(0).map_err(map_err)?;
        let val: String = row.get(1).map_err(map_err)?;
        hasher.update((key.len() as u64).to_le_bytes());
        hasher.update(key.as_bytes());
        hasher.update((val.len() as u64).to_le_bytes());
        hasher.update(val.as_bytes());
    }
    let mut digest = [0u8; 32];
    digest.copy_from_slice(&hasher.finalize());
    Ok(digest)
}

impl PolicyStore {
    /// Resolve the current Bot principal independently of physical conversation history.
    /// Only profiles predating registration use the legacy metadata lookup.
    pub fn registered_bot_metadata(
        &self,
        w: &str,
        locator: &str,
    ) -> Result<Option<serde_json::Value>, StoreError> {
        let pinned = progress::PinnedPolicyHome::resolve_existing(&self.home)?;
        let profile_src = self.profile_source_pinned(&pinned, w)?;
        if profile_src.conversation != locator {
            return Err(StoreError::OutOfScope);
        }
        let Some((root, _)) = pinned.verified_subdir("projects")? else {
            return Err(StoreError::NotFound);
        };
        let path = profile_src.path.clone();
        let before = files::identity(&path)?.ok_or(StoreError::NotFound)?;
        let profile_bytes = files::read(&path, 1_048_576)?.ok_or(StoreError::NotFound)?;
        let profile = progress::decode_unique_object(&profile_bytes, 1_048_576)?;
        if profile["registrationId"].is_null() {
            return Ok(None);
        }
        let bot = profile["registrationId"]
            .as_str()
            .filter(|s| !s.is_empty())
            .ok_or(StoreError::OutOfScope)?;
        let l = crate::matter::MatterStore::new(&pinned.physical)
            .require(w, crate::matter::MatterQuery::registered_logical(bot))
            .map_err(|_| StoreError::OutOfScope)?;
        let registry = root.join("registry.json");
        let id = files::identity(&registry)?.ok_or(StoreError::NotFound)?;
        let reg_bytes = files::read(&registry, 16 * 1024 * 1024)?.ok_or(StoreError::NotFound)?;
        let data = progress::decode_unique_object(&reg_bytes, 16 * 1024 * 1024)?;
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
            || profile_src.check().is_err()
            || self.profile_pinned(&pinned, w)? != locator
        {
            return Err(StoreError::OutOfScope);
        }
        Ok(Some(
            serde_json::json!({"id":l,"workspaceId":w,"role":"project_agent","mode":"project_agent","workspacePath":folder,"registrationId":bot,"registrationLocator":locator}),
        ))
    }
}

#[cfg(test)]
thread_local! {
    static ON_CONFLICT_RECHECK: std::cell::Cell<Option<Box<dyn FnOnce()>>> =
        const { std::cell::Cell::new(None) };
}

#[cfg(test)]
mod r43_tests {
    use super::*;
    use std::fs;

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
        let backup = home.join("project-runtime/bot-access.sqlite.pre-vault-split.bak");
        assert!(!vault_db.exists() && !backup.exists());
        // Only the explicit migration entry may perform the split.
        vault_store::migrate_vault_if_legacy_present(home).unwrap();
        assert!(vault_db.is_file());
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

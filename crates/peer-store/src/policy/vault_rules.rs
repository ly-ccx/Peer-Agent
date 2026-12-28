use super::{PolicyStore, finish_write};
use crate::{
    StoreError, files,
    memory_markdown::{credential_kind, legacy_memory_secret_reason},
};
mod approval_identity;
pub mod browser;
pub use approval_identity::ApprovalReplay;
use peer_protocol::browser::{BrowserCapability, TargetKind};
use peer_protocol::vault::{
    RevokeVaultRule, UpsertVaultRule, VaultApprovalRule, VaultBotScope, VaultRepoIdentity,
    VaultRuleDecision, VaultRuleDraft, VaultRuleSource, VaultScopeConstraint,
};
use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior, params};
use serde::{Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    fs,
    path::{Component, Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
    time::Instant,
};

#[derive(Debug, PartialEq, Eq)]
pub enum RuleError {
    Store(StoreError),
    Revision(u64),
    OperationConflict,
    Scope,
    NotPersistent,
    ApprovalUnavailable,
}

impl RuleError {
    pub fn code(&self) -> &'static str {
        match self {
            Self::Store(error) => error.code(),
            Self::Revision(_) => "REVISION_CONFLICT",
            Self::OperationConflict => "OPERATION_ID_CONFLICT",
            Self::Scope => "INVALID_RULE_SCOPE",
            Self::NotPersistent => "PERSISTENT_RULE_NOT_ALLOWED",
            Self::ApprovalUnavailable => "APPROVAL_NOT_LIVE",
        }
    }
}

impl From<StoreError> for RuleError {
    fn from(error: StoreError) -> Self {
        Self::Store(error)
    }
}

impl From<rusqlite::Error> for RuleError {
    fn from(err: rusqlite::Error) -> Self {
        super::policy_sql_error(err).into()
    }
}

fn read_sql_err(err: rusqlite::Error, deadline_hit: Option<&AtomicBool>) -> RuleError {
    let hit = deadline_hit.map_or_else(super::vault_store::active_read_deadline_hit, |flag| {
        flag.swap(false, Ordering::AcqRel)
    });
    super::policy_read_sql_error(err, hit).into()
}

fn read_sql_err_active(err: rusqlite::Error) -> RuleError {
    super::vault_store::active_read_sql_error(err).into()
}

fn invalidate_target_quick_check_on_db_err(
    bracket: &super::vault_store::BotAuthorityBracket,
    target: &super::vault_store::VaultReadTarget,
    err: &RuleError,
) {
    if !matches!(err, RuleError::Store(StoreError::PolicyUnavailable)) {
        return;
    }
    match target {
        super::vault_store::VaultReadTarget::Split(vdb)
        | super::vault_store::VaultReadTarget::Standalone(vdb) => {
            vdb.invalidate_quick_check_on_db_error(StoreError::PolicyUnavailable);
        }
        super::vault_store::VaultReadTarget::LegacySingle => {
            if let Some(ldb) = bracket.legacy_db() {
                ldb.invalidate_quick_check_on_db_error(StoreError::PolicyUnavailable);
            }
        }
    }
}

fn target_conn<'a>(
    bracket: &'a super::vault_store::BotAuthorityBracket,
    target: &'a super::vault_store::VaultReadTarget,
) -> Result<&'a Connection> {
    match target {
        super::vault_store::VaultReadTarget::Split(vdb)
        | super::vault_store::VaultReadTarget::Standalone(vdb) => Ok(&vdb.conn),
        super::vault_store::VaultReadTarget::LegacySingle => bracket
            .legacy_db()
            .map(|ldb| &ldb.conn)
            .ok_or_else(|| StoreError::PolicyUnavailable.into()),
    }
}

type Result<T> = std::result::Result<T, RuleError>;

pub const TASK_COMMIT_CAPABILITY: &str = "local.git.commit_task";

pub fn ordinary_write(capability: &str) -> bool {
    matches!(capability, "local.file.write" | "local.file.edit")
}

fn rule_capability(capability: &str) -> &str {
    if ordinary_write(capability) {
        "local.file.write"
    } else {
        capability
    }
}

/// Only the live approval path can create this constraint. Policy generations
/// are never reused, including after a downgrade followed by a promotion.
#[cfg(unix)]
pub fn external_directory(
    home: &Path,
    workspace: &str,
    root: &Path,
    parent: &Path,
) -> std::result::Result<Option<VaultScopeConstraint>, StoreError> {
    let policy = PolicyStore::new(home).read_existing(workspace)?;
    external_directory_for_policy(home, &policy, root, parent)
}

#[cfg(unix)]
fn external_directory_for_policy(
    home: &Path,
    policy: &peer_protocol::BotAccessPolicy,
    root: &Path,
    parent: &Path,
) -> std::result::Result<Option<VaultScopeConstraint>, StoreError> {
    use std::os::unix::fs::MetadataExt;
    if !matches!(
        policy.access_level,
        peer_protocol::LocalAccessLevel::AskBeforeLocal
            | peer_protocol::LocalAccessLevel::SessionLocal
    ) {
        return Ok(None);
    }
    let Ok(path) = fs::canonicalize(parent) else {
        return Ok(None);
    };
    let Ok(root) = fs::canonicalize(root) else {
        return Ok(None);
    };
    let Ok(m) = fs::symlink_metadata(&path) else {
        return Ok(None);
    };
    let Ok(work) = fs::symlink_metadata(&root) else {
        return Ok(None);
    };
    let Some(upper) = path.parent() else {
        return Ok(None);
    };
    let Ok(upper_meta) = fs::metadata(upper) else {
        return Ok(None);
    };
    if path != parent
        || !m.is_dir()
        || path.starts_with(&root)
        || path.starts_with(home)
        || sensitive_path(&path)
        || path.components().count() < 3
        || std::env::home_dir().as_deref() == Some(parent)
        || m.dev() != upper_meta.dev()
        || m.mode() & 0o002 != 0
        || [
            "/tmp",
            "/private/tmp",
            "/var/tmp",
            "/private/var/tmp",
            "/Users/Shared",
            "/Library",
            "/System",
            "/etc",
            "/usr",
            "/Applications",
        ]
        .iter()
        .any(|p| path.starts_with(p))
    {
        return Ok(None);
    }
    let Some(path_str) = path.to_str() else {
        return Ok(None);
    };
    Ok(Some(VaultScopeConstraint::ExternalDirectoryV1 {
        path: path_str.into(),
        volume: m.dev().to_string(),
        directory_id: m.ino().to_string(),
        parent_conversation_id: policy.conversation_id.clone(),
        policy_revision: policy.revision,
        workspace_identity: format!("{}:{}", work.dev(), work.ino()),
    }))
}
#[cfg(not(unix))]
pub fn external_directory(
    _: &Path,
    _: &str,
    _: &Path,
    _: &Path,
) -> std::result::Result<Option<VaultScopeConstraint>, StoreError> {
    Ok(None)
}

#[cfg(not(unix))]
fn external_directory_for_policy(
    _: &Path,
    _: &peer_protocol::BotAccessPolicy,
    _: &Path,
    _: &Path,
) -> std::result::Result<Option<VaultScopeConstraint>, StoreError> {
    Ok(None)
}

pub fn persistent_capability(capability: &str) -> bool {
    matches!(
        capability,
        "local.file.read" | "local.file.list" | "local.git.query" | "local.page.update"
    ) || BrowserCapability::from_id(capability)
        .is_some_and(BrowserCapability::persistent_on_managed_origin)
}

fn json_text(value: &impl Serialize) -> Result<String> {
    serde_json::to_string(value).map_err(|_| StoreError::PolicyUnavailable.into())
}

fn decode<T: DeserializeOwned>(text: &str) -> Result<T> {
    let decoded = peer_protocol::decode_unique_json(
        text.as_bytes(),
        peer_protocol::JsonLimits {
            bytes: 1_048_576,
            nodes: 65_536,
            depth: 64,
            string_bytes: 1_048_576,
        },
    )
    .map_err(|_| StoreError::PolicyUnavailable)?;
    serde_json::from_value(decoded.value).map_err(|_| StoreError::PolicyUnavailable.into())
}

fn hash(value: &impl Serialize) -> Result<String> {
    Ok(format!(
        "{:x}",
        Sha256::digest(json_text(value)?.as_bytes())
    ))
}

fn clean(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 8192
        && !value.chars().any(char::is_control)
        && credential_kind(value).is_none()
        && legacy_memory_secret_reason(value).is_none()
}

fn plain(path: &Path) -> Result<fs::Metadata> {
    let meta = fs::symlink_metadata(path).map_err(|_| RuleError::Scope)?;
    #[cfg(windows)]
    if crate::platform::is_reparse_point(&meta) {
        return Err(RuleError::Scope);
    }
    if !meta.is_file() && !meta.is_dir() {
        return Err(RuleError::Scope);
    }
    Ok(meta)
}

/// Reject lexical escapes and aliases inside the bound root before resolving.
/// Consumers re-observe the original tool path before issuing the read.
fn path_target(root: &Path, input: &Path) -> Result<(PathBuf, fs::Metadata)> {
    let root = fs::canonicalize(root).map_err(|_| RuleError::Scope)?;
    if !plain(&root)?.is_dir() {
        return Err(RuleError::Scope);
    }
    let path = if input.is_absolute() {
        input.to_path_buf()
    } else {
        root.join(input)
    };
    let rel = path.strip_prefix(&root).map_err(|_| RuleError::Scope)?;
    let mut cursor = root;
    for detail in rel.components() {
        let Component::Normal(name) = detail else {
            if detail == Component::CurDir {
                continue;
            }
            return Err(RuleError::Scope);
        };
        let name = name
            .to_str()
            .filter(|name| clean(name))
            .ok_or(RuleError::Scope)?;
        if name.contains(['*', '?', '[', ']']) || name.eq_ignore_ascii_case(".git") {
            return Err(RuleError::Scope);
        }
        cursor.push(name);
        plain(&cursor)?;
    }
    let meta = plain(&cursor)?;
    if fs::canonicalize(&cursor).map_err(|_| RuleError::Scope)? != cursor {
        return Err(RuleError::Scope);
    }
    Ok((cursor, meta))
}

fn path_text(path: &Path) -> Result<String> {
    path.to_str()
        .filter(|path| clean(path))
        .map(str::to_owned)
        .ok_or(RuleError::Scope)
}

fn physical(path: &Path, meta: &fs::Metadata) -> Result<(u64, u64)> {
    #[cfg(unix)]
    {
        let _ = path;
        Ok(crate::platform::metadata_dev_ino(meta))
    }
    #[cfg(windows)]
    {
        let _ = meta;
        crate::platform::physical_file_key(path).map_err(|_| RuleError::Scope)
    }
}

fn repo(root: &Path, input: &Path) -> Result<VaultRepoIdentity> {
    let (path, meta) = path_target(root, input)?;
    if !meta.is_dir() {
        return Err(RuleError::Scope);
    }
    let git = path.join(".git");
    let git_meta = plain(&git)?;
    let (binding, common_key) = if git_meta.is_file() {
        let bytes = files::read(&git, 8192)?.ok_or(RuleError::Scope)?;
        let pointer = std::str::from_utf8(&bytes)
            .ok()
            .and_then(|text| text.trim().strip_prefix("gitdir: "))
            .ok_or(RuleError::Scope)?;
        let directory = fs::canonicalize(path.join(pointer)).map_err(|_| RuleError::Scope)?;
        let meta = plain(&directory)?;
        if !meta.is_dir() {
            return Err(RuleError::Scope);
        }
        let common = files::read(&directory.join("commondir"), 8192)?.ok_or(RuleError::Scope)?;
        let common = std::str::from_utf8(&common)
            .map_err(|_| RuleError::Scope)?
            .trim();
        let common = fs::canonicalize(directory.join(common)).map_err(|_| RuleError::Scope)?;
        let common_meta = plain(&common)?;
        if !common_meta.is_dir() {
            return Err(RuleError::Scope);
        }
        (
            Some((hash(&bytes)?, physical(&directory, &meta)?)),
            physical(&common, &common_meta)?,
        )
    } else {
        (None, physical(&git, &git_meta)?)
    };
    let repository_key = hash(&(
        physical(&path, &meta)?,
        physical(&git, &git_meta)?,
        binding,
        common_key,
    ))?;
    Ok(VaultRepoIdentity {
        path: path_text(&path)?,
        repository_key,
    })
}

fn git_operation(operation: &str) -> bool {
    matches!(operation, "snapshot" | "status" | "log")
}

/// Observe just the targets eligible for the safe persistent allowlist.
/// Invalid/aliased input never receives a reusable allow stamp.
pub struct ObservedRuleTarget {
    pub scope: VaultScopeConstraint,
    pub persistent_eligible: bool,
}

fn sensitive_path(path: &Path) -> bool {
    path.components()
        .filter_map(|part| part.as_os_str().to_str())
        .any(|name| {
            let name = name.to_ascii_lowercase();
            name == ".env"
                || name.starts_with(".env.")
                || name.ends_with(".pem")
                || name.ends_with(".key")
                || matches!(
                    name.as_str(),
                    ".ssh"
                        | ".aws"
                        | ".gnupg"
                        | ".netrc"
                        | ".git-credentials"
                        | "credentials"
                        | "credentials.json"
                        | "secrets.json"
                )
        })
}

pub fn observe_browser_target(
    cap: BrowserCapability,
    args: &Value,
    target_kind: TargetKind,
) -> Option<ObservedRuleTarget> {
    let profile = args["profileId"].as_str()?;
    let origin = browser::destination(
        args.get("url").or_else(|| args.get("origin"))?.as_str()?,
        target_kind,
        profile,
    )
    .ok()?;
    let eligible = target_kind == TargetKind::ManagedIsolated
        && cap.persistent_on_managed_origin()
        && cap != BrowserCapability::Session
        && browser::origin_address_allowed(&origin, args["localPreview"] == true);
    Some(ObservedRuleTarget {
        scope: VaultScopeConstraint::BrowserOrigin(origin),
        persistent_eligible: eligible,
    })
}

pub fn observe_target(
    home: &Path,
    workspace: &str,
    root: &Path,
    capability: &str,
    args: &Value,
    read: Option<&Path>,
) -> Option<ObservedRuleTarget> {
    if BrowserCapability::from_id(capability).is_some() {
        // A browser scope requires the host's actual target binding.
        return None;
    }
    let (scope, persistent_eligible) = match capability {
        "local.file.read" | "local.file.list" => {
            let read = read?;
            let normalized = path_target(root, read).ok();
            let strict = normalized.is_some();
            let (target, meta) = normalized.or_else(|| {
                let original = if read.is_absolute() {
                    read.to_owned()
                } else {
                    root.join(read)
                };
                let canonical = fs::canonicalize(original).ok()?;
                path_target(root, &canonical).ok()
            })?;
            if (capability == "local.file.read" && !meta.is_file())
                || (capability == "local.file.list" && !meta.is_dir())
            {
                return None;
            }
            let eligible = strict
                && !sensitive_path(&target)
                && (meta.is_dir() || crate::platform::metadata_nlink_is_one(&meta));
            (
                VaultScopeConstraint::ExactPath {
                    path: path_text(&target).ok()?,
                },
                eligible,
            )
        }
        TASK_COMMIT_CAPABILITY => (
            VaultScopeConstraint::RepoIdentity {
                repository: repo(root, root).ok()?,
            },
            false,
        ),
        "local.git.query" => {
            let read = read?;
            let normalized = repo(root, read).ok();
            let strict = normalized.is_some();
            let repository = normalized.or_else(|| {
                let original = if read.is_absolute() {
                    read.to_owned()
                } else {
                    root.join(read)
                };
                repo(root, &fs::canonicalize(original).ok()?).ok()
            })?;
            let operation = args["operation"].as_str().unwrap_or("snapshot");
            if !git_operation(operation) {
                return None;
            }
            (
                VaultScopeConstraint::StructuredCommand {
                    repository,
                    command: "git_query".into(),
                    argument_prefix: vec![operation.to_owned()],
                },
                strict,
            )
        }
        "local.page.update" => {
            let page_id = args["pageId"].as_str()?;
            let revision = args["expectedRevision"].as_u64()?;
            let page = crate::pages::DocumentPages::new(home)
                .record(page_id)
                .ok()?;
            if page.owner_bot_id != workspace
                || page.group_chat_id.is_some()
                || page.archived
                || page.revision != revision
            {
                return None;
            }
            (
                VaultScopeConstraint::PageId {
                    page_id: page_id.to_owned(),
                },
                true,
            )
        }
        _ => return None,
    };
    Some(ObservedRuleTarget {
        scope,
        persistent_eligible,
    })
}

pub fn normalize_draft(
    home: &Path,
    owner_root: Option<&Path>,
    draft: &mut VaultRuleDraft,
) -> Result<()> {
    if draft.decision == VaultRuleDecision::AllowAlways
        && (!matches!(draft.bot_scope, VaultBotScope::Bot { .. })
            || !persistent_capability(&draft.capability))
    {
        return Err(RuleError::NotPersistent);
    }
    if draft.capability != TASK_COMMIT_CAPABILITY
        && !persistent_capability(&draft.capability)
        && BrowserCapability::from_id(&draft.capability).is_none()
    {
        return Err(RuleError::Scope);
    }
    match &mut draft.scope_constraint {
        VaultScopeConstraint::ExternalDirectoryV1 { .. } => return Err(RuleError::NotPersistent),
        VaultScopeConstraint::BrowserOrigin(scope) => {
            let capability =
                BrowserCapability::from_id(&draft.capability).ok_or(RuleError::Scope)?;
            browser::normalize(scope)?;
            if draft.decision == VaultRuleDecision::AllowAlways
                && (!capability.persistent_on_managed_origin()
                    || scope.target_kind != TargetKind::ManagedIsolated)
            {
                return Err(RuleError::NotPersistent);
            }
        }
        VaultScopeConstraint::ExactPath { path } | VaultScopeConstraint::Subtree { path } => {
            if !draft.capability.starts_with("local.file.")
                && draft.capability != "local.image.read"
            {
                return Err(RuleError::Scope);
            }
            let root = owner_root.ok_or(RuleError::Scope)?;
            if !Path::new(path).is_absolute() {
                return Err(RuleError::Scope);
            }
            let (target, _) = path_target(root, Path::new(path))?;
            if draft.decision == VaultRuleDecision::AllowAlways && sensitive_path(&target) {
                return Err(RuleError::NotPersistent);
            }
            *path = path_text(&target)?;
            if matches!(draft.scope_constraint, VaultScopeConstraint::Subtree { .. })
                && !target.is_dir()
            {
                return Err(RuleError::Scope);
            }
        }
        VaultScopeConstraint::RepoIdentity { repository }
        | VaultScopeConstraint::StructuredCommand { repository, .. } => {
            if draft.capability != "local.git.query" && draft.capability != TASK_COMMIT_CAPABILITY {
                return Err(RuleError::Scope);
            }
            let root = owner_root.ok_or(RuleError::Scope)?;
            if !Path::new(&repository.path).is_absolute() {
                return Err(RuleError::Scope);
            }
            let current = repo(root, Path::new(&repository.path))?;
            if !repository.repository_key.is_empty() && *repository != current {
                return Err(RuleError::Scope);
            }
            *repository = current;
            if let VaultScopeConstraint::StructuredCommand {
                command,
                argument_prefix,
                ..
            } = &draft.scope_constraint
                && (draft.capability != "local.git.query"
                    || command != "git_query"
                    || !matches!(argument_prefix.as_slice(), [operation] if git_operation(operation)))
            {
                return Err(RuleError::Scope);
            }
        }
        VaultScopeConstraint::PageId { page_id } => {
            if draft.capability != "local.page.update" {
                return Err(RuleError::Scope);
            }
            let page = crate::pages::DocumentPages::new(home)
                .record(page_id)
                .map_err(|_| RuleError::Scope)?;
            if page.archived
                || page.group_chat_id.is_some()
                || matches!(&draft.bot_scope, VaultBotScope::Bot { bot_id } if *bot_id != page.owner_bot_id)
            {
                return Err(RuleError::Scope);
            }
        }
    }
    Ok(())
}

fn includes(rule: &VaultScopeConstraint, target: &VaultScopeConstraint) -> bool {
    use VaultScopeConstraint::*;
    match (rule, target) {
        (Subtree { path: root }, ExactPath { path }) => Path::new(path).starts_with(root),
        (RepoIdentity { repository: a }, StructuredCommand { repository: b, .. }) => a == b,
        (
            StructuredCommand {
                repository: a,
                command,
                argument_prefix,
            },
            StructuredCommand {
                repository: b,
                command: actual,
                argument_prefix: args,
            },
        ) => a == b && command == actual && args.starts_with(argument_prefix),
        _ => rule == target,
    }
}

fn specificity(scope: &VaultScopeConstraint) -> (u8, usize) {
    match scope {
        VaultScopeConstraint::Subtree { path } => (0, Path::new(path).components().count()),
        VaultScopeConstraint::RepoIdentity { .. } => (1, 0),
        VaultScopeConstraint::StructuredCommand {
            argument_prefix, ..
        } => (2, argument_prefix.len()),
        _ => (3, 0),
    }
}

fn pick(rules: Vec<VaultApprovalRule>, target: &VaultScopeConstraint) -> Option<VaultApprovalRule> {
    rules
        .into_iter()
        .filter(|rule| includes(&rule.scope_constraint, target))
        .max_by(|a, b| {
            (
                a.decision,
                specificity(&a.scope_constraint),
                matches!(a.bot_scope, VaultBotScope::Bot { .. }),
            )
                .cmp(&(
                    b.decision,
                    specificity(&b.scope_constraint),
                    matches!(b.bot_scope, VaultBotScope::Bot { .. }),
                ))
                .then_with(|| b.id.cmp(&a.id))
        })
}

fn has_table(db: &Connection, name: &str) -> Result<bool> {
    db.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='table' AND name=?1)",
        [name],
        |row| row.get(0),
    )
    .map_err(read_sql_err_active)
}

fn replay_if_tables_present(
    db: &Connection,
    operation: &str,
    fingerprint: &str,
) -> Result<Option<Value>> {
    if !has_table(db, "vault_approval_intents")? || !has_table(db, "vault_rule_operations")? {
        return Ok(None);
    }
    replay(db, operation, fingerprint)
}

fn schema_with_deadline(db: &Connection, deadline_hit: Option<&AtomicBool>) -> Result<bool> {
    db.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='table' AND name='vault_rules')",
        [],
        |row| row.get(0),
    )
    .map_err(|err| read_sql_err(err, deadline_hit))
}

fn operation_key(operation: &str) -> Result<&str> {
    if operation.len() > 160 || !clean(operation) {
        return Err(StoreError::InvalidInput.into());
    }
    Ok(operation)
}

fn replay(db: &Connection, operation: &str, fingerprint: &str) -> Result<Option<Value>> {
    replay_with_deadline(db, operation, fingerprint, None)
}

fn replay_with_deadline(
    db: &Connection,
    operation: &str,
    fingerprint: &str,
    deadline_hit: Option<&AtomicBool>,
) -> Result<Option<Value>> {
    // Other table users retain their own codecs, but cannot steal an intent key.
    if db
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM vault_approval_intents WHERE operation_id=?1)",
            [operation],
            |r| r.get::<_, bool>(0),
        )
        .map_err(|err| read_sql_err(err, deadline_hit))?
    {
        return Err(RuleError::OperationConflict);
    }
    let prior: Option<(String, String)> = db
        .query_row(
            "SELECT fingerprint,receipt FROM vault_rule_operations WHERE operation_id=?1",
            [operation],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()
        .map_err(|err| read_sql_err(err, deadline_hit))?;
    prior
        .map(|(original, receipt)| {
            if original != fingerprint {
                return Err(RuleError::OperationConflict);
            }
            let value: Value = decode(&receipt)?;
            // Legacy digests do not separate domains. Never return a private
            // approval record through the generic (e.g. image) replay path.
            if value.get(approval_identity::OWNER_FIELD).is_some()
                || value.get("approval").is_some()
            {
                return Err(RuleError::OperationConflict);
            }
            Ok(value)
        })
        .transpose()
}

fn receipt(db: &Connection, operation: &str, fingerprint: &str, result: &Value) -> Result<()> {
    db.execute(
        "INSERT INTO vault_rule_operations VALUES(?1,?2,?3)",
        params![operation, fingerprint, json_text(result)?],
    )?;
    Ok(())
}

fn decode_rule_row(
    row: &rusqlite::Row<'_>,
    deadline_hit: Option<&AtomicBool>,
) -> Result<VaultApprovalRule> {
    let raw: String = row.get(0).map_err(|err| read_sql_err(err, deadline_hit))?;
    let rule: VaultApprovalRule = decode(&raw)?;
    let id: String = row.get(1).map_err(|e| read_sql_err(e, deadline_hit))?;
    let bot: Option<String> = row.get(2).map_err(|e| read_sql_err(e, deadline_hit))?;
    let cap: String = row.get(3).map_err(|e| read_sql_err(e, deadline_hit))?;
    let revision: u64 = row.get(4).map_err(|e| read_sql_err(e, deadline_hit))?;
    let revoked: i64 = row.get(5).map_err(|e| read_sql_err(e, deadline_hit))?;
    let owner_matches = match &rule.bot_scope {
        VaultBotScope::Global => bot.is_none() && super::vault_store::is_valid_global_rule(&rule),
        VaultBotScope::Bot { bot_id } => !bot_id.is_empty() && bot.as_ref() == Some(bot_id),
    };
    if !owner_matches
        || rule.id != id
        || rule.capability != cap
        || rule.revision != revision
        || revision == 0
        || revoked != i64::from(rule.revoked_at.is_some())
    {
        return Err(StoreError::PolicyUnavailable.into());
    }
    Ok(rule)
}

fn lookup(db: &Connection, id: &str) -> Result<Option<VaultApprovalRule>> {
    let mut statement = db.prepare(
        "SELECT document,id,bot_id,capability,revision,revoked FROM vault_rules WHERE id=?1",
    )?;
    let mut rows = statement.query([id])?;
    rows.next()?
        .map(|row| decode_rule_row(row, None))
        .transpose()
}

fn store_rule(
    db: &Connection,
    rule: &VaultApprovalRule,
    event: Option<(&str, &str)>,
) -> Result<()> {
    if rule.revoked_at.is_none()
        && let VaultScopeConstraint::BrowserOrigin(origin) = &rule.scope_constraint
    {
        browser::ensure_profile_current(db, &origin.profile_id)?;
    }
    let bot = match &rule.bot_scope {
        VaultBotScope::Global => None,
        VaultBotScope::Bot { bot_id } => Some(bot_id),
    };
    let document = json_text(rule)?;
    db.execute(
        "INSERT INTO vault_rules VALUES(?1,?2,?3,?4,?5,?6)
        ON CONFLICT(id) DO UPDATE SET bot_id=excluded.bot_id,capability=excluded.capability,
        revision=excluded.revision,revoked=excluded.revoked,document=excluded.document",
        params![
            rule.id,
            bot,
            rule.capability,
            rule.revision,
            rule.revoked_at.is_some(),
            document
        ],
    )?;
    if let Some((event, at)) = event {
        db.execute(
            "INSERT INTO vault_rule_events(rule_id,event,at,document) VALUES(?1,?2,?3,?4)",
            params![rule.id, event, at, document],
        )?;
    }
    Ok(())
}

fn rows(
    db: &Connection,
    capability: Option<&str>,
    workspace: Option<&str>,
    include_revoked: bool,
) -> Result<Vec<VaultApprovalRule>> {
    rows_with_deadline(db, capability, workspace, include_revoked, None, None)
}

fn rows_with_deadline(
    db: &Connection,
    capability: Option<&str>,
    workspace: Option<&str>,
    include_revoked: bool,
    deadline: Option<Instant>,
    deadline_hit: Option<&AtomicBool>,
) -> Result<Vec<VaultApprovalRule>> {
    if deadline.is_some_and(|limit| Instant::now() >= limit) {
        return Err(StoreError::LockBusy.into());
    }
    if !schema_with_deadline(db, deadline_hit)? {
        if deadline.is_some_and(|limit| Instant::now() >= limit) {
            return Err(StoreError::LockBusy.into());
        }
        return Ok(Vec::new());
    }
    let mut statement = db
        .prepare("SELECT document,id,bot_id,capability,revision,revoked FROM vault_rules WHERE (?1 IS NULL OR capability=?1) AND (?2 IS NULL OR bot_id IS NULL OR bot_id=?2) AND (?3 OR revoked=0) ORDER BY id")
        .map_err(|err| read_sql_err(err, deadline_hit))?;
    let mut mapped = statement
        .query(params![capability, workspace, include_revoked])
        .map_err(|err| read_sql_err(err, deadline_hit))?;
    let mut out = Vec::new();
    while let Some(row) = mapped
        .next()
        .map_err(|err| read_sql_err(err, deadline_hit))?
    {
        if deadline.is_some_and(|limit| Instant::now() >= limit) {
            return Err(StoreError::LockBusy.into());
        }
        out.push(decode_rule_row(row, deadline_hit)?);
    }
    if deadline.is_some_and(|limit| Instant::now() >= limit) {
        return Err(StoreError::LockBusy.into());
    }
    Ok(out)
}

/// Reserve before opening a writer. All Bot checks use the original read-only
/// connection and the same absolute deadline. Fields drop in declaration order.
struct VaultWriteGuard {
    existing: Option<super::vault_store::VaultReadTarget>,
    source: super::vault_store::BotAuthorityBracket,
    subjects: Vec<(super::ProfileSource, peer_protocol::BotAccessPolicy)>,
    deadline: Instant,
    _slot: super::reader::Reservation,
}

impl VaultWriteGuard {
    fn existing(&self) -> Result<&Connection> {
        target_conn(
            &self.source,
            self.existing.as_ref().ok_or(StoreError::NotFound)?,
        )
    }

    fn bind(&mut self, workspace: &str) -> Result<peer_protocol::BotAccessPolicy> {
        let (profile, policy) = self.source.bind_subject(workspace)?;
        self.subjects.push((profile, policy.clone()));
        Ok(policy)
    }

    fn bind_scope(&mut self, scope: &VaultBotScope) -> Result<()> {
        if let VaultBotScope::Bot { bot_id } = scope
            && !self.subjects.iter().any(|(p, _)| &p.workspace_id == bot_id)
        {
            self.bind(bot_id)?;
        }
        Ok(())
    }

    fn check(&self) -> Result<()> {
        for (profile, before) in &self.subjects {
            profile.check()?;
            if self.source.subject_policy(&profile.workspace_id)? != *before {
                return Err(StoreError::VersionChanged.into());
            }
        }
        self.source.check_write_source()?;
        if let Some(
            super::vault_store::VaultReadTarget::Split(db)
            | super::vault_store::VaultReadTarget::Standalone(db),
        ) = &self.existing
        {
            db.check_version(self.deadline)?;
        }
        Ok(())
    }
}

impl PolicyStore {
    fn vault_guard(&self) -> Result<VaultWriteGuard> {
        let deadline = crate::ReadDeadline::after(super::vault_store::VAULT_READ_TIMEOUT);
        let _budget = crate::ReadDeadline::enter(deadline);
        let slot = super::reader::reserve(&self.home, deadline)?;
        let source = super::vault_store::BotAuthorityBracket::begin(&self.home, None, deadline, 0)?;
        let existing = source.open_vault_read(&self.home)?;
        Ok(VaultWriteGuard {
            existing,
            source,
            subjects: Vec::new(),
            deadline,
            _slot: slot,
        })
    }

    fn vault_write<T>(
        &self,
        guard: VaultWriteGuard,
        write: impl FnOnce(&Transaction<'_>) -> Result<T>,
    ) -> Result<T> {
        let _budget = crate::ReadDeadline::enter(guard.deadline);
        guard.check()?;
        let mut connection = super::vault_store::open_guarded_vault_write(
            &self.home,
            guard.existing.as_ref(),
            &guard.source,
        )?;
        let path = super::vault_store::vault_path(&self.home);
        let identity = super::database_identity(&path).ok_or(StoreError::PolicyUnavailable)?;
        connection.busy_timeout(guard.deadline.saturating_duration_since(Instant::now()))?;
        let tx = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
        #[cfg(test)]
        if let Some(action) = super::receipt_tests::AFTER_VAULT_BEGIN.take() {
            action();
        }
        guard.check()?;
        let result = write(&tx)?;
        #[cfg(test)]
        if let Some(action) = super::receipt_tests::BEFORE_VAULT_COMMIT.take() {
            action();
        }
        guard.check()?;
        if super::database_identity(&path) != Some(identity) {
            return Err(StoreError::VersionChanged.into());
        }
        tx.commit()?;
        finish_write(&connection)?;
        Ok(result)
    }

    pub fn vault_rules(&self, include_revoked: bool) -> Result<Vec<VaultApprovalRule>> {
        let deadline = crate::ReadDeadline::after(super::vault_store::VAULT_READ_TIMEOUT);
        let _slot = super::reader::reserve(&self.home, deadline)?;
        if Instant::now() >= deadline {
            return Err(StoreError::LockBusy.into());
        }
        let _budget = crate::ReadDeadline::enter(deadline);
        for attempt in 0..super::vault_store::MAX_JOINT_ATTEMPTS {
            let bracket = super::vault_store::BotAuthorityBracket::begin(
                &self.home, None, deadline, attempt,
            )?;
            if bracket.is_vacuum() {
                return Ok(Vec::new());
            }
            let target_db = bracket.open_vault_read(&self.home)?;
            let Some(vt) = target_db else {
                match bracket.finish(None, None)? {
                    super::vault_store::BracketFinish::Admitted => return Ok(Vec::new()),
                    super::vault_store::BracketFinish::RetryUnrelatedWrite(_) => continue,
                }
            };
            let conn = target_conn(&bracket, &vt)?;
            let rules = super::vault_store::with_read_deadline_ref(
                conn,
                deadline,
                RuleError::from,
                |c, hit| {
                    let tx = c
                        .unchecked_transaction()
                        .map_err(|err| read_sql_err(err, Some(hit)))?;
                    rows_with_deadline(&tx, None, None, include_revoked, Some(deadline), Some(hit))
                },
            )
            .inspect_err(|err| invalidate_target_quick_check_on_db_err(&bracket, &vt, err))?;
            match bracket.finish(None, Some(&vt))? {
                super::vault_store::BracketFinish::Admitted => return Ok(rules),
                super::vault_store::BracketFinish::RetryUnrelatedWrite(_) => continue,
            }
        }
        Err(StoreError::VersionChanged.into())
    }

    pub fn upsert_vault_rule(
        &self,
        request: UpsertVaultRule,
        root: Option<&Path>,
        at: &str,
    ) -> Result<(VaultApprovalRule, bool)> {
        let fingerprint = hash(&("upsert", &request))?;
        let operation = operation_key(&request.operation_id)?;
        let mut guard = self.vault_guard()?;
        guard.bind_scope(&request.rule.bot_scope)?;
        if let Some(target) = &guard.existing {
            let ro = target_conn(&guard.source, target)?;
            if let Some(prior) = replay_if_tables_present(ro, operation, &fingerprint)? {
                let rule: VaultApprovalRule = decode(&json_text(&prior)?)?;
                guard.bind_scope(&rule.bot_scope)?;
                guard.check()?;
                return Ok((rule, false));
            }
        }
        let expected = if let Some(id) = &request.rule.id {
            let rule = lookup(guard.existing()?, id)?.ok_or(StoreError::NotFound)?;
            guard.bind_scope(&rule.bot_scope)?;
            Some(rule)
        } else {
            None
        };
        self.vault_write(guard, |tx| {
            if replay(tx, operation, &fingerprint)?.is_some() {
                return Err(StoreError::VersionChanged.into());
            }
            let Some(rule) = request
                .rule
                .id
                .as_deref()
                .map(|id| lookup(tx, id))
                .transpose()?
                .flatten()
                .or_else(|| {
                    request
                        .rule
                        .id
                        .is_none()
                        .then(|| new_rule(&request.rule, at, VaultRuleSource::LocalUser))
                })
            else {
                return Err(StoreError::NotFound.into());
            };
            if expected.as_ref().is_some_and(|prior| prior != &rule) {
                return Err(StoreError::VersionChanged.into());
            }
            let existing = request.rule.id.is_some();
            if rule.revoked_at.is_some() {
                return Err(StoreError::NotFound.into());
            }
            if request.expected_revision.unwrap_or_default()
                != if existing { rule.revision } else { 0 }
            {
                return Err(RuleError::Revision(if existing {
                    rule.revision
                } else {
                    0
                }));
            }
            let mut draft = request.rule;
            normalize_draft(&self.home, root, &mut draft)?;
            if let VaultBotScope::Bot { bot_id } = &draft.bot_scope {
                self.profile(bot_id)?;
            }
            let next = VaultApprovalRule {
                capability: draft.capability,
                bot_scope: draft.bot_scope,
                scope_constraint: draft.scope_constraint,
                decision: draft.decision,
                revision: if existing { rule.revision + 1 } else { 1 },
                ..rule
            };
            store_rule(tx, &next, Some(("upsert", at)))?;
            receipt(tx, operation, &fingerprint, &json!(next))?;
            Ok((next, true))
        })
    }

    pub fn revoke_vault_rule(
        &self,
        request: RevokeVaultRule,
        at: &str,
    ) -> Result<(VaultApprovalRule, bool)> {
        let fingerprint = hash(&("revoke", &request))?;
        let operation = operation_key(&request.operation_id)?;
        let mut guard = self.vault_guard()?;
        let ro = guard.existing()?;
        if let Some(prior) = replay_if_tables_present(ro, operation, &fingerprint)? {
            let rule: VaultApprovalRule = decode(&json_text(&prior)?)?;
            guard.bind_scope(&rule.bot_scope)?;
            guard.check()?;
            return Ok((rule, false));
        }
        let existing_rule = lookup(ro, &request.rule_id)?.ok_or(StoreError::NotFound)?;
        guard.bind_scope(&existing_rule.bot_scope)?;
        self.vault_write(guard, |tx| {
            let mut rule = lookup(tx, &request.rule_id)?.ok_or(StoreError::NotFound)?;
            if rule != existing_rule || replay(tx, operation, &fingerprint)?.is_some() {
                return Err(StoreError::VersionChanged.into());
            }
            if rule.revision != request.expected_revision {
                return Err(RuleError::Revision(rule.revision));
            }
            let changed = rule.revoked_at.is_none();
            if changed {
                rule.revoked_at = Some(at.to_owned());
                rule.revision = rule
                    .revision
                    .checked_add(1)
                    .ok_or(StoreError::PolicyLimit)?;
                store_rule(tx, &rule, Some(("revoke", at)))?;
            }
            receipt(tx, operation, &fingerprint, &json!(rule))?;
            Ok((rule, changed))
        })
    }

    pub fn match_vault_rule(
        &self,
        workspace: &str,
        capability: &str,
        target: &VaultScopeConstraint,
    ) -> Result<Option<VaultApprovalRule>> {
        let deadline = crate::ReadDeadline::after(super::vault_store::VAULT_READ_TIMEOUT);
        let _slot = super::reader::reserve(&self.home, deadline)?;
        if Instant::now() >= deadline {
            return Err(StoreError::LockBusy.into());
        }
        let _budget = crate::ReadDeadline::enter(deadline);
        for attempt in 0..super::vault_store::MAX_JOINT_ATTEMPTS {
            let bracket = super::vault_store::BotAuthorityBracket::begin(
                &self.home,
                Some(workspace),
                deadline,
                attempt,
            )?;
            if bracket.is_vacuum() {
                return Ok(None);
            }
            let target_db = bracket.open_vault_read(&self.home)?;
            if !bracket.has_bot_authority() {
                return if target_db.is_some() {
                    Err(StoreError::PolicyUnavailable.into())
                } else {
                    Ok(None)
                };
            }
            let Some(vt) = target_db else {
                match bracket.finish(None, None)? {
                    super::vault_store::BracketFinish::Admitted => return Ok(None),
                    super::vault_store::BracketFinish::RetryUnrelatedWrite(_) => continue,
                }
            };
            let conn = target_conn(&bracket, &vt)?;
            let rules = super::vault_store::with_read_deadline_ref(
                conn,
                deadline,
                RuleError::from,
                |c, hit| {
                    let tx = c
                        .unchecked_transaction()
                        .map_err(|err| read_sql_err(err, Some(hit)))?;
                    rows_with_deadline(
                        &tx,
                        Some(rule_capability(capability)),
                        Some(workspace),
                        false,
                        Some(deadline),
                        Some(hit),
                    )
                },
            )
            .inspect_err(|err| invalidate_target_quick_check_on_db_err(&bracket, &vt, err))?;
            match bracket.finish(None, Some(&vt))? {
                super::vault_store::BracketFinish::Admitted => return Ok(pick(rules, target)),
                super::vault_store::BracketFinish::RetryUnrelatedWrite(_) => continue,
            }
        }
        Err(StoreError::VersionChanged.into())
    }

    pub fn record_vault_match(
        &self,
        workspace: &str,
        capability: &str,
        target: &VaultScopeConstraint,
        selected: &VaultApprovalRule,
        call_id: &str,
        at: &str,
    ) -> Result<()> {
        let mut guard = self.vault_guard()?;
        guard.bind(workspace)?;
        if guard.existing.is_none() {
            return Err(StoreError::VersionChanged.into());
        }
        self.vault_write(guard, |tx| {
            let mut rule = pick(
                rows(
                    tx,
                    Some(rule_capability(capability)),
                    Some(workspace),
                    false,
                )?,
                target,
            )
            .ok_or(StoreError::VersionChanged)?;
            if rule.id != selected.id
                || rule.revision != selected.revision
                || rule.decision != selected.decision
                || rule.bot_scope != selected.bot_scope
                || rule.scope_constraint != selected.scope_constraint
                || rule.source != selected.source
                || rule.capability != selected.capability
                || rule.created_at != selected.created_at
                || rule.revoked_at.is_some()
                || selected.revoked_at.is_some()
            {
                return Err(StoreError::VersionChanged.into());
            }
            let inserted = tx.execute(
                "INSERT OR IGNORE INTO vault_rule_matches VALUES(?1,?2)",
                params![rule.id, call_id],
            )?;
            if inserted > 0 {
                rule.match_count = rule
                    .match_count
                    .checked_add(1)
                    .ok_or(StoreError::PolicyLimit)?;
                rule.last_matched_at = Some(at.to_owned());
                store_rule(tx, &rule, None)?;
            }
            Ok(())
        })
    }
}

fn new_rule(draft: &VaultRuleDraft, at: &str, source: VaultRuleSource) -> VaultApprovalRule {
    VaultApprovalRule {
        id: uuid::Uuid::new_v4().to_string(),
        bot_scope: draft.bot_scope.clone(),
        capability: draft.capability.clone(),
        scope_constraint: draft.scope_constraint.clone(),
        decision: draft.decision,
        created_at: at.to_owned(),
        last_matched_at: None,
        match_count: 0,
        revision: 1,
        revoked_at: None,
        source,
    }
}

pub struct ApprovalIntent {
    pub operation_id: String,
    pub approval_id: String,
    pub workspace: String,
    pub policy_revision: u64,
    pub observed: VaultScopeConstraint,
    pub override_scope: Option<VaultScopeConstraint>,
}

fn check_approval_policy(
    row: &Value,
    policy: &peer_protocol::BotAccessPolicy,
    revision: u64,
) -> Result<()> {
    if revision != policy.revision {
        return Err(RuleError::Revision(policy.revision));
    }
    if row["workspaceId"] != policy.workspace_id
        || row["policyRevision"]
            != format!(
                "bot:{}:{}:{}",
                policy.workspace_id, policy.conversation_id, policy.revision
            )
    {
        return Err(RuleError::ApprovalUnavailable);
    }
    Ok(())
}

impl PolicyStore {
    pub fn prepare_vault_choice(
        &self,
        operation: &str,
        request: &Value,
        row: &Value,
        revision: u64,
    ) -> Result<()> {
        let operation = operation_key(operation)?;
        let workspace = row["workspaceId"]
            .as_str()
            .ok_or(RuleError::ApprovalUnavailable)?;
        let mut guard = self.vault_guard()?;
        let policy = guard.bind(workspace)?;
        check_approval_policy(row, &policy, revision)?;
        self.vault_write(guard, |tx| {
            approval_identity::prepare(self, tx, operation, request, row, &policy, None)
        })
    }

    pub fn prepare_vault_approval(
        &self,
        intent: ApprovalIntent,
        row: &Value,
        request: &Value,
        root: &Path,
        at: &str,
    ) -> Result<()> {
        let operation = operation_key(&intent.operation_id)?;
        let capability = row["capabilityId"]
            .as_str()
            .ok_or(RuleError::ApprovalUnavailable)?;
        let external = ordinary_write(capability);
        if (!persistent_capability(capability) && !external)
            || row["workspaceId"] != intent.workspace
            || row["approvalId"] != intent.approval_id
            || row["state"] != "open"
        {
            return Err(RuleError::NotPersistent);
        }
        let mut draft = VaultRuleDraft {
            id: None,
            capability: rule_capability(capability).to_owned(),
            decision: VaultRuleDecision::AllowAlways,
            bot_scope: VaultBotScope::Bot {
                bot_id: intent.workspace.clone(),
            },
            scope_constraint: intent
                .override_scope
                .clone()
                .unwrap_or_else(|| intent.observed.clone()),
        };
        let mut guard = self.vault_guard()?;
        let policy = guard.bind(&intent.workspace)?;
        check_approval_policy(row, &policy, intent.policy_revision)?;
        if external {
            let VaultScopeConstraint::ExternalDirectoryV1 { path, .. } = &intent.observed else {
                return Err(RuleError::Scope);
            };
            let plan = &row["approvalScope"]["fileReview"];
            if intent.override_scope.is_some()
                || plan["version"] != 1
                || plan["method"] != "write"
                || plan["directory"] != *path
                || request["reviewDigest"] != plan["digest"]
                || plan["digest"].as_str().is_none()
                || external_directory_for_policy(&self.home, &policy, root, Path::new(path))?
                    .as_ref()
                    != Some(&intent.observed)
            {
                return Err(RuleError::Scope);
            }
        } else {
            normalize_draft(&self.home, Some(root), &mut draft)?;
        }
        // Approval cards can narrow an observed call. They never expand the
        // scope from an exact approved target to an entire directory or repo.
        if draft.scope_constraint != intent.observed {
            return Err(RuleError::Scope);
        }
        self.vault_write(guard, |tx| {
            if row["suggestedRuleScope"] != json!(&intent.observed)
                || !crate::ApprovalStore::is_project_turn(row)
                || !row["allowedDecisions"]
                    .as_array()
                    .is_some_and(|v| v.iter().any(|d| d == "allow_always"))
            {
                return Err(RuleError::ApprovalUnavailable);
            }
            let rule = new_rule(
                &draft,
                at,
                VaultRuleSource::Approval {
                    approval_id: intent.approval_id.clone(),
                },
            );
            approval_identity::prepare(
                self,
                tx,
                operation,
                request,
                row,
                &policy,
                Some(&rule),
            )
        })
    }

    pub fn activate_vault_approval(
        &self,
        opened: &Value,
        decided: &Value,
        observed: &VaultScopeConstraint,
        at: &str,
    ) -> Result<VaultApprovalRule> {
        let workspace = opened["workspaceId"]
            .as_str()
            .ok_or(RuleError::ApprovalUnavailable)?;
        let id = opened["approvalId"]
            .as_str()
            .ok_or(RuleError::ApprovalUnavailable)?;
        let mut guard = self.vault_guard()?;
        let policy = guard.bind(workspace)?;
        check_approval_policy(opened, &policy, policy.revision)?;
        if guard.existing.is_none() {
            return Err(RuleError::ApprovalUnavailable);
        }
        let operation: String = guard
            .existing()?
            .query_row(
                "SELECT operation_id FROM vault_approval_intents WHERE approval_id=?1",
                [id],
                |row| row.get(0),
            )
            .optional()?
            .ok_or(RuleError::ApprovalUnavailable)?;
        let operation = operation_key(&operation)?;
        let before = approval_identity::Pending::load(guard.existing()?, operation)?
            .ok_or(RuleError::ApprovalUnavailable)?;
        if before.opened != *opened
            || before.rule.is_none()
            || !before.matches_decision(decided)
            || !self.authoritative_approval(decided)?
        {
            return Err(RuleError::ApprovalUnavailable);
        }
        self.vault_write(guard, |tx| {
            let pending = approval_identity::Pending::load(tx, operation)?
                .ok_or(RuleError::ApprovalUnavailable)?;
            if pending.opened != *opened
                || !pending.matches_decision(decided)
                || !self.authoritative_approval(decided)?
            {
                return Err(RuleError::ApprovalUnavailable);
            }
            if pending.fingerprint != before.fingerprint
                || pending.rule != before.rule
                || pending.revision != before.revision
            {
                return Err(RuleError::OperationConflict);
            }
            let rule = pending.rule.ok_or(RuleError::ApprovalUnavailable)?;
            let stamp = format!(
                "bot:{workspace}:{}:{}",
                policy.conversation_id, policy.revision
            );
            if opened["policyRevision"] != stamp {
                return Err(RuleError::ApprovalUnavailable);
            }
            let time = |s: &str| {
                chrono::DateTime::parse_from_rfc3339(s).map_err(|_| RuleError::ApprovalUnavailable)
            };
            let deadline = time(
                opened["deadlineAt"]
                    .as_str()
                    .ok_or(RuleError::ApprovalUnavailable)?,
            )?;
            let decision = time(
                decided["decidedAt"]
                    .as_str()
                    .ok_or(RuleError::ApprovalUnavailable)?,
            )?;
            let in_time = decision < deadline && time(at)? < deadline;
            if decided["approvalId"] != id
                || decided["state"] != "approved"
                || decided["decidedBy"] != "local_ui"
                || decided["decisionReason"] != "local_user_allowed_always"
                || pending.revision != policy.revision
                || !in_time
                || rule.scope_constraint != *observed
                || self.profile(workspace)? != policy.conversation_id
            {
                return Err(RuleError::ApprovalUnavailable);
            }
            if let Some(other) = pick(
                rows(tx, Some(&rule.capability), Some(workspace), false)?,
                observed,
            ) && other.decision != VaultRuleDecision::AllowAlways
            {
                return Err(RuleError::NotPersistent);
            }
            if lookup(tx, &rule.id)?.is_some()
                || tx.query_row(
                    "SELECT EXISTS(SELECT 1 FROM vault_rule_operations WHERE operation_id=?1)",
                    [operation],
                    |row| row.get::<_, bool>(0),
                )?
            {
                return Err(RuleError::OperationConflict);
            }
            store_rule(tx, &rule, Some(("activate", at)))?;
            let result = json!({
                "ok":true,"approval":decided,"ruleId":rule.id,
                "scopeConstraint":rule.scope_constraint,"revision":rule.revision
            });
            receipt(tx, operation, &pending.fingerprint, &result)?;
            tx.execute(
                "DELETE FROM vault_approval_intents WHERE operation_id=?1",
                [operation],
            )?;
            Ok(rule)
        })
    }
}

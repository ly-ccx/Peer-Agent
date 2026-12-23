use super::{PolicyStore, finish_write};
use crate::{
    StoreError, files,
    memory_markdown::{credential_kind, legacy_memory_secret_reason},
};
pub mod browser;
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
    fn from(_: rusqlite::Error) -> Self {
        StoreError::PolicyUnavailable.into()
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
) -> Option<VaultScopeConstraint> {
    use std::os::unix::fs::MetadataExt;
    let policy = PolicyStore::new(home).read_existing(workspace).ok()?;
    if !matches!(
        policy.access_level,
        peer_protocol::LocalAccessLevel::AskBeforeLocal
            | peer_protocol::LocalAccessLevel::SessionLocal
    ) {
        return None;
    }
    let path = fs::canonicalize(parent).ok()?;
    let root = fs::canonicalize(root).ok()?;
    let m = fs::symlink_metadata(&path).ok()?;
    let work = fs::symlink_metadata(&root).ok()?;
    let upper = path.parent()?;
    if path != parent
        || !m.is_dir()
        || path.starts_with(&root)
        || path.starts_with(home)
        || sensitive_path(&path)
        || path.components().count() < 3
        || std::env::home_dir().as_deref() == Some(parent)
        || m.dev() != fs::metadata(upper).ok()?.dev()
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
        return None;
    }
    Some(VaultScopeConstraint::ExternalDirectoryV1 {
        path: path.to_str()?.into(),
        volume: m.dev().to_string(),
        directory_id: m.ino().to_string(),
        parent_conversation_id: policy.conversation_id,
        policy_revision: policy.revision,
        workspace_identity: format!("{}:{}", work.dev(), work.ino()),
    })
}
#[cfg(not(unix))]
pub fn external_directory(_: &Path, _: &str, _: &Path, _: &Path) -> Option<VaultScopeConstraint> {
    None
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
    serde_json::from_str(text).map_err(|_| StoreError::PolicyUnavailable.into())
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

fn schema(db: &Connection) -> Result<bool> {
    Ok(db.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='table' AND name='vault_rules')",
        [],
        |row| row.get(0),
    )?)
}

fn operation_key(operation: &str) -> Result<&str> {
    if operation.len() > 160 || !clean(operation) {
        return Err(StoreError::InvalidInput.into());
    }
    Ok(operation)
}

fn replay(db: &Connection, operation: &str, fingerprint: &str) -> Result<Option<Value>> {
    let prior: Option<(String, String)> = db
        .query_row(
            "SELECT fingerprint,receipt FROM vault_rule_operations WHERE operation_id=?1",
            [operation],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?;
    prior
        .map(|(original, receipt)| {
            if original != fingerprint {
                return Err(RuleError::OperationConflict);
            }
            decode(&receipt)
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

fn lookup(db: &Connection, id: &str) -> Result<Option<VaultApprovalRule>> {
    let raw: Option<String> = db
        .query_row(
            "SELECT document FROM vault_rules WHERE id=?1",
            [id],
            |row| row.get(0),
        )
        .optional()?;
    raw.map(|raw| decode(&raw)).transpose()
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
    if !schema(db)? {
        return Ok(Vec::new());
    }
    let mut statement = db.prepare("SELECT document FROM vault_rules WHERE (?1 IS NULL OR capability=?1) AND (?2 IS NULL OR bot_id IS NULL OR bot_id=?2) AND (?3 OR revoked=0) ORDER BY id")?;
    statement
        .query_map(params![capability, workspace, include_revoked], |row| {
            row.get::<_, String>(0)
        })?
        .map(|raw| decode(&raw?))
        .collect()
}

impl PolicyStore {
    fn vault_write<T>(&self, write: impl FnOnce(&Transaction<'_>) -> Result<T>) -> Result<T> {
        let mut connection = super::vault_store::open_vault_write(&self.home)?;
        let tx = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let result = write(&tx)?;
        tx.commit()?;
        finish_write(&connection)?;
        Ok(result)
    }

    pub fn vault_rules(&self, include_revoked: bool) -> Result<Vec<VaultApprovalRule>> {
        let Some(db) = super::vault_store::open_vault_read(&self.home)? else {
            return Ok(Vec::new());
        };
        rows(&db, None, None, include_revoked)
    }

    pub fn upsert_vault_rule(
        &self,
        request: UpsertVaultRule,
        root: Option<&Path>,
        at: &str,
    ) -> Result<(VaultApprovalRule, bool)> {
        let fingerprint = hash(&("upsert", &request))?;
        let operation = operation_key(&request.operation_id)?;
        self.vault_write(|tx| {
            if let Some(prior) = replay(tx, operation, &fingerprint)? {
                return Ok((decode(&json_text(&prior)?)?, false));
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
        self.vault_write(|tx| {
            if let Some(prior) = replay(tx, operation, &fingerprint)? {
                return Ok((decode(&json_text(&prior)?)?, false));
            }
            let mut rule = lookup(tx, &request.rule_id)?.ok_or(StoreError::NotFound)?;
            if rule.revision != request.expected_revision {
                return Err(RuleError::Revision(rule.revision));
            }
            let changed = rule.revoked_at.is_none();
            if changed {
                rule.revoked_at = Some(at.to_owned());
                rule.revision += 1;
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
        let Some(db) = super::vault_store::open_vault_read(&self.home)? else {
            return Ok(None);
        };
        Ok(pick(
            rows(
                &db,
                Some(rule_capability(capability)),
                Some(workspace),
                false,
            )?,
            target,
        ))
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
        self.vault_write(|tx| {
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
            if rule.id != selected.id || rule.revision != selected.revision {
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

impl PolicyStore {
    pub fn vault_approval_receipt(
        &self,
        operation: &str,
        request: &Value,
    ) -> Result<Option<Value>> {
        let operation = operation_key(operation)?;
        let Some(db) = super::vault_store::open_vault_read(&self.home)? else {
            return Ok(None);
        };
        if !schema(&db)? {
            return Ok(None);
        }
        let fingerprint = hash(request)?;
        let result = replay(&db, operation, &fingerprint)?;
        if result.is_none() {
            pending_binding(&db, operation, &fingerprint)?;
        }
        Ok(result)
    }

    pub fn vault_approval_pending(&self, operation: &str, request: &Value) -> Result<bool> {
        let Some(db) = super::vault_store::open_vault_read(&self.home)? else {
            return Ok(false);
        };
        Ok(schema(&db)?
            && pending_binding(&db, operation_key(operation)?, &hash(request)?)?.is_some())
    }

    pub fn prepare_vault_choice(
        &self,
        operation: &str,
        request: &Value,
        row: &Value,
        revision: u64,
    ) -> Result<()> {
        let operation = operation_key(operation)?;
        let fingerprint = hash(request)?;
        let workspace = row["workspaceId"]
            .as_str()
            .ok_or(RuleError::ApprovalUnavailable)?;
        let approval = row["approvalId"]
            .as_str()
            .ok_or(RuleError::ApprovalUnavailable)?;
        let policy = self.read_existing(workspace)?;
        if revision != policy.revision {
            return Err(RuleError::Revision(policy.revision));
        }
        self.vault_write(|tx| {
            if pending_binding(tx, operation, &fingerprint)?.is_some() {
                return Ok(());
            }
            let current_policy = self.read_existing(workspace)?;
            if revision != current_policy.revision {
                return Err(RuleError::Revision(current_policy.revision));
            }
            let prior: bool = tx.query_row("SELECT EXISTS(SELECT 1 FROM vault_approval_intents WHERE approval_id=?1)", [approval], |row| row.get(0))?;
            if prior {
                return Err(RuleError::OperationConflict);
            }
            let binding = json!({"open":row,"fingerprint":fingerprint,"operationId":operation,"workspace":workspace,"policyRevision":revision});
            tx.execute("INSERT INTO vault_approval_intents VALUES(?1,?2,?3,'null')", params![operation,approval,json_text(&binding)?])?;
            Ok(())
        })
    }

    pub fn remember_approval_result(
        &self,
        operation: &str,
        request: &Value,
        value: &Value,
    ) -> Result<Value> {
        let operation = operation_key(operation)?;
        let fingerprint = hash(request)?;
        self.vault_write(|tx| {
            if let Some(prior) = replay(tx, operation, &fingerprint)? {
                return Ok(prior);
            }
            pending_binding(tx, operation, &fingerprint)?;
            receipt(tx, operation, &fingerprint, value)?;
            tx.execute(
                "DELETE FROM vault_approval_intents WHERE operation_id=?1",
                [operation],
            )?;
            Ok(value.clone())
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
        let fingerprint = hash(request)?;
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
                || external_directory(&self.home, &intent.workspace, root, Path::new(path)).as_ref()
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
        let policy = self.read_existing(&intent.workspace)?;
        if policy.revision != intent.policy_revision {
            return Err(RuleError::Revision(policy.revision));
        }
        self.vault_write(|tx| {
            let current_policy = self.read_existing(&intent.workspace)?;
            if current_policy.revision != intent.policy_revision { return Err(RuleError::Revision(current_policy.revision)); }
            let binding = json!({"open": row, "fingerprint": fingerprint, "operationId": operation, "workspace":intent.workspace, "policyRevision":intent.policy_revision});
            let prior: Option<String> = tx.query_row("SELECT binding FROM vault_approval_intents WHERE approval_id=?1 OR operation_id=?2", params![intent.approval_id,operation], |row|row.get(0)).optional()?;
            if let Some(prior) = prior { return if decode::<Value>(&prior)? == binding {Ok(())} else {Err(RuleError::OperationConflict)}; }
            let rule = new_rule(&draft,at,VaultRuleSource::Approval {approval_id:intent.approval_id.clone()});
            tx.execute("INSERT INTO vault_approval_intents VALUES(?1,?2,?3,?4)", params![operation,intent.approval_id,json_text(&binding)?,json_text(&rule)?])?;
            Ok(())
        })
    }

    pub fn activate_vault_approval(
        &self,
        opened: &Value,
        decided: &Value,
        observed: &VaultScopeConstraint,
        at: &str,
    ) -> Result<VaultApprovalRule> {
        self.vault_write(|tx| {
            let id = opened["approvalId"].as_str().ok_or(RuleError::ApprovalUnavailable)?;
            let (binding, rule): (String,String) = tx.query_row("SELECT binding,rule FROM vault_approval_intents WHERE approval_id=?1", [id], |row|Ok((row.get(0)?,row.get(1)?))).optional()?.ok_or(RuleError::ApprovalUnavailable)?;
            let binding: Value = decode(&binding)?;
            let rule: VaultApprovalRule = decode(&rule)?;
            let workspace = binding["workspace"].as_str().ok_or(RuleError::ApprovalUnavailable)?;
            let policy = self.read_existing(workspace)?;
            let valid_deadline = |time: &Value| time.as_str().and_then(|time| chrono::DateTime::parse_from_rfc3339(time).ok());
            let in_time = valid_deadline(&opened["deadlineAt"]).zip(chrono::DateTime::parse_from_rfc3339(at).ok()).is_some_and(|(deadline,now)| deadline > now);
            if binding["open"] != *opened || decided["approvalId"] != id || decided["state"] != "approved" || decided["decidedBy"] != "local_ui"
                || decided["decisionReason"] != "local_user_allowed_always" || binding["policyRevision"].as_u64() != Some(policy.revision) || !in_time
                || rule.scope_constraint != *observed || self.profile(workspace)? != policy.conversation_id {
                return Err(RuleError::ApprovalUnavailable);
            }
            if let Some(other) = pick(rows(tx,Some(&rule.capability),Some(workspace),false)?, observed)
                && other.decision != VaultRuleDecision::AllowAlways {
                return Err(RuleError::NotPersistent);
            }
            store_rule(tx,&rule,Some(("activate",at)))?;
            let operation = binding["operationId"].as_str().ok_or(RuleError::ApprovalUnavailable)?;
            let fingerprint = binding["fingerprint"].as_str().ok_or(RuleError::ApprovalUnavailable)?;
            let result = json!({"ok":true,"approval":decided,"ruleId":rule.id,"scopeConstraint":rule.scope_constraint,"revision":rule.revision});
            receipt(tx,operation,fingerprint,&result)?;
            tx.execute("DELETE FROM vault_approval_intents WHERE operation_id=?1", [operation])?;
            Ok(rule)
        })
    }
}

fn pending_binding(db: &Connection, operation: &str, fingerprint: &str) -> Result<Option<Value>> {
    let binding: Option<String> = db
        .query_row(
            "SELECT binding FROM vault_approval_intents WHERE operation_id=?1",
            [operation],
            |row| row.get(0),
        )
        .optional()?;
    binding
        .map(|binding| {
            let binding: Value = decode(&binding)?;
            if binding["fingerprint"] != fingerprint {
                return Err(RuleError::OperationConflict);
            }
            Ok(binding)
        })
        .transpose()
}

//! The configuration and generation barrier for all project memory consumers.

mod gate_queue;

use super::migration::{
    MemoryRootStatus, checked_path, device_directory, memory_root_status, read_small,
};
use crate::{ProjectError, atomic_write, is_valid_workspace_id, now_iso, parse_iso_ms, sha256_hex};
use gate_queue::{GateQueue, Mode, Permit};
use peer_store::{DirectoryLock, StoreError, memory_migration_io::MemoryMigrationLock};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::{
    collections::BTreeMap,
    io::Write,
    path::{Path, PathBuf},
    thread,
    time::{Duration, Instant},
};

const LIMIT: u64 = 4 * 1024 * 1024;
const TIMEOUT: Duration = Duration::from_millis(2500);
const OS_LOCK_TIMEOUT: Duration = Duration::from_millis(750);
const MISSING: &str = "missing";
const UNAVAILABLE: &str = "unavailable";

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RootStatus {
    pub status: &'static str,
    pub read_only: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EffectiveMemoryPolicy {
    pub workspace_id: String,
    pub settings_revision: String,
    pub profile_revision: String,
    pub policy_epoch: u64,
    pub global_enabled: Option<bool>,
    pub project_enabled: Option<bool>,
    pub raw_auto_curate: Option<bool>,
    pub raw_learn_preferences: Option<bool>,
    pub use_memory: bool,
    pub collect_episodes: bool,
    pub auto_curate: bool,
    pub learn_preferences: bool,
    pub reason_codes: Vec<&'static str>,
    pub root_status: RootStatus,
    #[serde(skip)]
    pub(super) collection_since_ms: i64,
}

impl EffectiveMemoryPolicy {
    pub fn allows_legacy_read(&self) -> bool {
        self.use_memory && !self.root_status.read_only
    }

    pub fn allows_collection(&self) -> bool {
        self.collect_episodes && super::proposal::available(self)
    }

    pub fn allows_curation(&self) -> bool {
        self.auto_curate && super::proposal::available(self)
    }

    pub fn admits_epoch(&self, epoch: u64) -> bool {
        self.allows_legacy_read() && self.policy_epoch == epoch
    }

    pub fn rejection(&self) -> Value {
        json!({
            "ok": false,
            "code": "memory_disabled",
            "reasonCodes": self.reason_codes,
            "policyEpoch": self.policy_epoch,
        })
    }
}

/// Device-side source metadata. Missing denotes a pre-policy row.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SourceAdmission {
    Blocked,
    ProjectOnly,
    All,
}

impl SourceAdmission {
    pub(crate) fn from_policy(policy: &EffectiveMemoryPolicy) -> Self {
        if !policy.allows_collection() {
            Self::Blocked
        } else if !policy.learn_preferences {
            Self::ProjectOnly
        } else {
            Self::All
        }
    }

    pub(crate) fn admits(
        stored: Option<Self>,
        created_at: &str,
        policy: &EffectiveMemoryPolicy,
    ) -> Option<Self> {
        if !policy.allows_collection() {
            return None;
        }
        match stored {
            Some(Self::Blocked) => None,
            Some(value) => Some(value),
            None if policy.collection_since_ms == 0
                || parse_iso_ms(created_at).is_some_and(|at| at > policy.collection_since_ms) =>
            {
                Some(Self::from_policy(policy))
            }
            None => None,
        }
    }
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PolicyPatch {
    #[serde(default, deserialize_with = "patch_bool", alias = "useMemory")]
    pub global_enabled: Option<bool>,
    #[serde(default, deserialize_with = "patch_bool", alias = "memoryEnabled")]
    pub project_enabled: Option<bool>,
    #[serde(default, deserialize_with = "patch_bool")]
    pub auto_curate: Option<bool>,
    #[serde(default, deserialize_with = "patch_bool")]
    pub learn_preferences: Option<bool>,
}

fn patch_bool<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<bool>, D::Error> {
    bool::deserialize(d).map(Some)
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PolicyRevisions {
    pub settings_revision: Option<String>,
    pub profile_revision: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CommitStatus {
    Unchanged,
    Applied,
    Conflict,
    Invalid,
    Failed,
    Unconfirmed,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AppliedPolicyReceipt {
    pub ok: bool,
    pub settings_revision: String,
    pub profile_revision: String,
    pub policy_epoch: u64,
    pub settings_commit: CommitStatus,
    pub profile_commit: CommitStatus,
    pub effective: EffectiveMemoryPolicy,
}

#[derive(Default, Deserialize, Serialize)]
struct Generation {
    fingerprint: String,
    epoch: u64,
    changed_at_ms: i64,
}

#[derive(Default, Deserialize, Serialize)]
struct Generations {
    epoch: u64,
    settings: Generation,
    workspaces: BTreeMap<String, Generation>,
}

struct Document {
    revision: String,
    object: Option<Map<String, Value>>,
}

impl Document {
    fn read(root: &Path, name: &str) -> Self {
        match checked_path(root, name).and_then(|path| read_small(&path, LIMIT)) {
            Ok(None) => Self {
                revision: MISSING.into(),
                object: Some(Map::new()),
            },
            Ok(Some(bytes)) => Self {
                revision: sha256_hex(&bytes),
                object: serde_json::from_slice(&bytes).ok(),
            },
            Err(_) => Self {
                revision: UNAVAILABLE.into(),
                object: None,
            },
        }
    }
}

fn explicit_bool(object: &Map<String, Value>, key: &str) -> Option<bool> {
    object.get(key).map_or(Some(true), Value::as_bool)
}

fn settings_switches(document: &Document) -> Option<[bool; 3]> {
    let Some(memory) = document.object.as_ref()?.get("memory") else {
        return Some([true; 3]);
    };
    let memory = memory.as_object()?;
    Some([
        explicit_bool(memory, "enabled")?,
        explicit_bool(memory, "autoCurate")?,
        explicit_bool(memory, "learnPreferences")?,
    ])
}

fn project_switch(document: &Document, workspace: &str) -> Option<bool> {
    let object = document.object.as_ref()?;
    if object
        .get("workspaceId")
        .is_some_and(|id| id.as_str() != Some(workspace))
    {
        return None;
    }
    explicit_bool(object, "memoryEnabled")
}

fn valid_scope(workspace: &str) -> bool {
    if !is_valid_workspace_id(workspace) || workspace.contains(':') || workspace.ends_with('.') {
        return false;
    }
    let stem = workspace
        .split('.')
        .next()
        .unwrap_or("")
        .to_ascii_uppercase();
    !matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        && !((stem.starts_with("COM") || stem.starts_with("LPT"))
            && stem.len() == 4
            && stem.as_bytes()[3].is_ascii_digit())
}

fn profile_name(workspace: &str) -> String {
    format!("projects/{workspace}/profile.json")
}

pub struct PolicyGate {
    root: PathBuf,
    directory: PathBuf,
    // Drop the OS lock before admitting the next local holder.
    lock: MemoryMigrationLock,
    permit: Permit,
}

impl PolicyGate {
    fn acquire_mode(root: &Path, mode: Mode, deadline: Instant) -> Result<Self, ProjectError> {
        let unavailable = || ProjectError::code("memory_policy_unavailable");
        let directory = device_directory(root, "project-runtime/memory-policy")?;
        let permit = GateQueue::for_directory(&directory)
            .map_err(|_| unavailable())?
            .acquire(mode, deadline)
            .ok_or_else(unavailable)?;
        let lock_directory = match mode {
            Mode::Read => MemoryMigrationLock::acquire_shared,
            Mode::Write => MemoryMigrationLock::acquire,
        };
        // Local queue contention gets more room. Keep a competing process's
        // lock on the existing fail-closed budget within that overall deadline.
        let deadline = deadline.min(Instant::now() + OS_LOCK_TIMEOUT);
        let lock = loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err(unavailable());
            }
            match lock_directory(&directory) {
                Ok(lock) => break lock,
                Err(StoreError::LockBusy) => thread::sleep(remaining.min(Duration::from_millis(3))),
                Err(_) => return Err(unavailable()),
            }
        };
        lock.check(&directory)?;
        Ok(Self {
            root: root.to_owned(),
            directory,
            lock,
            permit,
        })
    }

    pub(super) fn evaluate(&self, workspace: &str) -> Result<EffectiveMemoryPolicy, ProjectError> {
        self.evaluate_mode(workspace)?
            .ok_or_else(|| ProjectError::code("memory_policy_unavailable"))
    }

    fn evaluate_mode(
        &self,
        workspace: &str,
    ) -> Result<Option<EffectiveMemoryPolicy>, ProjectError> {
        if !valid_scope(workspace) {
            return Err(ProjectError::code("invalid_memory_scope"));
        }
        self.lock.check(&self.directory)?;
        let (policy, generations, before, file) = Self::snapshot(&self.root, workspace)?;
        if generations.epoch != before {
            if self.permit.mode == Mode::Read {
                return Ok(None);
            }
            let bytes = serde_json::to_vec(&generations)
                .map_err(|_| ProjectError::code("memory_policy_unavailable"))?;
            if bytes.len() as u64 > LIMIT {
                return Err(ProjectError::code("memory_policy_unavailable"));
            }
            atomic_write(&file, &bytes)?;
            peer_store::memory_migration_io::sync_memory_directory(&self.directory)
                .map_err(|_| ProjectError::code("memory_policy_unavailable"))?;
        }
        Ok(Some(policy))
    }

    /// Advisory only. Never persist policy observations or authorize work here.
    pub(crate) fn preview(
        root: &Path,
        workspace: &str,
    ) -> Result<EffectiveMemoryPolicy, ProjectError> {
        if !valid_scope(workspace) {
            return Err(ProjectError::code("invalid_memory_scope"));
        }
        Ok(Self::snapshot(root, workspace)?.0)
    }

    fn snapshot(
        root: &Path,
        workspace: &str,
    ) -> Result<(EffectiveMemoryPolicy, Generations, u64, PathBuf), ProjectError> {
        let mut policy = inspect_memory_policy(root, workspace);
        let file = checked_path(root, "project-runtime/memory-policy/generations.json")?;
        let mut generations: Generations = read_small(&file, LIMIT)?
            .map(|bytes| serde_json::from_slice(&bytes))
            .transpose()
            .map_err(|_| ProjectError::code("memory_policy_unavailable"))?
            .unwrap_or_default();
        let before = generations.epoch;
        // Full content revisions detect outside edits and invalidate receipts as well as tokens.
        let global_fingerprint = policy.settings_revision.clone();
        let project_fingerprint =
            format!("{}:{}", policy.profile_revision, policy.root_status.status);
        let at_ms = parse_iso_ms(&now_iso()).unwrap_or(0);
        let settings = &mut generations.settings;
        observe(settings, &mut generations.epoch, global_fingerprint, at_ms);
        let project = generations
            .workspaces
            .entry(workspace.to_owned())
            .or_default();
        observe(project, &mut generations.epoch, project_fingerprint, at_ms);
        policy.policy_epoch = settings.epoch.max(project.epoch);
        policy.collection_since_ms = settings.changed_at_ms.max(project.changed_at_ms);
        Ok((policy, generations, before, file))
    }

    /// The caller keeps this gate through a synchronous effect or transport initiation.
    pub fn open(
        root: &Path,
        workspace: &str,
    ) -> Result<(Self, EffectiveMemoryPolicy), ProjectError> {
        if !valid_scope(workspace) {
            return Err(ProjectError::code("invalid_memory_scope"));
        }
        let gate = Self::acquire_mode(root, Mode::Write, Instant::now() + TIMEOUT)?;
        let policy = gate.evaluate(workspace)?;
        Ok((gate, policy))
    }

    /// A stable generation lets management projections coexist while holding
    /// the same barrier against policy writes. Only a new observation needs
    /// the exclusive gate; re-evaluate under the shared guard before reading.
    pub fn open_read(
        root: &Path,
        workspace: &str,
    ) -> Result<(Self, EffectiveMemoryPolicy), ProjectError> {
        let (gate, policy, _) = Self::open_read_scopes(root, workspace, &[])?;
        Ok((gate, policy))
    }

    /// Observe the owner and each legacy search scope under one shared guard.
    /// Record cold revisions together before opening any corpus, then retry
    /// the shared snapshot. Invalid secondary scopes are omitted.
    pub(super) fn open_read_scopes(
        root: &Path,
        workspace: &str,
        others: &[String],
    ) -> Result<(Self, EffectiveMemoryPolicy, Vec<EffectiveMemoryPolicy>), ProjectError> {
        if !valid_scope(workspace) {
            return Err(ProjectError::code("invalid_memory_scope"));
        }
        let deadline = Instant::now() + TIMEOUT;
        loop {
            let gate = Self::acquire_mode(root, Mode::Read, deadline)?;
            let policy = gate.evaluate_mode(workspace)?;
            let mut needs_observation = Vec::new();
            let mut additional = Vec::new();
            if let Some(policy) = policy {
                if policy.allows_legacy_read() {
                    for scope in others.iter().map(String::as_str) {
                        match gate.evaluate_mode(scope) {
                            Ok(Some(policy)) if policy.allows_legacy_read() => {
                                additional.push(policy)
                            }
                            Ok(None) => needs_observation.push(scope),
                            _ => {}
                        }
                    }
                }
                if needs_observation.is_empty() {
                    return Ok((gate, policy, additional));
                }
            } else {
                needs_observation.push(workspace);
            }
            drop(gate);
            let writer = Self::acquire_mode(root, Mode::Write, deadline)?;
            for scope in needs_observation {
                writer.evaluate(scope)?;
            }
        }
    }
}

fn observe(generation: &mut Generation, clock: &mut u64, fingerprint: String, at_ms: i64) {
    if generation.fingerprint != fingerprint {
        // Initial observation must admit already-authorized legacy sources.
        if generation.epoch != 0 {
            generation.changed_at_ms = at_ms;
        }
        *clock += 1;
        generation.epoch = *clock;
        generation.fingerprint = fingerprint;
    }
}

fn combine(
    workspace: &str,
    settings_revision: String,
    profile_revision: String,
    global: Option<[bool; 3]>,
    project: Option<bool>,
    status: MemoryRootStatus,
) -> EffectiveMemoryPolicy {
    let [global_enabled, raw_auto_curate, raw_learn_preferences] =
        global.map_or([None; 3], |values| values.map(Some));
    let mut reason_codes = Vec::new();
    if global.is_none() {
        reason_codes.push("invalid_memory_settings");
    }
    if project.is_none() {
        reason_codes.push("invalid_memory_profile");
    }
    if global_enabled == Some(false) {
        reason_codes.push("global_memory_disabled");
    }
    if project == Some(false) {
        reason_codes.push("project_memory_disabled");
    }
    if raw_auto_curate == Some(false) {
        reason_codes.push("auto_curate_disabled");
    }
    if raw_learn_preferences == Some(false) {
        reason_codes.push("learn_preferences_disabled");
    }
    let read_only = status != MemoryRootStatus::Legacy;
    if read_only {
        reason_codes.push(status.code());
    }
    let use_memory = global_enabled == Some(true) && project == Some(true);
    let auto_curate = use_memory && raw_auto_curate == Some(true);
    EffectiveMemoryPolicy {
        workspace_id: workspace.into(),
        settings_revision,
        profile_revision,
        policy_epoch: 0,
        global_enabled,
        project_enabled: project,
        raw_auto_curate,
        raw_learn_preferences,
        use_memory,
        collect_episodes: auto_curate,
        auto_curate,
        learn_preferences: auto_curate && raw_learn_preferences == Some(true),
        reason_codes,
        root_status: RootStatus {
            status: status.code(),
            read_only,
        },
        collection_since_ms: 0,
    }
}

fn closed(root: &Path, workspace: &str, code: &'static str) -> EffectiveMemoryPolicy {
    let mut policy = combine(
        workspace,
        UNAVAILABLE.into(),
        UNAVAILABLE.into(),
        None,
        None,
        memory_root_status(root),
    );
    policy.reason_codes = vec![code];
    policy
}

pub(crate) fn known_policy_scope(root: &Path, workspace: &str) -> bool {
    if !valid_scope(workspace) {
        return false;
    }
    let exists = match checked_path(root, &profile_name(workspace)) {
        Ok(path) => match std::fs::symlink_metadata(path) {
            Ok(_) => true,
            Err(error) => error.kind() != std::io::ErrorKind::NotFound,
        },
        Err(_) => true,
    };
    exists
        || crate::ProjectRegistry::new(root)
            .diagnostic_snapshot()
            .is_ok_and(|entries| entries.iter().any(|entry| entry.workspace_id == workspace))
}

pub(crate) fn unknown_scope(root: &Path, workspace: &str) -> EffectiveMemoryPolicy {
    closed(root, workspace, "invalid_memory_scope")
}

pub(crate) fn inspect_memory_policy(root: &Path, workspace: &str) -> EffectiveMemoryPolicy {
    let settings = Document::read(root, "settings.json");
    let profile = Document::read(root, &profile_name(workspace));
    let global = settings_switches(&settings);
    let project = project_switch(&profile, workspace);
    combine(
        workspace,
        settings.revision,
        profile.revision,
        global,
        project,
        memory_root_status(root),
    )
}

pub fn effective_memory_policy(root: &Path, workspace: &str) -> EffectiveMemoryPolicy {
    match PolicyGate::open_read(root, workspace) {
        Ok((_, policy)) => policy,
        Err(error) => closed(root, workspace, error.code),
    }
}

pub fn apply_memory_policy(
    root: &Path,
    workspace: &str,
    patch: &PolicyPatch,
    expected: &PolicyRevisions,
) -> AppliedPolicyReceipt {
    use CommitStatus::{Invalid, Unchanged};
    let settings = [
        ("enabled", patch.global_enabled),
        ("autoCurate", patch.auto_curate),
        ("learnPreferences", patch.learn_preferences),
    ];
    let profile = [("memoryEnabled", patch.project_enabled)];
    let change_settings = settings.iter().any(|(_, value)| value.is_some());
    let change_profile = patch.project_enabled.is_some();
    if !known_policy_scope(root, workspace) {
        let effective = unknown_scope(root, workspace);
        return AppliedPolicyReceipt {
            ok: false,
            settings_revision: effective.settings_revision.clone(),
            profile_revision: effective.profile_revision.clone(),
            policy_epoch: effective.policy_epoch,
            effective,
            settings_commit: if change_settings { Invalid } else { Unchanged },
            profile_commit: if change_profile { Invalid } else { Unchanged },
        };
    }
    let (settings_commit, profile_commit, effective) = match PolicyGate::open(root, workspace) {
        Ok((gate, before)) => {
            let settings_lock = change_settings.then(|| config_lock(root, "settings.json"));
            let profile_path = profile_name(workspace);
            let profile_lock = change_profile.then(|| config_lock(root, &profile_path));
            let settings_commit = match &settings_lock {
                None => Unchanged,
                _ if before.global_enabled.is_none() => Invalid,
                Some(Err(_)) => CommitStatus::Failed,
                Some(Ok(lock)) => commit_document(
                    lock,
                    root,
                    "settings.json",
                    expected.settings_revision.as_deref(),
                    &settings,
                    true,
                ),
            };
            let profile_commit = match &profile_lock {
                None => Unchanged,
                _ if before.project_enabled.is_none() => Invalid,
                Some(Err(_)) => CommitStatus::Failed,
                Some(Ok(lock)) => commit_document(
                    lock,
                    root,
                    &profile_path,
                    expected.profile_revision.as_deref(),
                    &profile,
                    false,
                ),
            };
            let effective = gate
                .evaluate(workspace)
                .unwrap_or_else(|error| closed(root, workspace, error.code));
            (settings_commit, profile_commit, effective)
        }
        Err(error) => (
            if change_settings {
                CommitStatus::Failed
            } else {
                Unchanged
            },
            if change_profile {
                CommitStatus::Failed
            } else {
                Unchanged
            },
            closed(root, workspace, error.code),
        ),
    };
    let completed = |status| matches!(status, Unchanged | CommitStatus::Applied);
    AppliedPolicyReceipt {
        ok: effective.policy_epoch != 0 && completed(settings_commit) && completed(profile_commit),
        settings_revision: effective.settings_revision.clone(),
        profile_revision: effective.profile_revision.clone(),
        policy_epoch: effective.policy_epoch,
        effective,
        settings_commit,
        profile_commit,
    }
}

fn config_lock(root: &Path, name: &str) -> Result<DirectoryLock, ProjectError> {
    let path = checked_path(root, name)?;
    if name == "settings.json" {
        return Ok(DirectoryLock::acquire_settings(root, TIMEOUT)?);
    }
    Ok(DirectoryLock::acquire(&path, TIMEOUT, None)?)
}

fn commit_document(
    lock: &DirectoryLock,
    root: &Path,
    name: &str,
    expected: Option<&str>,
    update: &[(&str, Option<bool>)],
    settings: bool,
) -> CommitStatus {
    use CommitStatus::*;
    let Ok(path) = checked_path(root, name) else {
        return Invalid;
    };
    let current = Document::read(root, name);
    if expected != Some(&current.revision) {
        return Conflict;
    }
    if settings {
        if settings_switches(&current).is_none() {
            return Invalid;
        }
    } else if path
        .parent()
        .and_then(Path::file_name)
        .and_then(|name| name.to_str())
        .is_none_or(|workspace| project_switch(&current, workspace).is_none())
    {
        return Invalid;
    }
    let Some(mut document) = current.object else {
        return Invalid;
    };
    let target = if settings {
        let memory = document.entry("memory").or_insert_with(|| json!({}));
        let Some(object) = memory.as_object_mut() else {
            return Invalid;
        };
        object
    } else {
        // A policy mutation must not create an unbound or archived Bot profile.
        if current.revision == MISSING
            || document.get("status").and_then(Value::as_str) == Some("archived")
        {
            return Invalid;
        }
        &mut document
    };
    for (key, value) in update {
        if let Some(value) = value {
            target.insert((*key).into(), Value::Bool(*value));
        }
    }
    let Ok(bytes) = serde_json::to_vec_pretty(&document) else {
        return Failed;
    };
    if bytes.len() as u64 > LIMIT {
        return Failed;
    }
    let parent = path.parent().expect("configuration parent");
    let Ok(mut draft) = tempfile::NamedTempFile::new_in(parent) else {
        return Failed;
    };
    if draft
        .write_all(&bytes)
        .and_then(|_| draft.as_file().sync_all())
        .is_err()
        || lock.check_owned().is_err()
    {
        return Failed;
    }
    if Document::read(root, name).revision != current.revision {
        return Conflict;
    }
    let published = if current.revision == MISSING {
        draft.persist_noclobber(&path)
    } else {
        draft.persist(&path)
    };
    if let Err(error) = published {
        return if error.error.kind() == std::io::ErrorKind::AlreadyExists {
            Conflict
        } else {
            Failed
        };
    }
    if Document::read(root, name).revision != sha256_hex(&bytes)
        || peer_store::memory_migration_io::sync_memory_directory(
            path.parent().expect("configuration parent"),
        )
        .is_err()
    {
        return Unconfirmed;
    }
    Applied
}

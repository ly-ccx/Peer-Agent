//! Device-local, non-exportable authority initialization progress, import
//! provenance marker, post-migration witnesses, pinned home resolution, and
//! read-only legacy settings parsing (ADR 101 §4.2–§4.3, ADR 146, ADR 181,
//! #818 e13707).
//!
//! Invariants:
//! - `project-runtime/bot-access-init.json` NEVER stores any `accessLevel` and
//!   NEVER acts as a second permission authority.
//! - Normal reads NEVER create, modify, or backfill `bot-access-init.json` or
//!   consume `bot-access-imported.json`.
//! - Stable `data_home` symlink aliases are resolved once into a pinned
//!   physical root (`PinnedPolicyHome`); every protected subdirectory and file
//!   under that physical root strictly enforces non-symlink / `O_NOFOLLOW`,
//!   and alias retargeting is rejected with `VersionChanged`.
//! - Valid historical DBs without `authority_epoch` and without
//!   `bot-access-init.json` remain compatible; DBs WITH `authority_epoch` whose
//!   progress record disappeared, progress with missing/mismatched DB epoch, or
//!   device conflicts fail closed (`PolicyUnavailable`).
//! - Authorization-critical JSON files reject duplicate keys via
//!   `decode_unique_json` rather than silently adopting the last value.

use crate::{StoreError, durable_jsonl, files, platform, valid_id};
use peer_protocol::{JsonLimits, decode_unique_json};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::{self, Read},
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
    time::Instant,
};
use uuid::Uuid;

pub(super) const RUNTIME_DIR_NAME: &str = "project-runtime";
pub(super) const POLICY_DB_NAME: &str = "bot-access.sqlite";
pub(super) const PROGRESS_FILE_NAME: &str = "bot-access-init.json";
pub(super) const IMPORT_MARKER_FILE_NAME: &str = "bot-access-imported.json";
pub(super) const AUTHORITY_EPOCH_META_KEY: &str = "authority_epoch";

const MAX_PROGRESS_BYTES: u64 = 65_536;
const MAX_IMPORT_MARKER_BYTES: u64 = 262_144;
const MAX_REGISTRY_BYTES: u64 = 16 * 1024 * 1024;
const MAX_BOOTSTRAP_BYTES: u64 = 4_096;
const MAX_DEVICE_ID_BYTES: u64 = 4_096;
const MAX_GLOBAL_OWNER_MARKER_BYTES: u64 = 256;
pub(super) const MAX_FROZEN_SUBJECTS: usize = 4_096;

pub(super) type DirId = (u64, u64);

/// Pinned physical root for a `PolicyStore` operation.
///
/// Allows a stable symlink alias for `data_home` itself while strictly pinning
/// its physical `(dev, ino)` directory identity so all protected subdirectories
/// and files (`project-runtime`, `projects`, `projects/<ws>`, `global-workspace`,
/// `bot-access.sqlite`, `bot-access-init.json`, `bot-access-imported.json`,
/// `device-identity.json`, `profile.json`, `registry.json`, `settings.json`)
/// are checked directly under one physical root without following symlinks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct PinnedPolicyHome {
    pub logical: PathBuf,
    pub physical: PathBuf,
    pub home_id: (u64, u64),
    pub home_is_symlink: bool,
}

impl PinnedPolicyHome {
    /// Resolves `home` if present. Returns `Ok(None)` only when `home` genuinely
    /// does not exist (`NotFound` on `symlink_metadata`); a dangling symlink or
    /// non-directory fails closed with `PolicyUnavailable`.
    pub(super) fn resolve(home: &Path) -> Result<Option<Self>, StoreError> {
        let meta = match fs::symlink_metadata(home) {
            Ok(meta) => meta,
            Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(_) => return Err(StoreError::PolicyUnavailable),
        };
        let home_is_symlink = is_symlink_or_reparse(&meta);
        if !home_is_symlink && !meta.is_dir() {
            return Err(StoreError::PolicyUnavailable);
        }
        let physical = fs::canonicalize(home).map_err(|_| StoreError::PolicyUnavailable)?;
        let phys_meta =
            fs::symlink_metadata(&physical).map_err(|_| StoreError::PolicyUnavailable)?;
        if is_symlink_or_reparse(&phys_meta) || !phys_meta.is_dir() {
            return Err(StoreError::PolicyUnavailable);
        }
        let home_id =
            platform::path_dev_ino(&physical).map_err(|_| StoreError::PolicyUnavailable)?;
        Ok(Some(Self {
            logical: home.to_path_buf(),
            physical,
            home_id,
            home_is_symlink,
        }))
    }

    pub(super) fn resolve_existing(home: &Path) -> Result<Self, StoreError> {
        Self::resolve(home)?.ok_or(StoreError::PolicyUnavailable)
    }

    /// Re-verifies that `self.logical` still resolves to the exact same pinned
    /// physical directory `(dev, ino)` and canonical path. Any retargeting or
    /// replacement fails with `VersionChanged`.
    pub(super) fn check_current(&self) -> Result<(), StoreError> {
        let current = fs::canonicalize(&self.logical).map_err(|_| StoreError::VersionChanged)?;
        let current_id =
            platform::path_dev_ino(&current).map_err(|_| StoreError::VersionChanged)?;
        if current != self.physical || current_id != self.home_id {
            return Err(StoreError::VersionChanged);
        }
        Ok(())
    }

    /// Verifies a direct protected subdirectory under `self.physical` without
    /// following symlinks or Windows reparse points.
    pub(super) fn verified_subdir(
        &self,
        rel: &str,
    ) -> Result<Option<(PathBuf, DirId)>, StoreError> {
        let path = self.physical.join(rel);
        match fs::symlink_metadata(&path) {
            Ok(meta) if !is_symlink_or_reparse(&meta) && meta.is_dir() => {
                let id =
                    platform::path_dev_ino(&path).map_err(|_| StoreError::PolicyUnavailable)?;
                Ok(Some((path, id)))
            }
            Ok(_) => Err(StoreError::PolicyUnavailable),
            Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(_) => Err(StoreError::PolicyUnavailable),
        }
    }

    pub(super) fn check_subdir_identity(
        &self,
        rel: &str,
        expected: (u64, u64),
    ) -> Result<(), StoreError> {
        match self.verified_subdir(rel) {
            Ok(Some((_, id))) if id == expected => Ok(()),
            _ => Err(StoreError::VersionChanged),
        }
    }

    /// Verifies both `<physical>/projects` and `<physical>/projects/<workspace_id>`
    /// directly without following symlinks/reparse points.
    pub(super) fn verified_project_dir(
        &self,
        workspace_id: &str,
    ) -> Result<Option<(PathBuf, DirId, DirId)>, StoreError> {
        let Some((projects_dir, projects_id)) = self.verified_subdir("projects")? else {
            return Ok(None);
        };
        let ws_dir = projects_dir.join(workspace_id);
        match fs::symlink_metadata(&ws_dir) {
            Ok(meta) if !is_symlink_or_reparse(&meta) && meta.is_dir() => {
                let ws_id =
                    platform::path_dev_ino(&ws_dir).map_err(|_| StoreError::PolicyUnavailable)?;
                Ok(Some((ws_dir, projects_id, ws_id)))
            }
            Ok(_) => Err(StoreError::PolicyUnavailable),
            Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(_) => Err(StoreError::PolicyUnavailable),
        }
    }

    pub(super) fn check_project_dir_identity(
        &self,
        workspace_id: &str,
        expected_projects: (u64, u64),
        expected_ws: (u64, u64),
    ) -> Result<(), StoreError> {
        match self.verified_project_dir(workspace_id) {
            Ok(Some((_, projects_id, ws_id)))
                if projects_id == expected_projects && ws_id == expected_ws =>
            {
                Ok(())
            }
            _ => Err(StoreError::VersionChanged),
        }
    }
}
/// Exact subject pair captured for a formal import batch.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ImportSubject {
    pub workspace_id: String,
    pub conversation_id: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum ProgressState {
    Preparing,
    Committed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum InitKind {
    FreshEmpty,
    LegacyUpgrade,
    FormalImport,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct InitProgress {
    pub schema_version: u32,
    pub state: ProgressState,
    pub authority_epoch: String,
    pub init_kind: InitKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub import_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device_id: Option<String>,
    pub frozen_workspace_ids: Vec<String>,
    pub prepared_at: String,
    pub committed_at: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum ImportMarkerState {
    Pending,
    Consumed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct ImportMarker {
    pub schema_version: u32,
    pub imported_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state: Option<ImportMarkerState>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub import_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub imported_subjects: Option<Vec<ImportSubject>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub consumed_by_epoch: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct GlobalBootstrapJournal {
    pub workspace_id: String,
    pub conversation_id: String,
    #[serde(default)]
    #[allow(dead_code)]
    pub created: bool,
    #[serde(default)]
    pub complete: bool,
}

#[derive(Debug, Clone, Default)]
pub(super) struct RegistrySnapshot {
    pub workspace_ids: BTreeSet<String>,
    pub real_paths: BTreeMap<String, String>,
}

pub(super) fn is_uuid_v4_canonical(value: &str) -> bool {
    Uuid::parse_str(value).is_ok_and(|uuid| {
        uuid.get_version() == Some(uuid::Version::Random)
            && uuid.get_variant() == uuid::Variant::RFC4122
            && uuid.to_string() == value
    })
}

pub(super) fn is_symlink_or_reparse(meta: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        meta.file_type().is_symlink() || platform::is_reparse_point(meta)
    }
    #[cfg(not(windows))]
    {
        meta.file_type().is_symlink()
    }
}

pub(super) fn read_bounded_nofollow(path: &Path, max: u64) -> Result<Option<Vec<u8>>, StoreError> {
    let Some((file, before)) = files::open(path, max).map_err(|err| match err {
        StoreError::VersionChanged => StoreError::VersionChanged,
        _ => StoreError::PolicyUnavailable,
    })?
    else {
        return Ok(None);
    };
    let mut bytes = Vec::with_capacity(before.size as usize);
    file.take(max.saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(|_| StoreError::PolicyUnavailable)?;
    if bytes.len() as u64 != before.size
        || files::raw_identity(path).map_err(|_| StoreError::PolicyUnavailable)? != Some(before)
    {
        return Err(StoreError::VersionChanged);
    }
    Ok(Some(bytes))
}

/// Decodes authorization-critical JSON rejecting duplicate keys everywhere.
pub(super) fn decode_unique_object(bytes: &[u8], max_bytes: usize) -> Result<Value, StoreError> {
    let decoded = decode_unique_json(
        bytes,
        JsonLimits {
            bytes: max_bytes,
            nodes: 65_536,
            depth: 64,
            string_bytes: max_bytes,
        },
    )
    .map_err(|_| StoreError::PolicyUnavailable)?;
    if !decoded.value.is_object() {
        return Err(StoreError::PolicyUnavailable);
    }
    Ok(decoded.value)
}

fn decode_unique_typed<T: for<'de> Deserialize<'de>>(
    bytes: &[u8],
    max_bytes: usize,
) -> Result<T, StoreError> {
    let value = decode_unique_object(bytes, max_bytes)?;
    serde_json::from_value(value).map_err(|_| StoreError::PolicyUnavailable)
}

impl InitProgress {
    pub(super) fn validate(&self) -> Result<(), StoreError> {
        if self.schema_version != 1
            || !is_uuid_v4_canonical(&self.authority_epoch)
            || self.prepared_at.is_empty()
            || self.prepared_at.len() > 1024
            || self.frozen_workspace_ids.len() > MAX_FROZEN_SUBJECTS
        {
            return Err(StoreError::PolicyUnavailable);
        }
        if let Some(ref device_id) = self.device_id
            && (device_id.is_empty() || device_id.len() > 256)
        {
            return Err(StoreError::PolicyUnavailable);
        }
        match self.init_kind {
            InitKind::FormalImport => {
                if self
                    .import_id
                    .as_deref()
                    .is_none_or(|id| !is_uuid_v4_canonical(id))
                {
                    return Err(StoreError::PolicyUnavailable);
                }
            }
            InitKind::FreshEmpty | InitKind::LegacyUpgrade => {
                if self.import_id.is_some() {
                    return Err(StoreError::PolicyUnavailable);
                }
            }
        }
        match self.state {
            ProgressState::Preparing => {
                if self.committed_at.is_some() {
                    return Err(StoreError::PolicyUnavailable);
                }
            }
            ProgressState::Committed => {
                if self
                    .committed_at
                    .as_deref()
                    .is_none_or(|ts| ts.is_empty() || ts.len() > 1024)
                {
                    return Err(StoreError::PolicyUnavailable);
                }
            }
        }
        let mut prev: Option<&str> = None;
        for id in &self.frozen_workspace_ids {
            if !valid_id(id, true) || prev.is_some_and(|p| p >= id.as_str()) {
                return Err(StoreError::PolicyUnavailable);
            }
            prev = Some(id.as_str());
        }
        if self.init_kind == InitKind::FreshEmpty && !self.frozen_workspace_ids.is_empty() {
            return Err(StoreError::PolicyUnavailable);
        }
        Ok(())
    }
}

impl ImportMarker {
    pub(super) fn validate(&self) -> Result<(), StoreError> {
        if self.schema_version != 1 || self.imported_at.is_empty() || self.imported_at.len() > 1024
        {
            return Err(StoreError::PolicyUnavailable);
        }
        match (&self.import_id, &self.imported_subjects) {
            (None, None) => {
                if self.state.is_some() || self.consumed_by_epoch.is_some() {
                    return Err(StoreError::PolicyUnavailable);
                }
                Ok(())
            }
            (Some(import_id), Some(subjects)) => {
                if !is_uuid_v4_canonical(import_id) || subjects.len() > MAX_FROZEN_SUBJECTS {
                    return Err(StoreError::PolicyUnavailable);
                }
                match self.state {
                    None | Some(ImportMarkerState::Pending) => {
                        if self.consumed_by_epoch.is_some() {
                            return Err(StoreError::PolicyUnavailable);
                        }
                    }
                    Some(ImportMarkerState::Consumed) => {
                        if self
                            .consumed_by_epoch
                            .as_deref()
                            .is_none_or(|ep| !is_uuid_v4_canonical(ep))
                        {
                            return Err(StoreError::PolicyUnavailable);
                        }
                    }
                }
                let mut seen = BTreeSet::new();
                for subject in subjects {
                    if !valid_id(&subject.workspace_id, true)
                        || !valid_id(&subject.conversation_id, false)
                        || !seen.insert(subject.workspace_id.as_str())
                    {
                        return Err(StoreError::PolicyUnavailable);
                    }
                }
                Ok(())
            }
            _ => Err(StoreError::PolicyUnavailable),
        }
    }
}

pub(super) fn read_progress_pinned(
    pinned: &PinnedPolicyHome,
) -> Result<Option<InitProgress>, StoreError> {
    let Some((runtime_dir, _)) = pinned.verified_subdir(RUNTIME_DIR_NAME)? else {
        return Ok(None);
    };
    let path = runtime_dir.join(PROGRESS_FILE_NAME);
    let Some(bytes) = read_bounded_nofollow(&path, MAX_PROGRESS_BYTES)? else {
        return Ok(None);
    };
    let progress: InitProgress = decode_unique_typed(&bytes, MAX_PROGRESS_BYTES as usize)?;
    progress.validate()?;
    Ok(Some(progress))
}

/// Strictly reads `<physical_home>/device-identity.json` without following
/// symlinks and without swallowing errors.
///
/// - File genuinely absent (`NotFound`) -> `Ok(None)`
/// - Symlink, read error, oversized, corrupt JSON, duplicate keys, non-object,
///   or missing/invalid `deviceId` -> `Err(StoreError::PolicyUnavailable)`
pub(super) fn read_device_id_strict(
    pinned: &PinnedPolicyHome,
) -> Result<Option<String>, StoreError> {
    let path = pinned.physical.join("device-identity.json");
    let Some(bytes) = read_bounded_nofollow(&path, MAX_DEVICE_ID_BYTES)? else {
        return Ok(None);
    };
    let val = decode_unique_object(&bytes, MAX_DEVICE_ID_BYTES as usize)?;
    let Some(id) = val
        .get("deviceId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty() && s.len() <= 256)
    else {
        return Err(StoreError::PolicyUnavailable);
    };
    Ok(Some(id.to_owned()))
}

/// 5-state device evidence check on the pinned physical root:
/// 1. `device-identity.json` symlink/corrupt/duplicate-key/unreadable -> `PolicyUnavailable`
/// 2. `Some(recorded)` vs `Some(current)` mismatch -> `PolicyUnavailable`
/// 3. `Some(recorded)` vs `None` (vanished local device file) -> `PolicyUnavailable`
/// 4. `Some(recorded)` == `Some(current)` -> `Ok(())`
/// 5. `None` (initialized before lazy `device-identity.json` creation) -> `Ok(())`
pub(super) fn verify_device_binding(
    pinned: &PinnedPolicyHome,
    recorded_device_id: Option<&str>,
) -> Result<(), StoreError> {
    let current = read_device_id_strict(pinned)?;
    match (recorded_device_id, current.as_deref()) {
        (Some(recorded), Some(cur)) if recorded == cur => Ok(()),
        (Some(_), _) => Err(StoreError::PolicyUnavailable),
        (None, _) => Ok(()),
    }
}

/// Bind the whole initialization attempt, including its phase, to one observation.
/// A committed database may outlive a crash before the final progress rename.
/// Only that exact preparation can advance, never the reverse.
pub(super) struct ProgressWitness(std::cell::RefCell<Option<InitProgress>>);

impl ProgressWitness {
    pub(super) fn capture(home: &PinnedPolicyHome) -> Result<Self, StoreError> {
        Ok(Self(std::cell::RefCell::new(read_progress_pinned(home)?)))
    }

    pub(super) fn check(&self, home: &PinnedPolicyHome) -> Result<(), StoreError> {
        let now = read_progress_pinned(home)?;
        let mut previous = self.0.borrow_mut();
        if now == *previous {
            return Ok(());
        }
        if let (Some(before), Some(after)) = (previous.as_ref(), now.as_ref())
            && before.state == ProgressState::Preparing
            && after.state == ProgressState::Committed
        {
            let mut expected = before.clone();
            expected.state = ProgressState::Committed;
            expected.committed_at.clone_from(&after.committed_at);
            if *after == expected {
                *previous = now;
                return Ok(());
            }
        }
        Err(StoreError::PolicyUnavailable)
    }
}

/// Verifies the 2x2 correspondence between `bot-access.sqlite`'s
/// `access_meta('authority_epoch')` and `project-runtime/bot-access-init.json`,
/// plus device binding on the exact same pinned physical root.
///
/// - `(None, None)` => valid historical DB predating progress tracking.
/// - `(Some(e), Some(p))` with `p.authority_epoch == e` AND valid device
///   binding => valid post-#818 DB (`Committed`, or Phase-2-committed
///   `Preparing` awaiting Phase 3).
/// - Any missing-progress-with-epoch, missing-epoch-with-progress, mismatch,
///   device conflict, symlink, or corrupt progress/device file => fail-closed
///   `PolicyUnavailable`.
pub(super) fn verify_progress_for_db(
    pinned: &PinnedPolicyHome,
    db_epoch: Option<&str>,
) -> Result<(), StoreError> {
    if let Some(ep) = db_epoch
        && !is_uuid_v4_canonical(ep)
    {
        return Err(StoreError::PolicyUnavailable);
    }
    let progress = read_progress_pinned(pinned)?;
    match (db_epoch, progress) {
        (None, None) => {
            pinned.check_current()?;
            Ok(())
        }
        (Some(db_ep), Some(p)) if p.authority_epoch == db_ep => {
            verify_device_binding(pinned, p.device_id.as_deref())?;
            pinned.check_current()?;
            Ok(())
        }
        _ => Err(StoreError::PolicyUnavailable),
    }
}

pub(super) fn read_import_marker_pinned(
    pinned: &PinnedPolicyHome,
) -> Result<Option<ImportMarker>, StoreError> {
    let Some((runtime_dir, _)) = pinned.verified_subdir(RUNTIME_DIR_NAME)? else {
        return Ok(None);
    };
    let path = runtime_dir.join(IMPORT_MARKER_FILE_NAME);
    let Some(bytes) = read_bounded_nofollow(&path, MAX_IMPORT_MARKER_BYTES)? else {
        return Ok(None);
    };
    let marker: ImportMarker = decode_unique_typed(&bytes, MAX_IMPORT_MARKER_BYTES as usize)?;
    marker.validate()?;
    Ok(Some(marker))
}

pub(super) fn read_registry_snapshot_strict(
    pinned: &PinnedPolicyHome,
) -> Result<Option<RegistrySnapshot>, StoreError> {
    let Some((projects_dir, _)) = pinned.verified_subdir("projects")? else {
        return Ok(None);
    };
    let path = projects_dir.join("registry.json");
    let Some(bytes) = read_bounded_nofollow(&path, MAX_REGISTRY_BYTES)? else {
        return Ok(None);
    };
    let doc = decode_unique_object(&bytes, MAX_REGISTRY_BYTES as usize)?;
    if doc.get("schemaVersion").and_then(Value::as_i64) != Some(1) {
        return Err(StoreError::PolicyUnavailable);
    }
    let Some(entries) = doc.get("projects").and_then(Value::as_array) else {
        return Err(StoreError::PolicyUnavailable);
    };
    if entries.len() > MAX_FROZEN_SUBJECTS {
        return Err(StoreError::PolicyLimit);
    }
    let mut snapshot = RegistrySnapshot::default();
    let mut seen_paths = BTreeSet::new();
    for entry in entries {
        let Some(obj) = entry.as_object() else {
            return Err(StoreError::PolicyUnavailable);
        };
        let Some(ws) = obj
            .get("workspaceId")
            .and_then(Value::as_str)
            .filter(|id| valid_id(id, true))
        else {
            return Err(StoreError::PolicyUnavailable);
        };
        let Some(path_str) = obj
            .get("path")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        else {
            return Err(StoreError::PolicyUnavailable);
        };
        let Some(real_path_str) = obj
            .get("realPath")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        else {
            return Err(StoreError::PolicyUnavailable);
        };
        if obj
            .get("createdAt")
            .and_then(Value::as_str)
            .is_none_or(str::is_empty)
        {
            return Err(StoreError::PolicyUnavailable);
        }
        if !snapshot.workspace_ids.insert(ws.to_owned()) || !seen_paths.insert(path_str.to_owned())
        {
            return Err(StoreError::PolicyUnavailable);
        }
        snapshot
            .real_paths
            .insert(ws.to_owned(), real_path_str.to_owned());
    }
    Ok(Some(snapshot))
}

pub(super) fn read_global_bootstrap_journal(
    pinned: &PinnedPolicyHome,
) -> Result<Option<GlobalBootstrapJournal>, StoreError> {
    let Some((projects_dir, _)) = pinned.verified_subdir("projects")? else {
        return Ok(None);
    };
    let path = projects_dir.join("global-bot-bootstrap.json");
    let Some(bytes) = read_bounded_nofollow(&path, MAX_BOOTSTRAP_BYTES)? else {
        return Ok(None);
    };
    let record: GlobalBootstrapJournal = decode_unique_typed(&bytes, MAX_BOOTSTRAP_BYTES as usize)?;
    if !valid_id(&record.workspace_id, true) || record.conversation_id.is_empty() {
        return Err(StoreError::PolicyUnavailable);
    }
    Ok(Some(record))
}

/// Pair-verifies portable `projects/global-bot-bootstrap.json (complete=true)`
/// against device-local `<physical_home>/global-workspace/.peer-global-workspace`
/// (and `projects/registry.json` if present) per ADR 101 / ADR 146.
///
/// An unpaired portable `global-bot-bootstrap.json` alone does NOT prove a
/// prior local migration (returns `Ok(false)`).
pub(super) fn is_paired_global_bootstrap(
    pinned: &PinnedPolicyHome,
    record: &GlobalBootstrapJournal,
    registry: Option<&RegistrySnapshot>,
) -> Result<bool, StoreError> {
    if !record.complete {
        return Ok(false);
    }
    let Some((gw_dir, _)) = pinned.verified_subdir("global-workspace")? else {
        return Ok(false);
    };
    let owner_path = gw_dir.join(".peer-global-workspace");
    let Some(owner_bytes) = read_bounded_nofollow(&owner_path, MAX_GLOBAL_OWNER_MARKER_BYTES)?
    else {
        return Ok(false);
    };
    if owner_bytes != record.workspace_id.as_bytes() {
        return Err(StoreError::PolicyUnavailable);
    }
    if let Some(reg) = registry
        && let Some(reg_real_path) = reg.real_paths.get(&record.workspace_id)
    {
        let canonical_gw = fs::canonicalize(&gw_dir).map_err(|_| StoreError::PolicyUnavailable)?;
        let expected_path = Path::new(reg_real_path);
        if expected_path != canonical_gw
            && fs::canonicalize(expected_path).ok().as_deref() != Some(canonical_gw.as_path())
        {
            return Err(StoreError::PolicyUnavailable);
        }
    }
    Ok(true)
}

/// Checks one-way Class III-b post-migration witnesses that positively prove
/// `bot-access.sqlite` previously existed on this device.
/// Absence of witnesses NEVER proves "unmigrated".
pub(super) fn has_post_migration_witness(
    pinned: &PinnedPolicyHome,
    cancelled: Option<&AtomicBool>,
) -> Result<bool, StoreError> {
    let deadline = crate::ReadDeadline::after(super::vault_store::VAULT_READ_TIMEOUT);
    has_post_migration_witness_inner(pinned, cancelled, deadline, true)
}

fn has_post_migration_witness_inner(
    pinned: &PinnedPolicyHome,
    cancelled: Option<&AtomicBool>,
    deadline: Instant,
    include_vault: bool,
) -> Result<bool, StoreError> {
    if cancelled.is_some_and(|c| c.load(Ordering::Acquire)) {
        return Err(StoreError::Cancelled);
    }
    if Instant::now() >= deadline {
        return Err(StoreError::LockBusy);
    }
    let registry = read_registry_snapshot_strict(pinned)?;
    if let Some(record) = read_global_bootstrap_journal(pinned)?
        && is_paired_global_bootstrap(pinned, &record, registry.as_ref())?
    {
        return Ok(true);
    }
    let Some((runtime_dir, _)) = pinned.verified_subdir(RUNTIME_DIR_NAME)? else {
        return Ok(false);
    };
    if Instant::now() >= deadline {
        return Err(StoreError::LockBusy);
    }
    // 1. Orphan SQLite sidecars when main bot-access.sqlite is absent.
    for suffix in ["-wal", "-shm", "-journal"] {
        let sidecar = runtime_dir.join(format!("{POLICY_DB_NAME}{suffix}"));
        match platform::probe_sqlite_sidecar(&sidecar) {
            Ok(Some(_)) => return Ok(true),
            Ok(None) => {}
            Err(_) => return Err(StoreError::PolicyUnavailable),
        }
    }
    // 2. Vault split backup proves prior bot-access.sqlite existed.
    match fs::symlink_metadata(runtime_dir.join("bot-access.sqlite.pre-vault-split.bak")) {
        Ok(_) => return Ok(true),
        Err(err) if err.kind() == io::ErrorKind::NotFound => {}
        Err(_) => return Err(StoreError::PolicyUnavailable),
    }
    // 3. `vault.sqlite` inspection under the single ReadDeadline (no K2 exemption;
    //    0-byte/corrupt/malformed/10c fail closed with PolicyUnavailable, and an
    //    empty migrated `vault.sqlite` (`CleanEmpty`) also blocks first-creation).
    if include_vault {
        let vault_path = runtime_dir.join("vault.sqlite");
        match super::vault_store::inspect_vault_file_until(&vault_path, deadline, cancelled)? {
            None => {}
            Some(super::vault_store::VaultContentClass::Corrupt) => {
                return Err(StoreError::PolicyUnavailable);
            }
            Some(
                super::vault_store::VaultContentClass::CleanEmpty
                | super::vault_store::VaultContentClass::ProvablyGlobalOrClassicOnly
                | super::vault_store::VaultContentClass::HasBotOrMigratedEvidence
                | super::vault_store::VaultContentClass::AmbiguousScope,
            ) => {
                return Ok(true);
            }
        }
    }
    // 4. `approvals.jsonl` containing a per-Bot policyRevision stamp ("bot:<ws>:<conv>:<rev>").
    let approvals_path = runtime_dir.join("approvals.jsonl");
    match fs::symlink_metadata(&approvals_path) {
        Ok(meta) if !is_symlink_or_reparse(&meta) && meta.is_file() => {
            if Instant::now() >= deadline {
                return Err(StoreError::LockBusy);
            }
            let mut found_bot_stamp = false;
            durable_jsonl::scan_records(&approvals_path, cancelled, |_line, parsed| {
                if Instant::now() >= deadline {
                    return Err(StoreError::LockBusy);
                }
                if let Some(record) = parsed
                    && record
                        .get("policyRevision")
                        .and_then(Value::as_str)
                        .is_some_and(|rev| rev.starts_with("bot:") && rev.split(':').count() == 4)
                {
                    found_bot_stamp = true;
                }
                Ok(())
            })
            .map_err(|err| match err {
                StoreError::Cancelled => StoreError::Cancelled,
                StoreError::LockBusy => StoreError::LockBusy,
                _ => StoreError::PolicyUnavailable,
            })?;
            if found_bot_stamp {
                return Ok(true);
            }
        }
        Ok(_) => return Err(StoreError::PolicyUnavailable),
        Err(err) if err.kind() == io::ErrorKind::NotFound => {}
        Err(_) => return Err(StoreError::PolicyUnavailable),
    }
    Ok(false)
}

pub(super) fn has_non_vault_post_migration_witness_until(
    pinned: &PinnedPolicyHome,
    cancelled: Option<&AtomicBool>,
    deadline: Instant,
) -> Result<bool, StoreError> {
    has_post_migration_witness_inner(pinned, cancelled, deadline, false)
}

fn is_lock_helper_name(name: &str) -> bool {
    name.ends_with(".lock")
        || name.contains(".lock.reclaim.")
        || name.contains(".lock.retired.")
        || name.starts_with(".peer-lock-")
}

/// Strictly read-only check for unproven project artifacts under `<home>/projects/`
/// when both `vault.sqlite` and `bot-access.sqlite` are absent. Never creates
/// directories or mutates disk; symlinks or unreadable/corrupt metadata fail closed.
pub(super) fn has_unproven_projects_readonly(
    pinned: &PinnedPolicyHome,
) -> Result<bool, StoreError> {
    if read_import_marker_pinned(pinned)?.is_some() {
        return Ok(true);
    }
    let Some((projects_dir, _)) = pinned.verified_subdir("projects")? else {
        return Ok(false);
    };
    if let Some(reg) = read_registry_snapshot_strict(pinned)?
        && !reg.workspace_ids.is_empty()
    {
        return Ok(true);
    }
    if read_global_bootstrap_journal(pinned)?.is_some() {
        return Ok(true);
    }
    let entries = fs::read_dir(&projects_dir).map_err(|_| StoreError::PolicyUnavailable)?;
    for entry in entries {
        let entry = entry.map_err(|_| StoreError::PolicyUnavailable)?;
        let meta = fs::symlink_metadata(entry.path()).map_err(|_| StoreError::PolicyUnavailable)?;
        if is_symlink_or_reparse(&meta) {
            return Err(StoreError::PolicyUnavailable);
        }
        let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
            return Ok(true);
        };
        if name == "registry.json"
            || name == "global-bot-bootstrap.json"
            || is_lock_helper_name(&name)
        {
            continue;
        }
        return Ok(true);
    }
    Ok(false)
}

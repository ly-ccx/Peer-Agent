//! Offline RC.46 format upgrade. Ordinary hosts only use the writer guard.
mod compat;
mod inventory;

pub use compat::{CompatEntry, CompatReport, export_rc46_compat, import_rc46_compat};
pub use inventory::{LineMapping, SafeStatus, SourceReceipt};

use super::super::registry::ProjectRegistry;
use crate::{ProjectError, atomic_write, now_iso, parse_iso_ms};
use inventory::Inventory;
use peer_protocol::memory::{MemoryErrorCode, MemoryScopeKey};
use peer_store::{
    HOST_LEASE_STALE_MS, HostLeaseStore,
    memory_governance::MemoryGovernance,
    memory_migration_io::{
        MemoryMigrationLock, open_memory_source, protect_memory_file, sync_memory_directory,
    },
};
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, DirBuilder, Metadata},
    io::{self, Read, Write},
    path::{Component, Path, PathBuf},
};
use tempfile::NamedTempFile;

pub const MEMORY_WRITER_FLOOR: u32 = 16;
const FORMAT: &str = "project-runtime/memory-format.json";
const KEY: &str = "project-runtime/memory-purge.key";
const UPGRADE_LOCK: &str = "project-runtime/.memory-upgrade";
const FENCE_MARKER: &str = ".peer-migrated-v16";
const FENCE_CONTENT: &[u8] =
    b"RC.46 memory is archived. Use a supported Peer Agent to access it.\n";
const SOURCES: &[&str] = &[
    "items.jsonl",
    "episodes.jsonl",
    "candidates.jsonl",
    "snapshots.jsonl",
    "curator-clock.json",
];

type Result<T> = std::result::Result<T, ProjectError>;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MigrationPhase {
    Inventory,
    Quiesced,
    Staged,
    Checked,
    Fenced,
    Published,
}

impl MigrationPhase {
    fn name(self) -> &'static str {
        match self {
            Self::Inventory => "inventory",
            Self::Quiesced => "quiesced",
            Self::Staged => "staged",
            Self::Checked => "checked",
            Self::Fenced => "fenced",
            Self::Published => "published",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MemoryFormat {
    pub writer_floor: u32,
    pub schema_version: u32,
    pub migration_id: String,
    pub phase: MigrationPhase,
    pub updated_at: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum MemoryRootStatus {
    Legacy,
    Published,
    MigrationIncomplete,
    UnsupportedWriterFloor,
    InvalidMemoryFormat,
    LegacyDriftDetected,
}

impl MemoryRootStatus {
    pub fn code(self) -> &'static str {
        match self {
            Self::Legacy => "legacy",
            Self::Published => "legacy_memory_writer_fenced",
            Self::MigrationIncomplete => "memory_migration_incomplete",
            Self::UnsupportedWriterFloor => "memory_writer_floor_unsupported",
            Self::InvalidMemoryFormat => "invalid_memory_format",
            Self::LegacyDriftDetected => "legacy_drift_detected",
        }
    }
}

pub fn read_memory_format(root: &Path) -> Result<Option<MemoryFormat>> {
    let path = checked_path(root, FORMAT)?;
    let Some(bytes) = read_small(&path, 4096)? else {
        return Ok(None);
    };
    // Recognize a future floor even when the rest of its schema is unfamiliar.
    let raw: serde_json::Value =
        serde_json::from_slice(&bytes).map_err(|_| failure("invalid_memory_format"))?;
    if raw["writerFloor"]
        .as_u64()
        .is_some_and(|floor| floor > u64::from(MEMORY_WRITER_FLOOR))
    {
        return Err(failure(MemoryRootStatus::UnsupportedWriterFloor.code()));
    }
    let format: MemoryFormat =
        serde_json::from_slice(&bytes).map_err(|_| failure("invalid_memory_format"))?;
    if format.writer_floor != MEMORY_WRITER_FLOOR
        || format.schema_version != 1
        || !crate::is_uuid_v4(&format.migration_id)
        || parse_iso_ms(&format.updated_at).is_none()
    {
        return Err(failure("invalid_memory_format"));
    }
    Ok(Some(format))
}

pub fn memory_root_status(root: &Path) -> MemoryRootStatus {
    match read_memory_format(root) {
        Ok(None) => MemoryRootStatus::Legacy,
        Ok(Some(format)) if format.phase != MigrationPhase::Published => {
            MemoryRootStatus::MigrationIncomplete
        }
        Ok(Some(_)) => match check_legacy_drift(root) {
            Ok(()) => MemoryRootStatus::Published,
            Err(_) => MemoryRootStatus::LegacyDriftDetected,
        },
        Err(error) if error.code == MemoryRootStatus::UnsupportedWriterFloor.code() => {
            MemoryRootStatus::UnsupportedWriterFloor
        }
        Err(_) => MemoryRootStatus::InvalidMemoryFormat,
    }
}

fn check_legacy_drift(root: &Path) -> Result<()> {
    let registry = ProjectRegistry::new(root);
    checked_path(root, "projects/registry.json")?;
    let projects = registry.diagnostic_snapshot()?;
    let scopes =
        std::iter::once(MemoryScopeKey::global()).chain(projects.iter().map(|project| {
            MemoryScopeKey::project(&project.workspace_id).expect("validated UUID")
        }));
    for scope in scopes {
        for name in SOURCES {
            let path = checked_path(root, &format!("{}/{name}", memory_dir(&scope)))?;
            if metadata(&path)?.is_some() && !has_fence(&path)? {
                return Err(failure("legacy_drift_detected"));
            }
        }
    }
    Ok(())
}

/// Hold this guard through the actual legacy append or clock replacement.
pub(super) fn legacy_write_guard(root: &Path) -> Result<MemoryMigrationLock> {
    fn check(root: &Path) -> Result<()> {
        let status = memory_root_status(root);
        if status != MemoryRootStatus::Legacy {
            return Err(failure(status.code()));
        }
        Ok(())
    }
    check(root)?;
    let directory = device_directory(root, UPGRADE_LOCK)?;
    let lock = MemoryMigrationLock::acquire_shared(&directory)?;
    check(root)?;
    lock.check(&directory)?;
    Ok(lock)
}

pub(super) fn legacy_read_allowed(root: &Path) -> bool {
    matches!(read_memory_format(root), Ok(None))
}

/// Open the device's governance store with its stable local-only purge key.
pub fn open_memory_governance(root: &Path) -> Result<MemoryGovernance> {
    let _ = device_directory(root, "project-runtime")?;
    let path = checked_path(root, KEY)?;
    if metadata(&path)?.is_none() {
        if metadata(&checked_path(
            root,
            "project-runtime/memory-governance.sqlite",
        )?)?
        .is_some()
            && metadata(&path)?.is_none()
        {
            return Err(failure("invalid_memory_device_key"));
        }
        let mut key = [0; 32];
        key[..16].copy_from_slice(uuid::Uuid::new_v4().as_bytes());
        key[16..].copy_from_slice(uuid::Uuid::new_v4().as_bytes());
        write_new(&path, &key)?;
    } else if MemoryGovernance::existing_revocation_epoch(
        root,
        &peer_protocol::memory::MemoryScopeKey::global(),
    )
    .map_err(governance_error)?
    .is_none()
    {
        return Err(failure("memory_governance_unavailable"));
    }
    MemoryGovernance::open(root, read_purge_key(root)?).map_err(governance_error)
}

/// Open an existing store without contending for its initialization lock.
/// An uninitialized store has neither file. A partial pair fails closed.
pub(super) fn open_governance_for_read(root: &Path) -> Result<Option<MemoryGovernance>> {
    let database = checked_path(root, "project-runtime/memory-governance.sqlite")?;
    let key = checked_path(root, KEY)?;
    match (metadata(&database)?, metadata(&key)?) {
        (None, None) => Ok(None),
        (Some(database), Some(key)) if database.is_file() && key.is_file() => {
            MemoryGovernance::open_for_retrieval(root, read_purge_key(root)?)
                .map(Some)
                .map_err(governance_error)
        }
        _ => Err(failure("memory_governance_unavailable")),
    }
}

pub(crate) fn read_purge_key(root: &Path) -> Result<[u8; 32]> {
    let path = checked_path(root, KEY)?;
    let file = open_memory_source(&path).map_err(io_error)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if file.metadata().map_err(io_error)?.permissions().mode() & 0o777 != 0o600 {
            return Err(failure("invalid_memory_device_key"));
        }
    }
    let mut key = [0; 32];
    if file.metadata().map_err(io_error)?.len() != 32 {
        return Err(failure("invalid_memory_device_key"));
    }
    (&file).read_exact(&mut key).map_err(io_error)?;
    if key == [0; 32] {
        return Err(failure("invalid_memory_device_key"));
    }
    Ok(key)
}

/// Explicit offline host entry. The host must verify that every legacy
/// daemon, stdio Core and JS process bound to this root has stopped. The
/// verifier is called under the upgrade lock and again before fencing/publishing.
/// The normal host startup path never calls this entry.
pub fn migrate_rc46(
    data_root: &Path,
    verify_legacy_stopped: &dyn Fn(&Path) -> Result<()>,
) -> Result<MemoryFormat> {
    migrate(data_root, verify_legacy_stopped, &mut |_| Ok(()))
}

#[cfg(feature = "test-fixtures")]
pub fn migrate_rc46_fixture(
    data_root: &Path,
    verify_legacy_stopped: &dyn Fn(&Path) -> Result<()>,
    after_phase: &mut dyn FnMut(MigrationPhase) -> Result<()>,
) -> Result<MemoryFormat> {
    migrate(data_root, verify_legacy_stopped, after_phase)
}

fn migrate(
    root: &Path,
    verify_legacy_stopped: &dyn Fn(&Path) -> Result<()>,
    after_phase: &mut dyn FnMut(MigrationPhase) -> Result<()>,
) -> Result<MemoryFormat> {
    if !root.is_absolute() || metadata(root)?.is_none_or(|m| !m.is_dir()) {
        return Err(failure("invalid_memory_root"));
    }
    if let Some(format) = read_memory_format(root)?
        && format.phase == MigrationPhase::Published
    {
        check_legacy_drift(root)?;
        return Ok(format);
    }
    let directory = device_directory(root, UPGRADE_LOCK)?;
    let lock = MemoryMigrationLock::acquire(&directory)?;
    let previous = read_memory_format(root)?;
    if let Some(format) = &previous
        && format.phase == MigrationPhase::Published
    {
        check_legacy_drift(root)?;
        return Ok(format.clone());
    }
    let mut format = previous.unwrap_or_else(|| MemoryFormat {
        writer_floor: MEMORY_WRITER_FLOOR,
        schema_version: 1,
        migration_id: uuid::Uuid::new_v4().to_string(),
        phase: MigrationPhase::Inventory,
        updated_at: now_iso(),
    });
    // Publish a read-only gate before inventory starts. If inventory is interrupted,
    // its per-source checkpoints anchor the originally observed versions.
    if read_memory_format(root)?.is_none() {
        write_format(root, &format)?;
    }
    let governance = open_memory_governance(root)?;
    let mut inventory = Inventory::load(root, &governance, &format)?;
    let quiesce = || {
        lock.check(&directory)?;
        verify_legacy_stopped(root)?;
        check_leases(root)
    };
    if format.phase == MigrationPhase::Inventory {
        after_phase(MigrationPhase::Inventory)?;
        quiesce()?;
        inventory.check_sources(false)?;
        inventory.advance(&mut format, MigrationPhase::Quiesced, after_phase)?;
    }
    if format.phase == MigrationPhase::Quiesced {
        quiesce()?;
        inventory.check_sources(false)?;
        inventory.stage(&format)?;
        inventory.advance(&mut format, MigrationPhase::Staged, after_phase)?;
    }
    if format.phase == MigrationPhase::Staged {
        quiesce()?;
        inventory.check_sources(false)?;
        inventory.check_targets()?;
        inventory.advance(&mut format, MigrationPhase::Checked, after_phase)?;
    }
    if format.phase == MigrationPhase::Checked {
        quiesce()?;
        inventory.check_sources(true)?;
        inventory.check_targets()?;
        inventory.fence()?;
        inventory.advance(&mut format, MigrationPhase::Fenced, after_phase)?;
    }
    quiesce()?;
    inventory.check_archives()?;
    inventory.check_targets()?;
    inventory.advance(&mut format, MigrationPhase::Published, after_phase)?;
    Ok(format)
}

fn check_leases(root: &Path) -> Result<()> {
    if metadata(&checked_path(root, "core-daemon.json")?)?.is_some() {
        return Err(failure("legacy_writer_active"));
    }
    let now = parse_iso_ms(&now_iso()).ok_or_else(|| failure("memory_clock_unavailable"))?;
    let leases = HostLeaseStore::new(root);
    for entry in fs::read_dir(checked_path(root, "project-runtime")?).map_err(io_error)? {
        let entry = entry.map_err(io_error)?;
        let workspace = entry.file_name();
        let Some(workspace) = workspace.to_str() else {
            continue;
        };
        if !crate::is_valid_workspace_id(workspace) {
            continue;
        }
        let kind = entry.file_type().map_err(io_error)?;
        if kind.is_symlink() {
            return Err(failure("memory_path_escape"));
        }
        if !kind.is_dir() {
            continue;
        }
        if metadata(&checked_path(
            root,
            &format!("project-runtime/{workspace}/host.lease"),
        )?)?
        .is_none()
        {
            continue;
        }
        if let Some(lease) = leases.inspect(workspace)?
            && parse_iso_ms(&lease.heartbeat_at)
                .is_none_or(|heartbeat| now.saturating_sub(heartbeat) < HOST_LEASE_STALE_MS)
        {
            return Err(failure("legacy_writer_active"));
        }
    }
    Ok(())
}

fn write_format(root: &Path, format: &MemoryFormat) -> Result<()> {
    let path = checked_path(root, FORMAT)?;
    atomic_write(&path, &serde_json::to_vec(format).map_err(json_error)?)?;
    sync_memory_directory(path.parent().expect("format parent")).map_err(io_error)
}

fn memory_dir(scope: &MemoryScopeKey) -> String {
    scope
        .workspace_id()
        .map_or_else(|| "memory".into(), |id| format!("projects/{id}/memory"))
}

pub(super) fn has_fence(path: &Path) -> Result<bool> {
    let Some(meta) = metadata(path)? else {
        return Ok(false);
    };
    if !meta.is_dir() {
        return Ok(false);
    }
    Ok(read_small(&path.join(FENCE_MARKER), 4096)?.as_deref() == Some(FENCE_CONTENT))
}

fn place_fence(path: &Path) -> Result<()> {
    let marker = path.join(FENCE_MARKER);
    if !has_fence(path)? {
        private_dir(path)?;
        write_new(&marker, FENCE_CONTENT)?;
        if !has_fence(path)? {
            return Err(failure("legacy_fence_conflict"));
        }
    }
    protect_memory_file(&marker).map_err(io_error)?;
    sync_memory_directory(path).map_err(io_error)?;
    sync_memory_directory(path.parent().expect("legacy file parent")).map_err(io_error)
}

fn metadata(path: &Path) -> Result<Option<Metadata>> {
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            #[cfg(windows)]
            let reparse = {
                use std::os::windows::fs::MetadataExt;
                meta.file_attributes() & 0x400 != 0
            };
            #[cfg(not(windows))]
            let reparse = false;
            if meta.is_symlink() || reparse {
                return Err(failure("memory_path_escape"));
            }
            Ok(Some(meta))
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(io_error(error)),
    }
}

pub(super) fn checked_path(root: &Path, relative: &str) -> Result<PathBuf> {
    metadata(root)?;
    let relative = Path::new(relative);
    let mut path = root.to_path_buf();
    let mut parts = relative.components().peekable();
    while let Some(part) = parts.next() {
        let Component::Normal(name) = part else {
            return Err(failure("memory_path_escape"));
        };
        path.push(name);
        if metadata(&path)?.is_some_and(|meta| parts.peek().is_some() && !meta.is_dir()) {
            return Err(failure("memory_path_escape"));
        }
    }
    Ok(path)
}

fn private_dir(path: &Path) -> Result<()> {
    #[cfg(not(unix))]
    let builder = DirBuilder::new();
    #[cfg(unix)]
    let builder = {
        use std::os::unix::fs::DirBuilderExt;
        let mut builder = DirBuilder::new();
        builder.mode(0o700);
        builder
    };
    match builder.create(path) {
        Ok(()) => sync_memory_directory(path.parent().expect("private directory parent"))
            .map_err(io_error),
        Err(error)
            if error.kind() == io::ErrorKind::AlreadyExists
                && metadata(path)?.is_some_and(|meta| meta.is_dir()) =>
        {
            Ok(())
        }
        Err(error) => Err(io_error(error)),
    }
}

pub(super) fn device_directory(root: &Path, relative: &str) -> Result<PathBuf> {
    if metadata(root)?.is_none() {
        fs::create_dir_all(root).map_err(io_error)?;
    }
    let mut path = root.to_path_buf();
    for part in relative.split('/') {
        path.push(part);
        private_dir(&path)?;
    }
    Ok(path)
}

pub(super) fn read_small(path: &Path, limit: u64) -> Result<Option<Vec<u8>>> {
    if metadata(path)?.is_none() {
        return Ok(None);
    }
    let file = open_memory_source(path).map_err(io_error)?;
    let mut bytes = Vec::new();
    file.take(limit + 1)
        .read_to_end(&mut bytes)
        .map_err(io_error)?;
    if bytes.len() as u64 > limit {
        return Err(failure("memory_metadata_too_large"));
    }
    Ok(Some(bytes))
}

fn write_new(path: &Path, bytes: &[u8]) -> Result<()> {
    let parent = path.parent().ok_or_else(|| failure("memory_path_escape"))?;
    let mut draft = NamedTempFile::new_in(parent).map_err(io_error)?;
    draft.write_all(bytes).map_err(io_error)?;
    draft.as_file().sync_all().map_err(io_error)?;
    match draft.persist_noclobber(path) {
        Ok(file) => drop(file),
        Err(error) if error.error.kind() == io::ErrorKind::AlreadyExists => (),
        Err(error) => return Err(io_error(error.error)),
    }
    sync_memory_directory(parent).map_err(io_error)
}

fn failure(code: &'static str) -> ProjectError {
    ProjectError::code(code)
}

fn io_error(_error: io::Error) -> ProjectError {
    failure("memory_migration_io")
}

fn json_error(_error: serde_json::Error) -> ProjectError {
    failure("invalid_memory_migration_receipt")
}

fn governance_error(code: MemoryErrorCode) -> ProjectError {
    failure(code.as_str())
}

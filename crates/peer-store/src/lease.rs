//! Existing host.lease storage port. A lease is never a stop receipt, grant,
//! writer fence, or proof that an older external operation has stopped.
use crate::{StoreError, files, valid_id};
pub use peer_protocol::{HostLeaseRecord, HostSurface};
use peer_protocol::{JsonLimits, decode_json_bounded};
use serde_json::{Value, json};
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
    time::Duration,
};
use tempfile::NamedTempFile;
use time::{OffsetDateTime, format_description::well_known::Rfc3339};

pub const HOST_LEASE_HEARTBEAT_MS: i64 = 10_000;
pub const HOST_LEASE_STALE_MS: i64 = 60_000;
const HOST_LEASE_REWRITE_MAX_MS: i64 = 10_000;

/// Supplied by the host composition root, never deserialized from model input.
pub struct HostIdentity {
    host_id: String,
    surface: HostSurface,
    pid: u32,
    app_version: String,
}
impl HostIdentity {
    pub fn new(
        host_id: &str,
        surface: HostSurface,
        pid: u32,
        app_version: &str,
    ) -> Result<Self, StoreError> {
        if host_id.trim().is_empty() || host_id.len() > 256 || pid == 0 || app_version.len() > 256 {
            return Err(StoreError::InvalidInput);
        }
        Ok(Self {
            host_id: host_id.trim().to_owned(),
            surface,
            pid,
            app_version: app_version.to_owned(),
        })
    }
    fn owns(&self, record: &HostLeaseRecord) -> bool {
        self.host_id == record.host_id && self.pid == record.pid
    }
    pub fn host_id(&self) -> &str {
        &self.host_id
    }
    pub fn surface(&self) -> HostSurface {
        self.surface
    }
    pub fn pid(&self) -> u32 {
        self.pid
    }
}

struct Snapshot {
    record: HostLeaseRecord,
    raw: Value,
    identity: files::FileIdentity,
}
pub struct HostLeaseStore {
    root: PathBuf,
}
pub enum AcquireLease {
    Acquired { token: LeaseToken, took_over: bool },
    Held(HostLeaseRecord),
}

/// Not auto-released on Drop: the Runtime must settle active work first.
pub struct LeaseToken {
    path: PathBuf,
    record: HostLeaseRecord,
}

pub(crate) fn stamp(ms: i64) -> Result<String, StoreError> {
    let date = OffsetDateTime::from_unix_timestamp_nanos(i128::from(ms) * 1_000_000)
        .map_err(|_| StoreError::InvalidInput)?;
    // Match JS Date.toISOString() millisecond precision for existing records.
    let format = time::format_description::parse_borrowed::<2>(
        "[year]-[month]-[day]T[hour]:[minute]:[second].[subsecond digits:3]Z",
    )
    .map_err(|_| StoreError::InvalidInput)?;
    date.format(&format).map_err(|_| StoreError::InvalidInput)
}
pub(crate) fn millis(text: &str) -> Result<i64, StoreError> {
    let date = OffsetDateTime::parse(text, &Rfc3339).map_err(|_| StoreError::LeaseCorrupt)?;
    i64::try_from(date.unix_timestamp_nanos() / 1_000_000).map_err(|_| StoreError::LeaseCorrupt)
}
fn read(path: &Path) -> Result<Option<Snapshot>, StoreError> {
    let before = files::identity(path)?;
    #[cfg(test)]
    READ_INTERLEAVE.with(|slot| {
        let hook = slot.borrow_mut().take();
        if let Some(hook) = hook {
            hook();
        }
    });
    let bytes = match files::read(path, 16 * 1024) {
        Ok(Some(bytes)) => bytes,
        Ok(None) => return Ok(None),
        // Release can unlink the lease between the strict read's stat and open.
        Err(StoreError::ReadFailed) if files::identity(path)? != before => {
            return Err(StoreError::VersionChanged);
        }
        Err(error) => return Err(error),
    };
    let raw = decode_json_bounded(
        &bytes,
        JsonLimits {
            bytes: 16 * 1024,
            nodes: 128,
            depth: 8,
            string_bytes: 8192,
        },
    )
    .map_err(|_| StoreError::LeaseCorrupt)?
    .value;
    let mut record: HostLeaseRecord =
        serde_json::from_value(raw.clone()).map_err(|_| StoreError::LeaseCorrupt)?;
    record.host_id = record.host_id.trim().to_owned();
    if record.host_id.is_empty()
        || record.pid == 0
        || record.host_id.len() > 256
        || record.app_version.len() > 256
    {
        return Err(StoreError::LeaseCorrupt);
    }
    record.acquired_at = stamp(millis(&record.acquired_at)?)?;
    record.heartbeat_at = stamp(millis(&record.heartbeat_at)?)?;
    if before != files::identity(path)? {
        return Err(StoreError::VersionChanged);
    }
    Ok(Some(Snapshot {
        record,
        raw,
        identity: before.ok_or(StoreError::VersionChanged)?,
    }))
}

fn observe_lease(path: &Path) -> Result<Option<Snapshot>, StoreError> {
    // Heartbeat replaces the lease atomically while status and takeover observe it.
    for millis in [1, 2, 4, 8] {
        match read(path) {
            Err(StoreError::VersionChanged) => {
                std::thread::sleep(Duration::from_millis(millis));
            }
            result => return result,
        }
    }
    read(path)
}

#[cfg(test)]
thread_local! {
    static READ_INTERLEAVE: std::cell::RefCell<Option<Box<dyn FnOnce()>>> = const { std::cell::RefCell::new(None) };
}

fn temporary(directory: &Path, value: &Value) -> Result<NamedTempFile, StoreError> {
    write_temp(directory, value, true)
}

/// Routine liveness heartbeats skip the double `F_FULLFSYNC` barrier (ADR 170 §5).
/// Ownership transitions (`acquire`, `request_takeover`, `release`) retain full sync.
fn temporary_heartbeat(directory: &Path, value: &Value) -> Result<NamedTempFile, StoreError> {
    write_temp(directory, value, false)
}

fn write_temp(directory: &Path, value: &Value, durable: bool) -> Result<NamedTempFile, StoreError> {
    let mut file = NamedTempFile::new_in(directory).map_err(|_| StoreError::ReadFailed)?;
    // Publish the same newline-terminated record without a syscall per JSON token.
    let mut bytes = serde_json::to_vec(value).map_err(|_| StoreError::ReadFailed)?;
    bytes.push(b'\n');
    file.write_all(&bytes).map_err(|_| StoreError::ReadFailed)?;
    if durable {
        file.as_file()
            .sync_all()
            .map_err(|_| StoreError::ReadFailed)?;
    } else {
        file.flush().map_err(|_| StoreError::ReadFailed)?;
    }
    Ok(file)
}
fn sync_directory(directory: &Path) -> Result<(), StoreError> {
    crate::platform::sync_dir(directory).map_err(|_| StoreError::ReadFailed)
}
fn fresh(record: &HostLeaseRecord, now: i64) -> Result<bool, StoreError> {
    Ok(now.saturating_sub(millis(&record.heartbeat_at)?) < HOST_LEASE_STALE_MS)
}
pub(crate) fn same_generation(a: &HostLeaseRecord, b: &HostLeaseRecord) -> bool {
    a.host_id == b.host_id && a.pid == b.pid && a.acquired_at == b.acquired_at
}

impl HostLeaseStore {
    pub fn new(data_home: impl AsRef<Path>) -> Self {
        Self {
            root: data_home.as_ref().join("project-runtime"),
        }
    }
    fn path(&self, workspace_id: &str) -> Result<PathBuf, StoreError> {
        if !valid_id(workspace_id, true) {
            return Err(StoreError::InvalidInput);
        }
        Ok(self.root.join(workspace_id).join("host.lease"))
    }
    pub fn inspect(&self, workspace_id: &str) -> Result<Option<HostLeaseRecord>, StoreError> {
        Ok(observe_lease(&self.path(workspace_id)?)?.map(|s| s.record))
    }
    pub fn acquire(
        &self,
        workspace_id: &str,
        owner: &HostIdentity,
        now: i64,
    ) -> Result<AcquireLease, StoreError> {
        let path = self.path(workspace_id)?;
        let directory = path.parent().ok_or(StoreError::InvalidInput)?;
        fs::create_dir_all(directory).map_err(|_| StoreError::ReadFailed)?;
        if !fs::symlink_metadata(directory)
            .map_err(|_| StoreError::ReadFailed)?
            .is_dir()
        {
            return Err(StoreError::ReadFailed);
        }
        let at = stamp(now)?;
        let record = HostLeaseRecord {
            host_id: owner.host_id.clone(),
            surface: owner.surface,
            pid: owner.pid,
            app_version: owner.app_version.clone(),
            acquired_at: at.clone(),
            heartbeat_at: at,
        };
        let temporary = temporary(
            directory,
            &serde_json::to_value(&record).map_err(|_| StoreError::InvalidInput)?,
        )?;
        for _ in 0..5 {
            match fs::hard_link(temporary.path(), &path) {
                Ok(()) => {
                    sync_directory(directory)?;
                    return Ok(AcquireLease::Acquired {
                        token: LeaseToken { path, record },
                        took_over: false,
                    });
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(_) => return Err(StoreError::ReadFailed),
            }
            let current = match read(&path) {
                Ok(Some(current)) => current,
                // Publication unlinks its temporary hard-link alias, changing
                // inode ctime. Re-observe in the existing bounded acquisition
                // loop; never infer an absent lease or bypass the strict read.
                Ok(None) | Err(StoreError::VersionChanged) => continue,
                Err(error) => return Err(error),
            };
            if owner.owns(&current.record) {
                return Ok(AcquireLease::Acquired {
                    token: LeaseToken {
                        path,
                        record: current.record,
                    },
                    took_over: false,
                });
            }
            if fresh(&current.record, now)? {
                return Ok(AcquireLease::Held(current.record));
            }
            let aside = NamedTempFile::new_in(directory).map_err(|_| StoreError::ReadFailed)?;
            if fs::rename(&path, aside.path()).is_err() {
                continue;
            }
            let moved = match read(aside.path()) {
                Ok(Some(value)) => value,
                _ => {
                    // Preserve an unexpected replacement; never silently reclaim it.
                    let _ = fs::hard_link(aside.path(), &path);
                    let _ = aside.keep();
                    return Err(StoreError::LeaseCorrupt);
                }
            };
            if fresh(&moved.record, now)? && !owner.owns(&moved.record) {
                if fs::hard_link(aside.path(), &path).is_err() {
                    let _ = aside.keep();
                    return Err(StoreError::LeaseContended);
                }
                sync_directory(directory)?;
                return Ok(AcquireLease::Held(moved.record));
            }
            match fs::hard_link(temporary.path(), &path) {
                Ok(()) => {
                    sync_directory(directory)?;
                    return Ok(AcquireLease::Acquired {
                        token: LeaseToken { path, record },
                        took_over: true,
                    });
                }
                Err(_) => continue,
            }
        }
        Err(StoreError::LeaseContended)
    }
    /// Writes the existing takeover request; holder still owns draining/settlement.
    pub fn request_takeover(
        &self,
        workspace_id: &str,
        requester: &HostIdentity,
        now: i64,
    ) -> Result<bool, StoreError> {
        let path = self.path(workspace_id)?;
        let Some(current) = observe_lease(&path)? else {
            return Ok(false);
        };
        if requester.owns(&current.record) || !fresh(&current.record, now)? {
            return Ok(false);
        }
        let directory = path.parent().ok_or(StoreError::InvalidInput)?;
        let request = json!({"workspaceId":workspace_id,"holderHostId":current.record.host_id,"holderPid":current.record.pid,"requestedAt":stamp(now)?});
        temporary(directory, &request)?
            .persist(directory.join("host.yield"))
            .map_err(|_| StoreError::ReadFailed)?;
        crate::authority_events::invalidate(directory);
        sync_directory(directory)?;
        Ok(true)
    }
}

impl LeaseToken {
    pub fn workspace_id(&self) -> Result<&str, StoreError> {
        self.directory()?
            .file_name()
            .and_then(|s| s.to_str())
            .ok_or(StoreError::InvalidInput)
    }
    pub(crate) fn directory(&self) -> Result<&Path, StoreError> {
        self.path.parent().ok_or(StoreError::InvalidInput)
    }
    pub fn workspace_dir(&self) -> Option<&Path> {
        self.path.parent()
    }
    pub fn record(&self) -> &HostLeaseRecord {
        &self.record
    }
    fn current(&self) -> Result<Snapshot, StoreError> {
        let current = read(&self.path)?.ok_or(StoreError::LeaseOwnershipLost)?;
        if !same_generation(&current.record, &self.record) {
            return Err(StoreError::LeaseOwnershipLost);
        }
        Ok(current)
    }
    pub fn holds(&self) -> Result<bool, StoreError> {
        match self.current() {
            Ok(_) => Ok(true),
            Err(StoreError::LeaseOwnershipLost) => Ok(false),
            Err(e) => Err(e),
        }
    }
    /// Only for the idle probe. A failed SQLite idle proof falls back to the
    /// ordinary heartbeat in the same pass. Never defer generation validation.
    pub(crate) fn heartbeat_idle(&mut self, now: i64) -> Result<(), StoreError> {
        let last = millis(&self.record.heartbeat_at)?;
        let rewrite_interval = (HOST_LEASE_STALE_MS / 2).min(HOST_LEASE_REWRITE_MAX_MS);
        if now < last || now.saturating_sub(last) >= rewrite_interval {
            return self.heartbeat(now);
        }
        if self.current()?.record != self.record {
            return Err(StoreError::LeaseOwnershipLost);
        }
        Ok(())
    }

    pub fn heartbeat(&mut self, now: i64) -> Result<(), StoreError> {
        let current = self.current()?;
        let directory = self.path.parent().ok_or(StoreError::InvalidInput)?;
        let mut next = current.raw;
        let heartbeat_at = stamp(now)?;
        next["heartbeatAt"] = heartbeat_at.clone().into();
        let temp = temporary_heartbeat(directory, &next)?;
        if files::identity(&self.path)?.as_ref() != Some(&current.identity) {
            return Err(StoreError::LeaseOwnershipLost);
        }
        // Matches the existing TS protocol; this is not a strong cross-runtime CAS.
        // Actual dispatch and persistence still require execution/resource fences.
        // Skip directory F_FULLFSYNC on periodic liveness renewal (ADR 170 §5).
        temp.persist(&self.path)
            .map_err(|_| StoreError::ReadFailed)?;
        self.record.heartbeat_at = heartbeat_at;
        Ok(())
    }
    pub fn takeover_requested(&self) -> Result<bool, StoreError> {
        self.current()?;
        let directory = self.path.parent().ok_or(StoreError::InvalidInput)?;
        let Some(bytes) = files::read(&directory.join("host.yield"), 16 * 1024)? else {
            return Ok(false);
        };
        let request = decode_json_bounded(
            &bytes,
            JsonLimits {
                bytes: 16 * 1024,
                nodes: 128,
                depth: 8,
                string_bytes: 8192,
            },
        )
        .map_err(|_| StoreError::LeaseCorrupt)?
        .value;
        if request["workspaceId"].as_str() != directory.file_name().and_then(|name| name.to_str())
            || request["holderHostId"]
                .as_str()
                .is_none_or(|id| id.trim().is_empty() || id.len() > 256)
            || request["holderPid"]
                .as_u64()
                .is_none_or(|pid| pid == 0 || pid > u64::from(u32::MAX))
        {
            return Err(StoreError::LeaseCorrupt);
        }
        millis(
            request["requestedAt"]
                .as_str()
                .ok_or(StoreError::LeaseCorrupt)?,
        )?;
        Ok(
            request["holderHostId"].as_str() == Some(&self.record.host_id)
                && request["holderPid"].as_u64() == Some(u64::from(self.record.pid)),
        )
    }
    /// Caller must first obtain its real Session Control stop receipt.
    /// No product execution entry exposes this low-level storage port yet.
    pub fn release(self) -> Result<(), StoreError> {
        let current = self.current()?;
        if files::identity(&self.path)?.as_ref() != Some(&current.identity) {
            return Err(StoreError::LeaseOwnershipLost);
        }
        fs::remove_file(&self.path).map_err(|_| StoreError::ReadFailed)?;
        crate::authority_events::invalidate(self.directory()?);
        sync_directory(self.path.parent().ok_or(StoreError::InvalidInput)?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn idle_lease_checks_disk_every_tick_and_rewrites_at_half_stale_or_clock_rollback() {
        let root = tempfile::tempdir().unwrap();
        let store = HostLeaseStore::new(root.path());
        let owner = HostIdentity::new("host", HostSurface::Tui, 1, "fixture").unwrap();
        let AcquireLease::Acquired { mut token, .. } = store.acquire("w", &owner, 1000).unwrap()
        else {
            panic!()
        };
        let path = store.path("w").unwrap();
        let original = fs::read(&path).unwrap();
        for now in [6000, 10999] {
            token.heartbeat_idle(now).unwrap();
            assert_eq!(fs::read(&path).unwrap(), original);
        }
        for now in [11000, 10000] {
            token.heartbeat_idle(now).unwrap();
            let record = store.inspect("w").unwrap().unwrap();
            assert_eq!(record.heartbeat_at, stamp(now).unwrap());
            assert!(fresh(&record, now + HOST_LEASE_STALE_MS - 1).unwrap());
            assert!(!fresh(&record, now + HOST_LEASE_STALE_MS).unwrap());
        }
        token.heartbeat(15000).unwrap();
        assert_eq!(
            store.inspect("w").unwrap().unwrap().heartbeat_at,
            stamp(15000).unwrap()
        );
        let mut changed = read(&path).unwrap().unwrap().raw;
        changed["hostId"] = json!("takeover");
        temporary(path.parent().unwrap(), &changed)
            .unwrap()
            .persist(&path)
            .unwrap();
        assert!(matches!(
            token.heartbeat_idle(16000),
            Err(StoreError::LeaseOwnershipLost)
        ));
        assert_eq!(store.inspect("w").unwrap().unwrap().host_id, "takeover");
        fs::write(&path, b"{").unwrap();
        assert!(token.heartbeat_idle(16000).is_err());
        fs::remove_file(&path).unwrap();
        assert!(token.heartbeat_idle(16000).is_err());
        assert!(!path.exists());
    }

    #[test]
    fn acquisition_reobserves_a_changed_lease_and_returns_the_current_owner() {
        let root = tempfile::tempdir().unwrap();
        let store = HostLeaseStore::new(root.path());
        let owner = |id| HostIdentity::new(id, HostSurface::Tui, 1, "fixture").unwrap();
        assert!(matches!(
            store.acquire("w", &owner("first"), 1000),
            Ok(AcquireLease::Acquired { .. })
        ));
        let path = store.path("w").unwrap();
        let mut replacement = read(&path).unwrap().unwrap().raw;
        replacement["hostId"] = "current-owner".into();
        let temp = temporary(path.parent().unwrap(), &replacement).unwrap();
        // Force replacement between the strict read's lstat and open. The
        // original attempt returned VersionChanged; admission must read again.
        READ_INTERLEAVE.with(|slot| {
            *slot.borrow_mut() = Some(Box::new(move || {
                temp.persist(path).unwrap();
            }))
        });
        let AcquireLease::Held(current) = store.acquire("w", &owner("contender"), 1000).unwrap()
        else {
            panic!("current owner must retain the lease")
        };
        assert_eq!(current.host_id, "current-owner");
        assert_eq!(
            store.inspect("w").unwrap().unwrap().host_id,
            "current-owner"
        );
    }

    #[test]
    fn lease_inspection_and_takeover_reobserve_atomic_replacements() {
        let root = tempfile::tempdir().unwrap();
        let store = HostLeaseStore::new(root.path());
        let owner = |id| HostIdentity::new(id, HostSurface::Tui, 1, "fixture").unwrap();
        assert!(matches!(
            store.acquire("w", &owner("first"), 1000),
            Ok(AcquireLease::Acquired { .. })
        ));
        let path = store.path("w").unwrap();
        let replace_on_read = |id: &str| {
            let mut record = read(&path).unwrap().unwrap().raw;
            record["hostId"] = id.into();
            let temp = temporary(path.parent().unwrap(), &record).unwrap();
            let path = path.clone();
            READ_INTERLEAVE.with(|slot| {
                *slot.borrow_mut() = Some(Box::new(move || {
                    temp.persist(path).unwrap();
                }));
            });
        };

        replace_on_read("heartbeat-owner");
        assert_eq!(
            store.inspect("w").unwrap().unwrap().host_id,
            "heartbeat-owner"
        );

        replace_on_read("takeover-owner");
        assert!(
            store
                .request_takeover("w", &owner("requester"), 1000)
                .unwrap()
        );
        let request: Value =
            serde_json::from_slice(&fs::read(path.with_file_name("host.yield")).unwrap()).unwrap();
        assert_eq!(request["holderHostId"], "takeover-owner");
    }
}

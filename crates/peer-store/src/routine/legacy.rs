//! Pre-floor Automation binaries require an explicit drain. Updated writers share the cutover lock.
//! Callers may inspect it at startup. Only the explicit, already-drained
//! cutover path can install the new writer floor.
use super::Result;
use crate::{BoundDirectory, DirectoryLock, StoreError};
use peer_protocol::memory::MemoryErrorCode;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{path::Path, time::Duration};

const DEFINITIONS: &str = "definitions.json";
const RUNTIME: &str = "runtime.json";
const FILE_LIMIT: usize = 32 * 1024 * 1024;
const RUN_LIMIT: usize = 2 * 1024 * 1024;
pub const LEGACY_WRITER_FLOOR: u64 = 2;

/// Legacy run IDs are the ASCII basename before the .json extension.
pub fn valid_legacy_run_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 255
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b))
}

pub struct LegacyAutomations {
    directory: BoundDirectory,
}

pub struct LegacyCutover<'a> {
    store: &'a LegacyAutomations,
    lock: DirectoryLock,
}

impl LegacyAutomations {
    pub fn open(home: &Path) -> Result<Option<Self>> {
        match BoundDirectory::open(home).and_then(|dir| dir.child("automations", false)) {
            Ok(directory) => Ok(Some(Self { directory })),
            Err(MemoryErrorCode::NotFound) => Ok(None),
            Err(error) => Err(map_error(error)),
        }
    }

    pub fn definitions(&self) -> Result<Option<Value>> {
        let document = read_document(&self.directory, DEFINITIONS, FILE_LIMIT)?;
        if let Some(document) = &document
            && (!matches!(
                document["schemaVersion"].as_u64(),
                Some(1 | LEGACY_WRITER_FLOOR)
            ) || document
                .get("minimumWriterVersion")
                .is_some_and(|v| v.as_u64().is_none_or(|n| n > LEGACY_WRITER_FLOOR))
                || !document["definitions"].is_array())
        {
            return Err(StoreError::HistoryCorrupt);
        }
        Ok(document)
    }

    pub fn runtime(&self) -> Result<Option<Value>> {
        let document = read_document(&self.directory, RUNTIME, FILE_LIMIT)?;
        if document
            .as_ref()
            .is_some_and(|v| v["schemaVersion"] != 1 || !v["runtime"].is_object())
        {
            return Err(StoreError::HistoryCorrupt);
        }
        Ok(document)
    }

    pub fn cutover(&self) -> Result<LegacyCutover<'_>> {
        let lock = DirectoryLock::acquire_recoverable(
            &self.directory.path().join(DEFINITIONS),
            Duration::from_secs(5),
            None,
        )?;
        self.directory.check_current().map_err(map_error)?;
        lock.check_owned()?;
        Ok(LegacyCutover { store: self, lock })
    }
}

impl LegacyCutover<'_> {
    /// Hash each complete source record in filename order, including orphan runs.
    pub fn visit_runs(&self, mut visit: impl FnMut(Value) -> Result<()>) -> Result<String> {
        let mut manifest = Sha256::new();
        let runs = match self.store.directory.child("runs", false) {
            Ok(runs) => runs,
            Err(MemoryErrorCode::NotFound) => return Ok(format!("{:x}", manifest.finalize())),
            Err(error) => return Err(map_error(error)),
        };
        for file in runs.names().map_err(map_error)? {
            let Some(id) = file.strip_suffix(".json") else {
                continue;
            };
            if !valid_legacy_run_id(id) {
                return Err(StoreError::HistoryCorrupt);
            }
            let mut run =
                read_document(&runs, &file, RUN_LIMIT)?.ok_or(StoreError::VersionChanged)?;
            run.sort_all_objects();
            let digest =
                Sha256::digest(serde_json::to_vec(&run).map_err(|_| StoreError::HistoryCorrupt)?);
            manifest.update(digest);
            // The legacy store also tolerates the original flat record.
            let run = match run.get("run") {
                Some(inner) => inner.clone(),
                None => run,
            };
            if run["runId"] != id {
                return Err(StoreError::HistoryCorrupt);
            }
            visit(run)?;
        }
        Ok(format!("{:x}", manifest.finalize()))
    }

    pub fn fence(&self, definitions: &Value, runtime: &Value) -> Result<()> {
        self.lock.check_owned()?;
        self.write(RUNTIME, runtime)?;
        self.write(DEFINITIONS, definitions)
    }

    fn write(&self, name: &str, data: &Value) -> Result<()> {
        let bytes = serde_json::to_vec(data).map_err(|_| StoreError::InvalidInput)?;
        self.store
            .directory
            .write_file(name, &bytes, || {
                self.lock
                    .check_owned()
                    .map_err(|_| MemoryErrorCode::StorageUnavailable)
            })
            .map_err(map_error)
    }
}

fn read_document(directory: &BoundDirectory, name: &str, limit: usize) -> Result<Option<Value>> {
    directory
        .read_file(name, limit)
        .map_err(map_error)?
        .map(|bytes| serde_json::from_slice(&bytes).map_err(|_| StoreError::HistoryCorrupt))
        .transpose()
}

fn map_error(error: MemoryErrorCode) -> StoreError {
    match error {
        MemoryErrorCode::PathEscape => StoreError::OutOfScope,
        _ => StoreError::ReadFailed,
    }
}

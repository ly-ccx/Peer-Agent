//! The legacy Automation writer never participated in a cross-process lock.
//! Callers may inspect it at startup. Only the explicit, already-drained
//! cutover path can install the new writer floor.
use super::Result;
use crate::{BoundDirectory, DirectoryLock, StoreError};
use peer_protocol::memory::MemoryErrorCode;
use serde_json::{Value, json};
use std::{path::Path, time::Duration};

const DEFINITIONS: &str = "definitions.json";
const RUNTIME: &str = "runtime.json";
const FILE_LIMIT: usize = 32 * 1024 * 1024;
const RUN_LIMIT: usize = 2 * 1024 * 1024;
pub const LEGACY_WRITER_FLOOR: u64 = 2;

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
            ) || !document["definitions"].is_array())
        {
            return Err(StoreError::HistoryCorrupt);
        }
        Ok(document)
    }

    pub fn runtime(&self) -> Result<Value> {
        let document = read_document(&self.directory, RUNTIME, FILE_LIMIT)?.unwrap_or_else(|| {
            json!({
                "schemaVersion":1,"runtime":{"globallyPaused":false,"activeRunIds":[]},
            })
        });
        if document["schemaVersion"] != 1 || !document["runtime"].is_object() {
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
    pub fn visit_runs(&self, mut visit: impl FnMut(Value) -> Result<()>) -> Result<()> {
        let runs = match self.store.directory.child("runs", false) {
            Ok(runs) => runs,
            Err(MemoryErrorCode::NotFound) => return Ok(()),
            Err(error) => return Err(map_error(error)),
        };
        for file in runs.names().map_err(map_error)? {
            let Some(id) = file.strip_suffix(".json") else {
                continue;
            };
            if id.is_empty()
                || !id
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || b"-_".contains(&byte))
            {
                return Err(StoreError::HistoryCorrupt);
            }
            let run = read_document(&runs, &file, RUN_LIMIT)?.ok_or(StoreError::VersionChanged)?;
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
        Ok(())
    }

    pub fn fence(&self, mut definitions: Value, mut runtime: Value) -> Result<()> {
        self.lock.check_owned()?;
        definitions["schemaVersion"] = json!(LEGACY_WRITER_FLOOR);
        definitions["minimumWriterVersion"] = json!(LEGACY_WRITER_FLOOR);
        runtime["runtime"]["globallyPaused"] = json!(true);
        self.write(RUNTIME, &runtime)?;
        self.write(DEFINITIONS, &definitions)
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

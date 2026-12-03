//! Persist only user read markers. Activity and completion remain projections.
use crate::{BoundDirectory, DirectoryLock, StoreError, valid_id};
use peer_protocol::memory::MemoryErrorCode;
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, path::Path, time::Duration};

#[derive(Default, Deserialize, Serialize)]
struct Markers {
    completions: BTreeMap<String, Vec<String>>,
    operations: BTreeMap<String, String>,
}

pub struct PresenceReads<'a> {
    home: &'a Path,
}

impl<'a> PresenceReads<'a> {
    pub fn new(home: &'a Path) -> Self {
        Self { home }
    }

    fn directory(&self, create: bool) -> Result<Option<BoundDirectory>, StoreError> {
        match BoundDirectory::open(self.home).and_then(|root| root.child("presence", create)) {
            Ok(directory) => Ok(Some(directory)),
            Err(MemoryErrorCode::NotFound) if !create => Ok(None),
            Err(_) => Err(StoreError::ReadFailed),
        }
    }

    fn load(directory: &BoundDirectory, name: &str) -> Result<Markers, StoreError> {
        directory
            .read_file(name, 1024 * 1024)
            .map_err(|_| StoreError::ReadFailed)?
            .map_or_else(
                || Ok(Markers::default()),
                |bytes| serde_json::from_slice(&bytes).map_err(|_| StoreError::ReadFailed),
            )
    }

    fn name(entity: &str) -> Result<String, StoreError> {
        if !valid_id(entity, false) {
            return Err(StoreError::InvalidInput);
        }
        Ok(format!("{entity}.json"))
    }

    pub fn is_read(&self, entity: &str, completion: &str) -> Result<bool, StoreError> {
        let name = Self::name(entity)?;
        let Some(directory) = self.directory(false)? else {
            return Ok(false);
        };
        Ok(Self::load(&directory, &name)?
            .completions
            .contains_key(completion))
    }

    pub fn mark(
        &self,
        entity: &str,
        completion: &str,
        operation: &str,
        observe: impl FnOnce() -> bool,
    ) -> Result<bool, StoreError> {
        let name = Self::name(entity)?;
        if completion.len() > 256
            || operation.is_empty()
            || operation.len() > 128
            || operation.chars().any(char::is_control)
        {
            return Err(StoreError::InvalidInput);
        }
        let directory = self.directory(true)?.ok_or(StoreError::CommitUncertain)?;
        let lock = DirectoryLock::acquire(
            &directory.path().join(&name),
            Duration::from_millis(750),
            None,
        )?;
        let mut markers = Self::load(&directory, &name)?;
        if let Some(previous) = markers.operations.get(operation) {
            return if previous == completion {
                Ok(false)
            } else {
                Err(StoreError::Conflict)
            };
        }
        if !markers.completions.contains_key(completion) && !observe() {
            return Err(StoreError::NotFound);
        }
        let changed = !markers.completions.contains_key(completion);
        markers
            .completions
            .entry(completion.to_owned())
            .or_default()
            .push(operation.to_owned());
        markers
            .operations
            .insert(operation.to_owned(), completion.to_owned());
        let bytes = serde_json::to_vec(&markers).map_err(|_| StoreError::CommitUncertain)?;
        if bytes.len() > 1024 * 1024 {
            return Err(StoreError::HistoryLimit);
        }
        directory
            .write_file(&name, &bytes, || {
                lock.check_owned()
                    .map_err(|_| MemoryErrorCode::StorageUnavailable)
            })
            .map_err(|_| StoreError::CommitUncertain)?;
        Ok(changed)
    }
}

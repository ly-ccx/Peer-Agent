//! Per-record validation and source observations for canonical conversations.
use crate::{HistorySnapshot, StoreError, durable_jsonl as log, files, history::source_revision};
use peer_protocol::{PersistedHistory, decode_json_bounded};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::{HashMap, VecDeque},
    io::Write,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, OnceLock, atomic::AtomicBool},
};

#[derive(Clone)]
pub(crate) struct IndexRow {
    pub metadata: Value,
    pub version: Option<files::FileIdentity>,
    digest: [u8; 32],
}

pub(crate) fn find_index_row(
    path: &Path,
    id: &str,
    cancel: Option<&AtomicBool>,
) -> Result<Option<IndexRow>, StoreError> {
    let mut selected = None;
    let version = log::scan_records(path, cancel, |bytes, row| {
        if let Some(row) = row.filter(|row| row["id"] == id) {
            if selected.is_some() {
                return Err(StoreError::HistoryCorrupt);
            }
            selected = Some((row, digest(bytes)));
        }
        Ok(())
    })?;
    Ok(selected.map(|(metadata, digest)| IndexRow {
        metadata,
        version,
        digest,
    }))
}

/// A stable read of shared conversation metadata. Each row is hashed from
/// its original bytes and the whole snapshot is fenced by the index identity.
pub struct ConversationIndexSnapshot {
    version: Option<files::FileIdentity>,
    rows: HashMap<String, IndexRow>,
}

impl ConversationIndexSnapshot {
    pub fn metadata(&self, id: &str) -> Option<&Value> {
        self.rows.get(id).map(|row| &row.metadata)
    }

    pub(crate) fn check(&self, path: &Path) -> Result<(), StoreError> {
        if files::identity(path)? != self.version {
            return Err(StoreError::VersionChanged);
        }
        Ok(())
    }
}

type IndexVersion = (files::SourceRevision, Arc<ConversationIndexSnapshot>);
type IndexSlot = Arc<Mutex<Option<IndexVersion>>>;
type CachedIndex = (PathBuf, IndexSlot);

pub(crate) fn read_index_snapshot(
    path: &Path,
) -> Result<Arc<ConversationIndexSnapshot>, StoreError> {
    static CACHE: OnceLock<Mutex<VecDeque<CachedIndex>>> = OnceLock::new();
    const MAX_CACHED_BYTES: u64 = 16 * 1024 * 1024;
    const MAX_CACHED_ROOTS: usize = 2;
    let cache = CACHE.get_or_init(Mutex::default);
    let slot = {
        let mut entries = cache
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let entry = entries
            .iter()
            .position(|(p, _)| p == path)
            .and_then(|index| entries.remove(index))
            .unwrap_or_else(|| (path.to_owned(), Arc::new(Mutex::new(None))));
        let slot = Arc::clone(&entry.1);
        entries.push_front(entry);
        entries.truncate(MAX_CACHED_ROOTS);
        slot
    };
    let mut slot = slot.lock().unwrap_or_else(|e| e.into_inner());
    let version = files::SourceRevision::read(path)?;
    if let Some((_, data)) = slot.as_ref().filter(|(cached, _)| cached == &version) {
        return Ok(Arc::clone(data));
    }
    let mut rows = HashMap::new();
    let identity = log::scan_records(path, None, |bytes, row| {
        if let Some(metadata) = row {
            let id = message_id(&metadata)?.to_owned();
            if rows.insert(id, (metadata, digest(bytes))).is_some() {
                return Err(StoreError::HistoryCorrupt);
            }
        }
        Ok(())
    })?;
    if files::SourceRevision::read(path)? != version {
        return Err(StoreError::VersionChanged);
    }
    let snapshot = Arc::new(ConversationIndexSnapshot {
        version: identity.clone(),
        rows: rows
            .into_iter()
            .map(|(id, (metadata, digest))| {
                (
                    id,
                    IndexRow {
                        metadata,
                        digest,
                        version: identity.clone(),
                    },
                )
            })
            .collect(),
    });
    if version.size() <= MAX_CACHED_BYTES {
        *slot = Some((version, Arc::clone(&snapshot)));
    }
    Ok(snapshot)
}

fn digest(bytes: &[u8]) -> [u8; 32] {
    Sha256::digest(bytes.strip_suffix(b"\n").unwrap_or(bytes)).into()
}

/// Replaces just the selected record. Other rows retain their exact bytes and
/// can grow independently of the conversation being committed.
pub(crate) fn prepare_index(
    path: &Path,
    id: &str,
    version: &Option<files::FileIdentity>,
    replacement: &[u8],
    cancel: Option<&AtomicBool>,
) -> Result<tempfile::NamedTempFile, StoreError> {
    let mut temp = log::replacement(path)?;
    let found = log::scan_records(path, cancel, |bytes, row| {
        write(
            &mut temp,
            if row.is_some_and(|row| row["id"] == id) {
                replacement
            } else {
                bytes
            },
        )
    })?;
    if &found != version {
        return Err(StoreError::VersionChanged);
    }
    Ok(temp)
}

pub(crate) fn write(writer: &mut impl Write, bytes: &[u8]) -> Result<(), StoreError> {
    writer.write_all(bytes).map_err(|_| StoreError::ReadFailed)
}

pub(crate) fn message_id(row: &Value) -> Result<&str, StoreError> {
    row["id"]
        .as_str()
        .filter(|id| (1..=200).contains(&id.len()))
        .ok_or(StoreError::HistoryCorrupt)
}

pub(crate) fn read_marker(path: &Path, id: &str) -> Result<Option<Value>, StoreError> {
    let bytes = files::read(path, log::MAX_BYTES).map_err(|error| match error {
        StoreError::HistoryLimit => StoreError::StreamStateInvalid,
        other => other,
    })?;
    bytes
        .map(|bytes| {
            let marker = decode_json_bounded(&bytes, log::RECORD_LIMITS)
                .map_err(|_| StoreError::StreamStateInvalid)?
                .value;
            if marker["version"].as_f64() != Some(1.0)
                || marker["conversationId"] != id
                || !marker["patch"].is_object()
                || message_id_value(&marker["messageId"]).is_none()
            {
                return Err(StoreError::StreamStateInvalid);
            }
            Ok(marker)
        })
        .transpose()
}

fn message_id_value(value: &Value) -> Option<&str> {
    value.as_str().filter(|id| (1..=200).contains(&id.len()))
}

pub(crate) struct ConversationRecords<'a> {
    pub id: &'a str,
    pub index: PathBuf,
    pub body: PathBuf,
    pub stream: PathBuf,
    pub row: IndexRow,
    pub revision: u64,
    pub body_version: Option<files::FileIdentity>,
    pub stream_version: Option<files::FileIdentity>,
    pub marker: Option<Value>,
}

impl<'a> ConversationRecords<'a> {
    pub fn open(
        directory: &Path,
        id: &'a str,
        cancel: Option<&AtomicBool>,
    ) -> Result<Self, StoreError> {
        let index = directory.join("index.jsonl");
        let row = find_index_row(&index, id, cancel)?.ok_or(StoreError::NotFound)?;
        Self::from_index_row(directory, id, index, row)
    }

    pub fn open_for_read(directory: &Path, id: &'a str) -> Result<Self, StoreError> {
        let index = directory.join("index.jsonl");
        let snapshot = read_index_snapshot(&index)?;
        snapshot.check(&index)?;
        let row = snapshot.rows.get(id).cloned().ok_or(StoreError::NotFound)?;
        Self::from_index_row(directory, id, index, row)
    }

    fn from_index_row(
        directory: &Path,
        id: &'a str,
        index: PathBuf,
        row: IndexRow,
    ) -> Result<Self, StoreError> {
        let body = directory.join(format!("{id}.jsonl"));
        let stream = directory.join(format!("{id}.stream.json"));
        let revision = if row.metadata["contentRevision"].is_null() {
            0
        } else {
            crate::conversation_write::revision(&row.metadata)?
        };
        let body_version = files::identity(&body)?;
        let stream_version = files::identity(&stream)?;
        let marker = read_marker(&stream, id)?;
        let records = Self {
            id,
            index,
            body,
            stream,
            row,
            revision,
            body_version,
            stream_version,
            marker,
        };
        records.check()?;
        Ok(records)
    }

    pub fn excluded(&self) -> Option<&str> {
        self.marker
            .as_ref()
            .and_then(|marker| marker["messageId"].as_str())
    }

    /// Validate all records, including the provisional suffix. The projection
    /// receives the committed flag and exact bytes of each canonical record.
    pub fn scan(
        &self,
        cancel: Option<&AtomicBool>,
        mut visit: impl FnMut(&[u8], Option<Value>, bool) -> Result<(), StoreError>,
    ) -> Result<u64, StoreError> {
        let excluded = self.excluded();
        let mut committed = true;
        let mut count = 0;
        let observed = log::scan_records(&self.body, cancel, |bytes, row| {
            if let Some(row) = &row {
                let id = message_id(row)?;
                if excluded == Some(id) {
                    committed = false;
                }
                count += 1;
            }
            visit(bytes, row, committed)
        });
        self.check()?;
        if observed? != self.body_version {
            return Err(StoreError::VersionChanged);
        }
        if excluded.is_some() && committed {
            return Err(StoreError::StreamTargetMissing);
        }
        Ok(count)
    }

    pub fn check(&self) -> Result<(), StoreError> {
        if files::identity(&self.index)? != self.row.version
            || files::identity(&self.body)? != self.body_version
            || files::identity(&self.stream)? != self.stream_version
        {
            return Err(StoreError::VersionChanged);
        }
        Ok(())
    }

    pub fn indexed_count(&self, count: u64) -> Result<u64, StoreError> {
        let indexed = self.row.metadata["messageCount"]
            .as_u64()
            .ok_or(StoreError::HistoryCorrupt)?;
        if indexed > count || (self.body_version.is_none() && self.revision > 0) {
            return Err(StoreError::HistoryMissing);
        }
        Ok(indexed)
    }

    pub fn prepare_index(
        &self,
        metadata: &Value,
        cancel: Option<&AtomicBool>,
    ) -> Result<(tempfile::NamedTempFile, Vec<u8>), StoreError> {
        let encoded = log::encode_record(metadata)?;
        let temp = prepare_index(&self.index, self.id, &self.row.version, &encoded, cancel)?;
        Ok((temp, encoded))
    }

    pub fn accept_index(
        &mut self,
        metadata: Value,
        encoded: &[u8],
        revision: u64,
    ) -> Result<(), StoreError> {
        self.row = IndexRow {
            metadata,
            version: files::identity(&self.index)?,
            digest: digest(encoded),
        };
        self.revision = revision;
        self.check()
    }

    pub fn snapshot(&self, messages: Vec<Value>) -> HistorySnapshot {
        self.build_snapshot(
            self.revision,
            self.row.digest,
            self.row.version.clone(),
            self.body_version.clone(),
            self.stream_version.clone(),
            self.excluded().map(str::to_owned),
            messages,
        )
    }

    pub fn published_snapshot(
        &self,
        revision: u64,
        encoded_meta: Option<&[u8]>,
        excluded: Option<String>,
        messages: Vec<Value>,
    ) -> Result<HistorySnapshot, StoreError> {
        Ok(self.build_snapshot(
            revision,
            encoded_meta.map_or(self.row.digest, digest),
            files::identity(&self.index)?,
            files::identity(&self.body)?,
            files::identity(&self.stream)?,
            excluded,
            messages,
        ))
    }

    #[allow(clippy::too_many_arguments)]
    fn build_snapshot(
        &self,
        revision: u64,
        index_digest: [u8; 32],
        index_version: Option<files::FileIdentity>,
        body: Option<files::FileIdentity>,
        stream: Option<files::FileIdentity>,
        excluded: Option<String>,
        messages: Vec<Value>,
    ) -> HistorySnapshot {
        HistorySnapshot {
            history: PersistedHistory {
                conversation_id: self.id.to_owned(),
                content_revision: revision,
                messages,
                excluded_from_message_id: excluded,
                requires_runtime_check: true,
            },
            source_revision: source_revision(&index_digest, &[body, stream]),
            index_version,
        }
    }
}

pub(crate) fn update_metadata(
    metadata: &mut Value,
    count: u64,
    revision: u64,
    at: &str,
    preview: Option<Value>,
) {
    metadata["messageCount"] = json!(count);
    metadata["contentRevision"] = json!(revision);
    metadata["contextSnapshot"] = Value::Null;
    metadata["updatedAt"] = json!(at);
    crate::conversation_preview::set_preview(metadata, preview);
}

/// Recent compatible messages returned in a receipt or explicitly selected
/// for context. The budget caps the retained window, never the scanned file.
pub(crate) struct RecentRows {
    rows: VecDeque<(usize, Value)>,
    bytes: usize,
    budget: usize,
    limit: usize,
}

impl RecentRows {
    pub fn new(limit: usize, budget: usize) -> Self {
        Self {
            rows: VecDeque::new(),
            bytes: 0,
            budget,
            limit,
        }
    }

    pub fn push(&mut self, row: Value, bytes: usize) {
        if self.limit == 0 {
            return;
        }
        while !self.rows.is_empty()
            && (self.rows.len() >= self.limit || self.bytes + bytes > self.budget)
        {
            self.bytes -= self.rows.pop_front().unwrap().0;
        }
        // Keep a single individually valid record even if it fills the window.
        self.bytes += bytes;
        self.rows.push_back((bytes, row));
    }

    pub fn bytes(&self) -> usize {
        self.bytes
    }

    pub fn into_rows_with_budget(mut self, budget: usize) -> Vec<Value> {
        while self.bytes > budget {
            self.bytes -= self.rows.pop_front().unwrap().0;
        }
        self.into_rows()
    }

    pub fn into_rows(self) -> Vec<Value> {
        self.rows.into_iter().map(|(_, row)| row).collect()
    }
}

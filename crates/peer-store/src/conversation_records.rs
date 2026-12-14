//! Per-record validation and source observations for canonical conversations.
use crate::{HistorySnapshot, StoreError, durable_jsonl as log, files, history::source_revision};
use peer_protocol::{PersistedHistory, decode_json_bounded};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::{HashMap, VecDeque},
    io::{BufRead, BufReader, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, OnceLock, atomic::AtomicBool},
};

#[cfg(feature = "test-fixtures")]
type SampleHook = std::rc::Rc<dyn Fn(&str, &str)>;
#[cfg(feature = "test-fixtures")]
thread_local! {
    static SAMPLE_HOOK: std::cell::RefCell<Option<SampleHook>> = Default::default();
}
#[cfg(feature = "test-fixtures")]
impl crate::ConversationStore {
    pub fn fixture_sample_hook(hook: impl Fn(&str, &str) + 'static) -> impl Drop {
        struct Reset(Option<SampleHook>);
        impl Drop for Reset {
            fn drop(&mut self) {
                SAMPLE_HOOK.with(|slot| slot.replace(self.0.take()));
            }
        }
        Reset(SAMPLE_HOOK.with(|slot| slot.replace(Some(std::rc::Rc::new(hook)))))
    }
}
#[cfg(feature = "test-fixtures")]
fn sample_hook(id: &str, phase: &str) {
    if let Some(hook) = SAMPLE_HOOK.with(|slot| slot.borrow().clone()) {
        hook(id, phase);
    }
}

#[derive(Clone)]
pub(crate) struct IndexRow {
    pub metadata: Value,
    pub version: Option<files::FileIdentity>,
    digest: [u8; 32],
}

pub(crate) fn indexed(path: &Path, id: &str) -> Option<IndexRow> {
    let (raw, version) = crate::store_index::metadata(path, id)?;
    let metadata = decode_json_bounded(&raw, log::RECORD_LIMITS).ok()?.value;
    if metadata["id"] != id {
        return None;
    }
    Some(IndexRow {
        metadata,
        version,
        digest: digest(&raw),
    })
}

pub(crate) fn find_index_row(
    path: &Path,
    id: &str,
    cancel: Option<&AtomicBool>,
) -> Result<Option<IndexRow>, StoreError> {
    log::check_cancel(cancel)?;
    if let Some(row) = indexed(path, id) {
        return Ok(Some(row));
    }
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
    read_cached_index(path, None)
}

fn read_cached_index(
    path: &Path,
    _sampling_id: Option<&str>,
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
            #[cfg(feature = "test-fixtures")]
            if rows.is_empty()
                && let Some(id) = _sampling_id
            {
                sample_hook(id, "index_scan");
            }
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
pub(crate) enum IndexPublication {
    Entity(Value),
    Snapshot(tempfile::NamedTempFile),
}
pub(crate) fn publish_index(
    path: &Path,
    index: IndexPublication,
    before: &Option<files::FileIdentity>,
    cancel: Option<&AtomicBool>,
    check: impl FnMut() -> Result<(), StoreError>,
) -> Result<(), StoreError> {
    log::check_cancel(cancel)?;
    match index {
        IndexPublication::Snapshot(temp) => {
            log::publish_replacement(path, temp, before, cancel, check)
        }
        IndexPublication::Entity(row) => {
            crate::store_index::entities::single(path, row, before, check)
        }
    }
}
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

#[cfg(windows)]
pub(crate) type WindowsSourceKeys = [Option<(u64, u64)>; 2];

// NTFS can reuse creation time on replacement. Keep physical IDs as an
// in-memory witness alongside the portable conversation source revision.
#[cfg(windows)]
pub(crate) fn windows_source_keys(
    body: &Path,
    has_body: bool,
    stream: &Path,
    has_stream: bool,
) -> Result<WindowsSourceKeys, StoreError> {
    let observe = |path: &Path, present: bool| {
        present
            .then(|| crate::platform::physical_file_key(path))
            .transpose()
    };
    Ok([observe(body, has_body)?, observe(stream, has_stream)?])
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
    #[cfg(windows)]
    windows_source_keys: WindowsSourceKeys,
    pub marker: Option<Value>,
    revalidate_target: bool,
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
        if let Some(row) = indexed(&index, id) {
            #[cfg(feature = "test-fixtures")]
            sample_hook(id, "index_scan");
            return Self::from_index_row(directory, id, index, row);
        }
        let snapshot = read_cached_index(&index, Some(id))?;
        snapshot.check(&index)?;
        let row = snapshot.rows.get(id).cloned().ok_or(StoreError::NotFound)?;
        Self::from_index_row(directory, id, index, row)
    }

    /// Optimistic execution reads can outlive an unrelated index publication.
    /// Only sampling the target row requires the writer lock order, never folding its body.
    pub fn open_execution_read(directory: &Path, id: &'a str) -> Result<Self, StoreError> {
        #[cfg(feature = "test-fixtures")]
        sample_hook(id, "before_index");
        let mut records = match Self::open_for_read(directory, id) {
            Err(StoreError::VersionChanged) => {
                let _held = crate::conversation_write::locks(directory, Some(id), None)?;
                Self::open(directory, id, None)?
            }
            result => result?,
        };
        records.revalidate_target = true;
        Ok(records)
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
        #[cfg(windows)]
        let windows_source_keys = windows_source_keys(
            &body,
            body_version.is_some(),
            &stream,
            stream_version.is_some(),
        )?;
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
            #[cfg(windows)]
            windows_source_keys,
            marker,
            revalidate_target: false,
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
                #[cfg(feature = "test-fixtures")]
                if count == 0 && self.revalidate_target {
                    sample_hook(self.id, "body_scan");
                }
                let id = message_id(row)?;
                if excluded == Some(id) {
                    committed = false;
                }
                count += 1;
            }
            visit(bytes, row, committed)
        });
        #[cfg(feature = "test-fixtures")]
        if self.revalidate_target {
            sample_hook(self.id, "after_scan");
        }
        self.check()?;
        if observed? != self.body_version {
            return Err(StoreError::VersionChanged);
        }
        if excluded.is_some() && committed {
            return Err(StoreError::StreamTargetMissing);
        }
        // Recheck a body-ahead execution read as part of the same cancellable scan.
        // A writer already holds the locks and handles count mismatches itself.
        if self.revalidate_target
            && self.row.metadata["messageCount"]
                .as_u64()
                .is_some_and(|indexed| indexed < count)
        {
            return Err(match self.index_published_after_scan(count, cancel) {
                Ok(true) => StoreError::VersionChanged,
                Err(StoreError::Cancelled) => StoreError::Cancelled,
                Ok(false) | Err(_) => StoreError::CommitUncertain,
            });
        }
        Ok(count)
    }

    /// Read an ID collision at its previously validated canonical byte offset.
    pub(crate) fn cached_record(&self, offset: u64) -> Option<Value> {
        let (mut file, version) = files::open_logical(&self.body, u64::MAX).ok()??;
        if Some(&version) != self.body_version.as_ref() {
            return None;
        }
        file.seek(SeekFrom::Start(offset)).ok()?;
        let mut bytes = Vec::new();
        BufReader::new(file)
            .take(log::MAX_BYTES as u64 + 2)
            .read_until(b'\n', &mut bytes)
            .ok()?;
        let payload = bytes.strip_suffix(b"\n")?;
        let row = decode_json_bounded(payload, log::RECORD_LIMITS).ok()?.value;
        self.check().ok()?;
        Some(row)
    }

    pub fn check(&self) -> Result<(), StoreError> {
        if files::identity(&self.index)? != self.row.version {
            if !self.revalidate_target {
                return Err(StoreError::VersionChanged);
            }
            let directory = self.index.parent().ok_or(StoreError::InvalidInput)?;
            let _held = crate::conversation_write::locks(directory, Some(self.id), None)?;
            let current = find_index_row(&self.index, self.id, None)?;
            if current
                .as_ref()
                .is_none_or(|row| row.digest != self.row.digest)
            {
                return Err(
                    StoreError::VersionChanged.log_storage_error("conversation", "index_row")
                );
            }
            return self.check_body_stream();
        }
        self.check_body_stream()
    }

    fn check_body_stream(&self) -> Result<(), StoreError> {
        if files::identity(&self.body)? != self.body_version
            || files::identity(&self.stream)? != self.stream_version
        {
            return Err(StoreError::VersionChanged.log_storage_error("conversation", "body_stream"));
        }
        #[cfg(windows)]
        if windows_source_keys(
            &self.body,
            self.body_version.is_some(),
            &self.stream,
            self.stream_version.is_some(),
        )? != self.windows_source_keys
        {
            return Err(StoreError::VersionChanged
                .log_storage_error("conversation", "body_stream_identity"));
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

    fn index_published_after_scan(
        &self,
        count: u64,
        cancel: Option<&AtomicBool>,
    ) -> Result<bool, StoreError> {
        #[cfg(windows)]
        let body_key = crate::platform::physical_file_key(&self.body)?;
        #[cfg(feature = "test-fixtures")]
        sample_hook(self.id, "body_ahead");
        let directory = self.index.parent().ok_or(StoreError::InvalidInput)?;
        let held = crate::conversation_write::locks(directory, Some(self.id), cancel)?;
        let published = find_index_row(&self.index, self.id, cancel)?.is_some_and(|row| {
            row.digest != self.row.digest
                && row.version != self.row.version
                && row.metadata["messageCount"].as_u64() == Some(count)
                && row.metadata["contentRevision"]
                    .as_u64()
                    .is_some_and(|v| v > self.revision)
        });
        self.check_body_stream()?;
        #[cfg(windows)]
        if body_key != crate::platform::physical_file_key(&self.body)? {
            return Ok(false);
        }
        for lock in &held {
            lock.check_owned()?;
        }
        Ok(published)
    }

    pub fn prepare_index(
        &self,
        metadata: &Value,
        cancel: Option<&AtomicBool>,
    ) -> Result<(IndexPublication, Vec<u8>), StoreError> {
        let encoded = log::encode_record(metadata)?;
        if crate::store_index::entities::writable(&self.index)? {
            return Ok((IndexPublication::Entity(metadata.clone()), encoded));
        }
        let temp = prepare_index(&self.index, self.id, &self.row.version, &encoded, cancel)?;
        Ok((IndexPublication::Snapshot(temp), encoded))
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
        let snapshot = self.build_snapshot(
            self.revision,
            &self.row.metadata,
            self.row.digest,
            self.row.version.clone(),
            self.body_version.clone(),
            self.stream_version.clone(),
            self.excluded().map(str::to_owned),
            messages,
        );
        #[cfg(windows)]
        let snapshot = snapshot.with_windows_source_keys(self.windows_source_keys);
        snapshot
    }

    pub fn published_snapshot(
        &self,
        revision: u64,
        encoded_meta: Option<&[u8]>,
        excluded: Option<String>,
        messages: Vec<Value>,
    ) -> Result<HistorySnapshot, StoreError> {
        let published_meta = encoded_meta
            .map(serde_json::from_slice::<Value>)
            .transpose()
            .map_err(|_| StoreError::HistoryCorrupt)?;
        let index = files::identity(&self.index)?;
        let body = files::identity(&self.body)?;
        let stream = files::identity(&self.stream)?;
        #[cfg(windows)]
        let keys = windows_source_keys(&self.body, body.is_some(), &self.stream, stream.is_some())?;
        let snapshot = self.build_snapshot(
            revision,
            published_meta.as_ref().unwrap_or(&self.row.metadata),
            encoded_meta.map_or(self.row.digest, digest),
            index,
            body,
            stream,
            excluded,
            messages,
        );
        #[cfg(windows)]
        let snapshot = snapshot.with_windows_source_keys(keys);
        Ok(snapshot)
    }

    #[allow(clippy::too_many_arguments)]
    fn build_snapshot(
        &self,
        revision: u64,
        metadata: &Value,
        index_digest: [u8; 32],
        index_version: Option<files::FileIdentity>,
        body: Option<files::FileIdentity>,
        stream: Option<files::FileIdentity>,
        excluded: Option<String>,
        messages: Vec<Value>,
    ) -> HistorySnapshot {
        let files = [body, stream];
        let strict = source_revision(&index_digest, &files);
        HistorySnapshot {
            history: PersistedHistory {
                conversation_id: self.id.to_owned(),
                content_revision: revision,
                messages,
                excluded_from_message_id: excluded,
                requires_runtime_check: true,
            },
            execution: crate::history::ExecutionSource::new(&strict, metadata, &files),
            source_revision: strict,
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
#[derive(Clone)]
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

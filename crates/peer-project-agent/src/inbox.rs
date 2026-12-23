//! Durable project inbox (`project-runtime/<workspaceId>/inbox.jsonl`,
//! `inbox-cursor.json`, and `inbox-<day>.jsonl.gz` archives).
//!
//! Matches `packages/runtime-node/src/project-agent/project-inbox.mjs` (ADR 80/85):
//! - Append-only JSONL with monotonic `seq`, deduplicated by `eventId` across active and gzip archives.
//! - 2-second merge window batches concurrent events for a single wake turn.
//! - Cursor advances only on `commit_batch` with `ok = true`.

use crate::{ProjectError, atomic_write, is_valid_workspace_id, now_iso, parse_iso_ms};
use flate2::{Compression, read::GzDecoder, write::GzEncoder};
use peer_store::{DirectoryLock, SourceRevision};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    fs::{self, File, OpenOptions},
    io::{self, BufRead, BufReader, Read, Write},
    path::{Path, PathBuf},
    sync::Mutex,
    time::Duration,
};

pub const DEFAULT_MERGE_WINDOW_MS: i64 = 2_000;
pub const DEFAULT_MAX_BYTES: u64 = 20 * 1024 * 1024;
pub const DEFAULT_ARCHIVE_AFTER_MS: i64 = 7 * 24 * 60 * 60 * 1000;
const LOCK_TIMEOUT: Duration = Duration::from_secs(5);
const UNSCOPED_DIR: &str = "_unscoped";
const MAX_IDLE_INBOXES: usize = 1024;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PendingRow<'a> {
    event_id: &'a str,
    seq: u64,
}

fn event_sequence(event: &Value) -> Option<u64> {
    event["eventId"].as_str().filter(|id| !id.is_empty())?;
    event["seq"].as_u64().filter(|&seq| seq > 0)
}

fn scan_pending(mut reader: impl BufRead, cursor: u64) -> io::Result<bool> {
    let mut line = String::new();
    while reader.read_line(&mut line)? != 0 {
        let possible = serde_json::from_str::<PendingRow<'_>>(&line)
            .map_or(true, |row| !row.event_id.is_empty() && row.seq > cursor);
        // Validate prospective hits with the same JSON semantics as the
        // batch reader. The fallback accepts escaped strings and last-wins
        // duplicate JSON keys, which a derived borrowed struct cannot decode.
        if possible
            && serde_json::from_str::<Value>(&line)
                .ok()
                .and_then(|event| event_sequence(&event))
                .is_some_and(|seq| seq > cursor)
        {
            return Ok(true);
        }
        line.clear();
    }
    Ok(false)
}

fn pending_in_file(file: File, cursor: u64, known_utf8: bool) -> io::Result<bool> {
    let mut reader = BufReader::new(file);
    if !scan_pending(&mut reader, cursor)? {
        return Ok(false);
    }
    if !known_utf8 {
        // The batch reader rejects an invalid UTF-8 file as a whole. Stop
        // parsing events at the first hit, but validate the remaining bytes
        // of a new file version before reporting a batch that cannot be read.
        let mut line = String::new();
        while reader.read_line(&mut line)? != 0 {
            line.clear();
        }
    }
    Ok(true)
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InboxCursor {
    pub seq: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updated_at: Option<String>,
}

const DELIVERY_RETRY_DELAYS_MS: [i64; 2] = [15_000, 60_000];

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PendingDelivery {
    pub revision: String,
    #[serde(default)]
    pub stage: DeliveryStage,
    pub attempts: usize,
    pub next_attempt_ms: Option<i64>,
    pub last_error: Option<String>,
}

impl PendingDelivery {
    pub fn new(revision: &str) -> Self {
        Self {
            revision: revision.into(),
            stage: DeliveryStage::Wake,
            attempts: 0,
            next_attempt_ms: Some(0),
            last_error: None,
        }
    }

    pub fn is_due(&self, now_ms: i64) -> bool {
        self.next_attempt_ms.is_some_and(|next| now_ms >= next)
    }

    pub fn record_failure(&mut self, now_ms: i64, reason: &str) {
        self.next_attempt_ms = DELIVERY_RETRY_DELAYS_MS
            .get(self.attempts)
            .map(|delay| now_ms.saturating_add(*delay));
        self.attempts = self.attempts.saturating_add(1);
        self.last_error = Some(reason.into());
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum DeliveryStage {
    #[default]
    Wake,
    Digest,
    Settlement,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct CursorDocument {
    #[serde(flatten)]
    pub cursor: InboxCursor,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub pending_deliveries: BTreeMap<String, PendingDelivery>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    failed_wake: Option<FailedWake>,
}

/// Persist dispatch identity and cursor boundary. Delivery events are rebuilt
/// against the current unsettled result revision.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct FailedWake {
    conversation_id: String,
    pub turn_id: String,
    through_seq: u64,
    pub event_ids: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    delivery_event_ids: Vec<String>,
    pub retry_requested: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct InboxBatch {
    pub events: Vec<Value>,
    pub through_seq: u64,
    pub wait_ms: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppendResult {
    pub appended: usize,
    pub duplicates: Vec<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct InboxDiagnosticSnapshot {
    pub cursor: u64,
    pub events: Vec<Value>,
}

pub(crate) fn wake_event_ids(events: &[Value]) -> Option<Vec<String>> {
    if events.is_empty() {
        return None;
    }
    events
        .iter()
        .map(|event| {
            event["eventId"]
                .as_str()
                .filter(|id| !id.is_empty())
                .map(str::to_owned)
        })
        .collect()
}

#[derive(Clone)]
struct ConsumedPrefix {
    revision: SourceRevision,
    cursor: u64,
    offset: u64,
    #[cfg(unix)]
    identity: (u64, u64),
    tail: Vec<u8>,
}

pub struct ProjectInbox {
    prefixes: Mutex<HashMap<PathBuf, ConsumedPrefix>>,
    runtime_root: PathBuf,
    merge_window_ms: i64,
    max_bytes: u64,
    archive_after_ms: i64,
    idle_inboxes: Mutex<HashMap<PathBuf, (SourceRevision, u64)>>,
}

impl ProjectInbox {
    pub fn new(data_home: impl AsRef<Path>) -> Self {
        Self {
            runtime_root: data_home.as_ref().join("project-runtime"),
            merge_window_ms: DEFAULT_MERGE_WINDOW_MS,
            max_bytes: DEFAULT_MAX_BYTES,
            archive_after_ms: DEFAULT_ARCHIVE_AFTER_MS,
            idle_inboxes: Mutex::default(),
            prefixes: Mutex::default(),
        }
    }

    pub fn with_limits(
        data_home: impl AsRef<Path>,
        merge_window_ms: i64,
        max_bytes: u64,
        archive_after_ms: i64,
    ) -> Self {
        Self {
            runtime_root: data_home.as_ref().join("project-runtime"),
            merge_window_ms: merge_window_ms.max(0),
            max_bytes: max_bytes.max(1),
            archive_after_ms: archive_after_ms.max(0),
            idle_inboxes: Mutex::default(),
            prefixes: Mutex::default(),
        }
    }

    fn dir_for(&self, workspace_id: &str) -> PathBuf {
        let dir_name = if is_valid_workspace_id(workspace_id) {
            workspace_id
        } else {
            UNSCOPED_DIR
        };
        self.runtime_root.join(dir_name)
    }

    fn inbox_file(&self, workspace_id: &str) -> PathBuf {
        self.dir_for(workspace_id).join("inbox.jsonl")
    }

    fn cursor_file(&self, workspace_id: &str) -> PathBuf {
        self.dir_for(workspace_id).join("inbox-cursor.json")
    }

    fn read_events(&self, workspace_id: &str) -> Vec<Value> {
        let file = self.inbox_file(workspace_id);
        let Ok(raw) = fs::read_to_string(&file) else {
            return Vec::new();
        };
        let mut events = Vec::new();
        for line in raw.lines() {
            if line.trim().is_empty() {
                continue;
            }
            let Ok(ev) = serde_json::from_str::<Value>(line) else {
                continue;
            };
            if event_sequence(&ev).is_some() {
                events.push(ev);
            }
        }
        events.sort_by_key(|ev| ev["seq"].as_u64().unwrap_or(0));
        events
    }

    fn known_ids(&self, workspace_id: &str, active: &[Value]) -> HashSet<String> {
        let mut ids: HashSet<String> = active
            .iter()
            .filter_map(|e| e["eventId"].as_str().map(str::to_owned))
            .collect();
        let Ok(entries) = fs::read_dir(self.dir_for(workspace_id)) else {
            return ids;
        };
        for entry in entries.flatten() {
            let name = entry.file_name();
            let Some(s) = name.to_str() else { continue };
            if !s.starts_with("inbox-") || !s.ends_with(".jsonl.gz") {
                continue;
            }
            let Ok(bytes) = fs::read(entry.path()) else {
                continue;
            };
            let mut decoder = GzDecoder::new(&bytes[..]);
            let mut text = String::new();
            if decoder.read_to_string(&mut text).is_err() {
                continue;
            }
            for line in text.lines() {
                if let Ok(ev) = serde_json::from_str::<Value>(line)
                    && let Some(id) = ev["eventId"].as_str()
                {
                    ids.insert(id.to_owned());
                }
            }
        }
        ids
    }

    pub(crate) fn read_cursor_document(&self, workspace_id: &str) -> CursorDocument {
        fs::read_to_string(self.cursor_file(workspace_id))
            .ok()
            .and_then(|raw| serde_json::from_str(&raw).ok())
            .unwrap_or_default()
    }

    pub fn read_cursor(&self, workspace_id: &str) -> InboxCursor {
        self.read_cursor_document(workspace_id).cursor
    }

    pub(crate) fn update_cursor_document(
        &self,
        workspace_id: &str,
        update: impl FnOnce(&mut CursorDocument),
    ) -> Result<CursorDocument, ProjectError> {
        let file = self.cursor_file(workspace_id);
        fs::create_dir_all(self.dir_for(workspace_id))
            .map_err(|e| ProjectError::new("IO_ERROR", e.to_string()))?;
        let _lock = DirectoryLock::acquire(&file, LOCK_TIMEOUT, None)?;
        let mut doc = match fs::read_to_string(&file) {
            Ok(raw) => serde_json::from_str(&raw)
                .map_err(|_| ProjectError::code("CORRUPT_INBOX_CURSOR"))?,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => CursorDocument::default(),
            Err(error) => return Err(ProjectError::new("IO_ERROR", error.to_string())),
        };
        let prior = doc.clone();
        update(&mut doc);
        if doc.cursor.seq > prior.cursor.seq
            && doc
                .failed_wake
                .as_ref()
                .is_some_and(|failed| doc.cursor.seq >= failed.through_seq)
        {
            doc.failed_wake = None;
        }
        if doc != prior {
            doc.cursor.updated_at = Some(now_iso());
            let body = serde_json::to_string(&doc)
                .map_err(|e| ProjectError::new("SERIALIZE_ERROR", e.to_string()))?;
            atomic_write(&file, body.as_bytes())?;
        }
        Ok(doc)
    }

    pub fn append(
        &self,
        workspace_id: &str,
        incoming: &[Value],
    ) -> Result<AppendResult, ProjectError> {
        let file = self.inbox_file(workspace_id);
        let dir = self.dir_for(workspace_id);
        fs::create_dir_all(&dir).map_err(|e| ProjectError::new("IO_ERROR", e.to_string()))?;
        let _lock = DirectoryLock::acquire(&file, LOCK_TIMEOUT, None)?;
        let existing = self.read_events(workspace_id);
        let mut seen = self.known_ids(workspace_id, &existing);
        let mut seq = existing
            .iter()
            .filter_map(|e| e["seq"].as_u64())
            .max()
            .unwrap_or(0)
            .max(self.read_cursor(workspace_id).seq);
        let mut appended = 0usize;
        let mut duplicates = Vec::new();
        let mut lines = String::new();
        use crate::memory::policy::{PolicyGate, SourceAdmission};
        let source_gate = incoming
            .iter()
            .any(crate::memory::is_task_end_event)
            .then(|| {
                self.runtime_root
                    .parent()
                    .and_then(|root| PolicyGate::open(root, workspace_id).ok())
            })
            .flatten();
        let stamp = now_iso();
        for ev in incoming {
            let Some(obj) = ev.as_object() else { continue };
            let Some(event_id) = obj
                .get("eventId")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            else {
                continue;
            };
            if !seen.insert(event_id.to_owned()) {
                duplicates.push(event_id.to_owned());
                continue;
            }
            seq += 1;
            let mut stored = obj.clone();
            if crate::memory::is_task_end_event(ev) {
                let source_admission = source_gate
                    .as_ref()
                    .and_then(|(_, policy)| {
                        SourceAdmission::admits(None, ev["at"].as_str().unwrap_or(&stamp), policy)
                    })
                    .unwrap_or(SourceAdmission::Blocked);
                stored.insert("memorySourceAdmission".into(), json!(source_admission));
            }
            if stored
                .get("workspaceId")
                .and_then(Value::as_str)
                .is_none_or(|s| s.is_empty())
            {
                stored.insert("workspaceId".into(), json!(workspace_id));
            }
            stored.insert("seq".into(), json!(seq));
            if stored
                .get("at")
                .and_then(Value::as_str)
                .is_none_or(|s| s.trim().is_empty())
            {
                stored.insert("at".into(), json!(stamp));
            }
            let encoded = serde_json::to_string(&Value::Object(stored))
                .map_err(|e| ProjectError::new("SERIALIZE_ERROR", e.to_string()))?;
            lines.push_str(&encoded);
            lines.push('\n');
            appended += 1;
        }
        if !lines.is_empty() {
            let mut handle = OpenOptions::new()
                .create(true)
                .append(true)
                .open(&file)
                .map_err(|e| ProjectError::new("IO_ERROR", e.to_string()))?;
            handle
                .write_all(lines.as_bytes())
                .map_err(|e| ProjectError::new("IO_ERROR", e.to_string()))?;
            handle
                .sync_all()
                .map_err(|e| ProjectError::new("IO_ERROR", e.to_string()))?;
            drop(handle);
            let _ = self.archive_consumed_unlocked(workspace_id);
        }
        Ok(AppendResult {
            appended,
            duplicates,
        })
    }

    fn archive_consumed_unlocked(&self, workspace_id: &str) -> Result<usize, ProjectError> {
        let file = self.inbox_file(workspace_id);
        let Ok(meta) = fs::metadata(&file) else {
            return Ok(0);
        };
        if meta.len() <= self.max_bytes {
            return Ok(0);
        }
        let cursor = self.read_cursor(workspace_id).seq;
        let now_ms = parse_iso_ms(&now_iso()).unwrap_or(0);
        let cutoff = now_ms.saturating_sub(self.archive_after_ms);
        let events = self.read_events(workspace_id);
        let mut keep = Vec::new();
        let mut drop_events = Vec::new();
        for ev in events {
            let ev_seq = ev["seq"].as_u64().unwrap_or(0);
            let at_ms = ev["at"].as_str().and_then(parse_iso_ms);
            if ev_seq <= cursor && at_ms.is_some_and(|ms| ms < cutoff) {
                drop_events.push(ev);
            } else {
                keep.push(ev);
            }
        }
        if drop_events.is_empty() {
            return Ok(0);
        }
        let mut groups: BTreeMap<String, Vec<Value>> = BTreeMap::new();
        for ev in &drop_events {
            let day = ev["at"]
                .as_str()
                .filter(|s| s.len() >= 10 && s.as_bytes()[4] == b'-' && s.as_bytes()[7] == b'-')
                .map(|s| s[..10].to_owned())
                .unwrap_or_else(|| "undated".to_owned());
            groups.entry(day).or_default().push(ev.clone());
        }
        let dir = self.dir_for(workspace_id);
        for (day, rows) in groups {
            let mut body = String::new();
            for row in rows {
                if let Ok(line) = serde_json::to_string(&row) {
                    body.push_str(&line);
                    body.push('\n');
                }
            }
            let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
            encoder
                .write_all(body.as_bytes())
                .map_err(|e| ProjectError::new("IO_ERROR", e.to_string()))?;
            let gz = encoder
                .finish()
                .map_err(|e| ProjectError::new("IO_ERROR", e.to_string()))?;
            let mut target = dir.join(format!("inbox-{day}.jsonl.gz"));
            let mut suffix = 1u32;
            while target.exists() {
                target = dir.join(format!("inbox-{day}-{suffix}.jsonl.gz"));
                suffix += 1;
            }
            atomic_write(&target, &gz)?;
        }
        let mut kept = String::new();
        for row in keep {
            if let Ok(line) = serde_json::to_string(&row) {
                kept.push_str(&line);
                kept.push('\n');
            }
        }
        atomic_write(&file, kept.as_bytes())?;
        Ok(drop_events.len())
    }

    // Only cache fully consumed, newline-terminated prefixes. Pending rows must
    // be replayable until the durable cursor advances, including after a failed wake.
    fn pending_events(&self, workspace: &str, cursor: u64) -> io::Result<Vec<Value>> {
        use std::io::{Seek, SeekFrom};
        let path = self.inbox_file(workspace);
        let revision = SourceRevision::read(&path).ok();
        let cached = self
            .prefixes
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&path)
            .filter(|p| p.cursor <= cursor)
            .cloned();
        if cached
            .as_ref()
            .is_some_and(|p| Some(&p.revision) == revision.as_ref())
        {
            return Ok(Vec::new());
        }
        let mut file = File::open(&path)?;
        let meta = file.metadata()?;
        #[cfg(unix)]
        let identity = {
            use std::os::unix::fs::MetadataExt;
            (meta.dev(), meta.ino())
        };
        #[cfg(unix)]
        if let Some(prefix) = cached.filter(|p| p.identity == identity && p.offset < meta.len()) {
            file.seek(SeekFrom::Start(prefix.offset - prefix.tail.len() as u64))?;
            let mut tail = vec![0; prefix.tail.len()];
            file.read_exact(&mut tail)?;
            if tail != prefix.tail {
                file.rewind()?;
            }
        }
        let mut reader = BufReader::new(file);
        let mut line = String::new();
        let mut pending = Vec::new();
        loop {
            line.clear();
            if reader.read_line(&mut line)? == 0 {
                break;
            }
            if let Ok(event) = serde_json::from_str::<Value>(&line)
                && event_sequence(&event).is_some_and(|seq| seq > cursor)
            {
                pending.push(event);
            }
        }
        pending.sort_by_key(|event| event["seq"].as_u64());
        if pending.is_empty()
            && let Some(revision) = revision
        {
            let offset = meta.len();
            let mut tail = vec![0; offset.min(256) as usize];
            reader.seek(SeekFrom::Start(offset - tail.len() as u64))?;
            reader.read_exact(&mut tail)?;
            if (offset == 0 || tail.last() == Some(&b'\n'))
                && SourceRevision::read(&path).as_ref() == Ok(&revision)
            {
                let mut entries = self.prefixes.lock().unwrap_or_else(|e| e.into_inner());
                if entries.len() >= MAX_IDLE_INBOXES {
                    entries.clear();
                }
                entries.insert(
                    path,
                    ConsumedPrefix {
                        revision,
                        cursor,
                        #[cfg(unix)]
                        identity,
                        offset,
                        tail,
                    },
                );
            }
        }
        Ok(pending)
    }

    /// Take unconsumed events past cursor. If the latest unconsumed event is still inside
    /// `merge_window_ms` (unless `ignore_window` is true), returns `events = []` and `wait_ms > 0`.
    pub fn take_batch(&self, workspace_id: &str, now_ms: i64, ignore_window: bool) -> InboxBatch {
        let cursor = self.read_cursor(workspace_id).seq;
        let pending = self
            .pending_events(workspace_id, cursor)
            .unwrap_or_else(|_| {
                self.read_events(workspace_id)
                    .into_iter()
                    .filter(|ev| ev["seq"].as_u64().unwrap_or(0) > cursor)
                    .collect()
            });
        if pending.is_empty() {
            return InboxBatch {
                events: Vec::new(),
                through_seq: cursor,
                wait_ms: 0,
            };
        }
        if !ignore_window && self.merge_window_ms > 0 {
            let latest_at = pending
                .last()
                .and_then(|ev| ev["at"].as_str())
                .and_then(parse_iso_ms);
            if let Some(at_ms) = latest_at {
                let elapsed = now_ms.saturating_sub(at_ms);
                if elapsed < self.merge_window_ms {
                    return InboxBatch {
                        events: Vec::new(),
                        through_seq: cursor,
                        wait_ms: self.merge_window_ms - elapsed,
                    };
                }
            }
        }
        let through_seq = pending
            .last()
            .and_then(|ev| ev["seq"].as_u64())
            .unwrap_or(cursor);
        InboxBatch {
            events: pending,
            through_seq,
            wait_ms: 0,
        }
    }

    pub(crate) fn record_failed_wake(
        &self,
        workspace_id: &str,
        conversation_id: &str,
        turn_id: &str,
        through_seq: u64,
        events: &[Value],
    ) -> Result<(), ProjectError> {
        let event_ids =
            wake_event_ids(events).ok_or_else(|| ProjectError::code("INVALID_WAKE_BATCH"))?;
        let delivery_event_ids = events
            .iter()
            .zip(&event_ids)
            .filter(|(event, _)| event["payload"]["deliveryRevision"].is_string())
            .map(|(_, id)| id.clone())
            .collect();
        self.update_cursor_document(workspace_id, |doc| {
            if through_seq > doc.cursor.seq {
                doc.failed_wake = Some(FailedWake {
                    conversation_id: conversation_id.to_owned(),
                    turn_id: turn_id.to_owned(),
                    through_seq,
                    event_ids,
                    delivery_event_ids,
                    retry_requested: false,
                });
            }
        })?;
        Ok(())
    }

    /// Mark an existing failed batch for explicit retry; never append it again.
    pub(crate) fn request_wake_retry(
        &self,
        workspace_id: &str,
        conversation_id: &str,
        turn_id: &str,
    ) -> Result<bool, ProjectError> {
        if !self.cursor_file(workspace_id).exists() {
            return Ok(false);
        }
        let mut requested = false;
        self.update_cursor_document(workspace_id, |doc| {
            if let Some(failed) = doc.failed_wake.as_mut().filter(|failed| {
                failed.conversation_id == conversation_id
                    && failed.turn_id == turn_id
                    && failed.through_seq > doc.cursor.seq
            }) {
                failed.retry_requested = true;
                requested = true;
            }
        })?;
        Ok(requested)
    }

    pub(crate) fn restore_failed_wake(
        &self,
        workspace_id: &str,
        conversation_id: &str,
        batch: &mut InboxBatch,
    ) -> Result<Option<FailedWake>, ProjectError> {
        let doc = self.read_cursor_document(workspace_id);
        let Some(failed) = doc.failed_wake.filter(|failed| {
            failed.conversation_id == conversation_id && failed.through_seq > doc.cursor.seq
        }) else {
            return Ok(None);
        };
        if batch.through_seq < failed.through_seq {
            return Err(ProjectError::code("INVALID_WAKE_BATCH"));
        }
        batch.events.retain(|event| {
            event["seq"]
                .as_u64()
                .is_some_and(|seq| seq <= failed.through_seq)
        });
        let raw_ids: HashSet<_> = batch
            .events
            .iter()
            .filter_map(|event| event["eventId"].as_str())
            .collect();
        if failed
            .event_ids
            .iter()
            .any(|id| !raw_ids.contains(id.as_str()) && !failed.delivery_event_ids.contains(id))
        {
            return Err(ProjectError::code("INVALID_WAKE_BATCH"));
        }
        batch.through_seq = failed.through_seq;
        Ok(Some(failed))
    }

    pub fn commit_batch(
        &self,
        workspace_id: &str,
        through_seq: u64,
        ok: bool,
    ) -> Result<InboxCursor, ProjectError> {
        let current = self.read_cursor(workspace_id);
        if !ok || through_seq <= current.seq {
            return Ok(current);
        }
        self.update_cursor_document(workspace_id, |doc| {
            doc.cursor.seq = doc.cursor.seq.max(through_seq);
        })
        .map(|doc| doc.cursor)
    }

    pub fn list_recent(&self, workspace_id: &str, limit: usize) -> Vec<Value> {
        let mut events = self.read_events(workspace_id);
        if events.len() > limit {
            events.drain(..events.len() - limit);
        }
        events
    }

    pub fn has_pending(&self, workspace_id: &str) -> bool {
        let cursor = self.read_cursor(workspace_id).seq;
        let path = self.inbox_file(workspace_id);
        let stamp = SourceRevision::read(&path).ok();
        let verified_cursor = {
            let mut idle = self
                .idle_inboxes
                .lock()
                .unwrap_or_else(|lock| lock.into_inner());
            let cached = idle
                .get(&path)
                .filter(|(previous, _)| stamp.as_ref() == Some(previous))
                .map(|(_, seq)| *seq);
            if cached.is_none() {
                idle.remove(&path);
            }
            cached
        };
        if verified_cursor == Some(cursor) {
            return false;
        }
        let known_utf8 = verified_cursor.is_some();
        if stamp.as_ref().is_some_and(SourceRevision::is_missing) {
            return false;
        }
        let mut pending =
            File::open(&path).and_then(|file| pending_in_file(file, cursor, known_utf8));
        if known_utf8 && matches!(pending, Ok(true)) && SourceRevision::read(&path).ok() != stamp {
            pending = File::open(&path).and_then(|file| pending_in_file(file, cursor, false));
        }
        match pending {
            Ok(true) => true,
            Ok(false) => {
                if let Some(stamp) = stamp
                    && SourceRevision::read(&path).as_ref() == Ok(&stamp)
                {
                    let mut idle = self
                        .idle_inboxes
                        .lock()
                        .unwrap_or_else(|lock| lock.into_inner());
                    if idle.len() >= MAX_IDLE_INBOXES {
                        idle.clear();
                    }
                    idle.insert(path, (stamp, cursor));
                }
                false
            }
            Err(_) => false,
        }
    }

    /// Strict read-only diagnostic snapshot matching `project-inbox.mjs#diagnosticSnapshot`,
    /// reading active `inbox.jsonl` plus gzip archives newest-first up to 200 events.
    pub fn diagnostic_snapshot(
        &self,
        workspace_id: &str,
    ) -> Result<InboxDiagnosticSnapshot, ProjectError> {
        if !is_valid_workspace_id(workspace_id) {
            return Err(ProjectError::code("INVALID_WORKSPACE"));
        }
        let cursor_path = self.cursor_file(workspace_id);
        let cursor = match fs::read_to_string(&cursor_path) {
            Ok(raw) => {
                let parsed: Value = serde_json::from_str(&raw)
                    .map_err(|_| ProjectError::code("CORRUPT_INBOX_CURSOR"))?;
                parsed
                    .get("seq")
                    .and_then(Value::as_u64)
                    .filter(|&n| n <= 9_007_199_254_740_991)
                    .ok_or_else(|| ProjectError::code("CORRUPT_INBOX_CURSOR"))?
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => 0,
            Err(_) => return Err(ProjectError::code("CORRUPT_INBOX_CURSOR")),
        };

        let mut events: Vec<Value> = Vec::new();
        let add_events = |text: &str, out: &mut Vec<Value>| -> Result<(), ProjectError> {
            for line in text.lines() {
                if line.trim().is_empty() {
                    continue;
                }
                let row: Value =
                    serde_json::from_str(line).map_err(|_| ProjectError::code("CORRUPT_INBOX"))?;
                if !row.get("eventId").is_some_and(Value::is_string)
                    || row
                        .get("seq")
                        .and_then(Value::as_u64)
                        .is_none_or(|n| !(1..=9_007_199_254_740_991).contains(&n))
                {
                    return Err(ProjectError::code("CORRUPT_INBOX"));
                }
                out.push(row);
            }
            Ok(())
        };

        let active_path = self.inbox_file(workspace_id);
        match fs::read_to_string(&active_path) {
            Ok(raw) => add_events(&raw, &mut events)?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(_) => return Err(ProjectError::code("CORRUPT_INBOX")),
        }

        if events.len() < 200 {
            let dir = self.dir_for(workspace_id);
            let mut archives: Vec<(String, u32, PathBuf)> = match fs::read_dir(&dir) {
                Ok(entries) => entries
                    .flatten()
                    .filter_map(|entry| {
                        let name = entry.file_name();
                        let s = name.to_str()?;
                        let (day, suffix) = parse_archive_name(s)?;
                        Some((day, suffix, entry.path()))
                    })
                    .collect(),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => Vec::new(),
                Err(_) => return Err(ProjectError::code("CORRUPT_INBOX")),
            };
            archives.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.cmp(&a.1)));
            for (_, _, path) in archives {
                let bytes = fs::read(&path).map_err(|_| ProjectError::code("CORRUPT_INBOX"))?;
                let mut decoder = GzDecoder::new(&bytes[..]);
                let mut text = String::new();
                decoder
                    .read_to_string(&mut text)
                    .map_err(|_| ProjectError::code("CORRUPT_INBOX"))?;
                add_events(&text, &mut events)?;
                if events.len() >= 200 {
                    break;
                }
            }
        }

        events.sort_by_key(|ev| ev["seq"].as_u64().unwrap_or(0));
        if events.len() > 200 {
            events.drain(..events.len() - 200);
        }
        Ok(InboxDiagnosticSnapshot { cursor, events })
    }
}

fn parse_archive_name(name: &str) -> Option<(String, u32)> {
    let rest = name.strip_prefix("inbox-")?.strip_suffix(".jsonl.gz")?;
    if rest.len() == 10 {
        return is_yyyy_mm_dd(rest).then(|| (rest.to_owned(), 0));
    }
    if rest.len() <= 11 || rest.as_bytes()[10] != b'-' {
        return None;
    }
    let date_part = &rest[..10];
    let num_part = &rest[11..];
    if !is_yyyy_mm_dd(date_part)
        || num_part.is_empty()
        || !num_part.bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    let num = num_part.parse::<u32>().ok()?;
    Some((date_part.to_owned(), num))
}

fn is_yyyy_mm_dd(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() == 10
        && b[4] == b'-'
        && b[7] == b'-'
        && b[..4].iter().all(u8::is_ascii_digit)
        && b[5..7].iter().all(u8::is_ascii_digit)
        && b[8..10].iter().all(u8::is_ascii_digit)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn batch_prefix_replays_uncommitted_and_recovers_rotation_and_rewind() {
        let home = tempdir().unwrap();
        let inbox = ProjectInbox::new(home.path());
        let ws = "ws-batch";
        let path = inbox.inbox_file(ws);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let row = |seq| format!("{}\n", json!({"seq":seq,"eventId":format!("e{seq}")}));
        fs::write(&path, row(1)).unwrap();
        fs::write(inbox.cursor_file(ws), r#"{"seq":1}"#).unwrap();
        let batch = || inbox.take_batch(ws, 0, true).events;
        assert!(batch().is_empty());
        assert!(batch().is_empty());
        OpenOptions::new()
            .append(true)
            .open(&path)
            .unwrap()
            .write_all(row(2).as_bytes())
            .unwrap();
        assert_eq!(batch()[0]["seq"], 2);
        assert_eq!(batch()[0]["seq"], 2);
        fs::rename(&path, path.with_extension("old")).unwrap();
        fs::write(&path, row(3)).unwrap();
        assert_eq!(batch()[0]["seq"], 3);
        fs::write(&path, row(1)).unwrap();
        assert!(batch().is_empty());
        fs::write(inbox.cursor_file(ws), r#"{"seq":0}"#).unwrap();
        assert_eq!(batch()[0]["seq"], 1);
    }

    #[test]
    fn pending_scan_preserves_cursor_and_jsonl_rules_across_file_changes() {
        let home = tempdir().unwrap();
        let inbox = ProjectInbox::new(home.path());
        let ws = "ws-inbox";
        let path = inbox.inbox_file(ws);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let mut file = std::io::BufWriter::new(File::create(&path).unwrap());
        for seq in 1..=100_000 {
            writeln!(
                file,
                r#"{{"eventId":"{seq}","seq":{seq},"ignored":{{"padding":true}}}}"#
            )
            .unwrap();
            if seq == 50_000 {
                writeln!(file, "{{broken JSON").unwrap();
            }
        }
        file.flush().unwrap();
        drop(file);
        let mut cursor = 100_000;
        let set_cursor =
            |seq| fs::write(inbox.cursor_file(ws), json!({"seq":seq}).to_string()).unwrap();
        let assert_matches = |cursor| {
            let expected = inbox
                .read_events(ws)
                .iter()
                .any(|ev| event_sequence(ev).unwrap() > cursor);
            assert_eq!(inbox.has_pending(ws), expected);
            expected
        };
        set_cursor(cursor);
        assert!(!assert_matches(cursor));
        assert!(inbox.idle_inboxes.lock().unwrap().contains_key(&path));
        assert!(!inbox.has_pending(ws));

        let mut append = OpenOptions::new().append(true).open(&path).unwrap();
        writeln!(append, r#"{{"eventId":"", "seq":100100}}"#).unwrap();
        writeln!(append, r#"{{"eventId":"old", "seq":999999, "seq":1}}"#).unwrap();
        writeln!(append, r#"{{"eventId":"r\u006fw", "seq":100001}}"#).unwrap();
        drop(append);
        assert!(assert_matches(cursor));

        cursor += 1;
        set_cursor(cursor);
        assert!(!assert_matches(cursor));
        set_cursor(cursor - 1);
        assert!(inbox.has_pending(ws));
        set_cursor(cursor);

        // Rotate to a new inode, then rewrite the same-length row in place.
        atomic_write(&path, br#"{"eventId":"new","seq":100002}"#).unwrap();
        assert!(assert_matches(cursor));
        fs::write(&path, br#"{"eventId":"old","seq":100001}"#).unwrap();
        assert!(!assert_matches(cursor));
        fs::write(&path, br#"{"eventId":"new","seq":100002}"#).unwrap();
        assert!(assert_matches(cursor));
        atomic_write(&path, b"{\"eventId\":\"new\",\"seq\":100002}\n\xff").unwrap();
        assert!(!assert_matches(cursor));
        fs::write(&path, b"").unwrap();
        assert!(!assert_matches(cursor));
    }

    #[test]
    fn pending_scan_reads_no_further_after_first_valid_unconsumed_event() {
        let row = b"{\"eventId\":\"next\",\"seq\":11}\n";
        let fail = io::repeat(b'!').take(1);
        // Only the first buffer is needed. A second buffer would return an error.
        struct NoMoreReads;
        impl Read for NoMoreReads {
            fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
                Err(io::Error::other("past event"))
            }
        }
        let source = row.as_slice().chain(fail).chain(NoMoreReads);
        assert!(scan_pending(BufReader::with_capacity(row.len(), source), 10).unwrap());
    }

    #[test]
    fn inbox_dedup_merge_window_and_gzip_archive_work() {
        let dir = tempdir().unwrap();
        let inbox = ProjectInbox::with_limits(dir.path(), 2_000, 128, 0);
        let r1 = inbox
            .append(
                "ws-1",
                &[
                    json!({"eventId":"ev-1","kind":"session_ended","at":"2026-01-01T00:00:00.000Z","payload":{}}),
                    json!({"eventId":"ev-1","kind":"session_ended","at":"2026-01-01T00:00:00.000Z","payload":{}}),
                ],
            )
            .unwrap();
        assert_eq!(r1.appended, 1);
        assert_eq!(r1.duplicates, vec!["ev-1"]);

        let t0 = parse_iso_ms("2026-01-01T00:00:00.500Z").unwrap();
        let waiting = inbox.take_batch("ws-1", t0, false);
        assert!(waiting.events.is_empty());
        assert_eq!(waiting.wait_ms, 1500);

        let t1 = parse_iso_ms("2026-01-01T00:00:03.000Z").unwrap();
        let ready = inbox.take_batch("ws-1", t1, false);
        assert_eq!(ready.events.len(), 1);
        assert_eq!(ready.through_seq, 1);

        inbox.commit_batch("ws-1", ready.through_seq, true).unwrap();
        assert!(inbox.take_batch("ws-1", t1, false).events.is_empty());

        // Trigger gzip archive and confirm dedup still remembers archived ev-1.
        let r2 = inbox
            .append(
                "ws-1",
                &[json!({"eventId":"ev-2","kind":"session_ended","at":"2026-01-01T00:00:05.000Z","payload":{"pad":"xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx"}})],
            )
            .unwrap();
        assert_eq!(r2.appended, 1);
        let dup_archived = inbox
            .append(
                "ws-1",
                &[json!({"eventId":"ev-1","kind":"session_ended","at":"2026-01-01T00:00:06.000Z","payload":{}})],
            )
            .unwrap();
        assert_eq!(dup_archived.appended, 0);
        assert_eq!(dup_archived.duplicates, vec!["ev-1"]);

        let snap = inbox.diagnostic_snapshot("ws-1").unwrap();
        assert_eq!(snap.cursor, 1);
        assert_eq!(snap.events.len(), 2);
        assert_eq!(snap.events[0]["eventId"], "ev-1");
        assert_eq!(snap.events[1]["eventId"], "ev-2");

        // Corrupt cursor triggers error.
        fs::write(
            dir.path().join("project-runtime/ws-1/inbox-cursor.json"),
            "{bad",
        )
        .unwrap();
        assert_eq!(
            inbox.diagnostic_snapshot("ws-1").unwrap_err().code,
            "CORRUPT_INBOX_CURSOR"
        );
    }
}

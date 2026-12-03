use crate::{StoreError, files, identity, valid_id};
use peer_protocol::{JsonDecodeError, JsonLimits, PersistedHistory, decode_json_bounded};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};

const MAX_HISTORY_BYTES: usize = 8 * 1024 * 1024;
const MAX_HISTORY_NODES: usize = 65_536;
const MAX_SAFE_INTEGER: u64 = 9_007_199_254_740_991;

pub struct ConversationStore {
    pub(crate) directory: PathBuf,
}
#[derive(Debug)]
pub struct HistorySnapshot {
    pub history: PersistedHistory,
    pub source_revision: String,
    pub(crate) index_version: Option<files::FileIdentity>,
}
impl HistorySnapshot {
    /// Check the whole index observed by this Store transaction before
    /// publishing a replacement of that file.
    pub(crate) fn check_index(&self, index: &Path) -> Result<(), StoreError> {
        if identity(index)? != self.index_version {
            return Err(StoreError::VersionChanged);
        }
        Ok(())
    }
}
pub struct ConversationMetadataSnapshot {
    pub metadata: Option<Value>,
    pub source_revision: String,
}

struct DecodeBudget(JsonLimits);
impl DecodeBudget {
    fn decode(&mut self, bytes: &[u8], invalid: StoreError) -> Result<Value, StoreError> {
        let decoded = decode_json_bounded(bytes, self.0).map_err(|error| match error {
            JsonDecodeError::LimitExceeded => StoreError::HistoryLimit,
            JsonDecodeError::InvalidJson => invalid,
        })?;
        self.0.nodes -= decoded.nodes;
        self.0.string_bytes -= decoded.string_bytes;
        Ok(decoded.value)
    }
}

pub(crate) fn read_stable_snapshot<T>(
    mut read: impl FnMut() -> Result<T, StoreError>,
) -> Result<T, StoreError> {
    // A writer to another conversation can replace the shared index mid-read.
    // Repeat the whole read and its identity checks before returning any facts.
    for millis in [1, 2, 4, 8] {
        match read() {
            Err(StoreError::VersionChanged) => {
                std::thread::sleep(std::time::Duration::from_millis(millis));
            }
            result => return result,
        }
    }
    read().map_err(|error| error.log_storage_error("conversation", "read"))
}

fn rows(bytes: &[u8], budget: &mut DecodeBudget) -> Result<Vec<Value>, StoreError> {
    let mut values = Vec::new();
    for line in bytes.split(|byte| *byte == b'\n') {
        if line.iter().all(u8::is_ascii_whitespace) {
            continue;
        }
        let value = budget.decode(line, StoreError::HistoryCorrupt)?;
        if !value.is_object() {
            return Err(StoreError::HistoryCorrupt);
        }
        values.push(value);
    }
    Ok(values)
}

impl ConversationStore {
    /// Identity/ancestry lookup reads the index only, never a long message body.
    pub fn read_metadata(
        &self,
        conversation_id: &str,
    ) -> Result<ConversationMetadataSnapshot, StoreError> {
        if !valid_id(conversation_id, false) {
            return Err(StoreError::InvalidInput);
        }
        read_stable_snapshot(|| self.read_metadata_snapshot(conversation_id))
    }

    fn read_metadata_snapshot(
        &self,
        conversation_id: &str,
    ) -> Result<ConversationMetadataSnapshot, StoreError> {
        let path = self.directory.join("index.jsonl");
        let before = identity(&path)?.ok_or(StoreError::NotFound)?;
        let snapshot = self.read_index_snapshot()?;
        snapshot.check(&path)?;
        if identity(&path)?.as_ref() != Some(&before) {
            return Err(StoreError::VersionChanged);
        }
        Ok(ConversationMetadataSnapshot {
            metadata: snapshot.metadata(conversation_id).cloned(),
            source_revision: files::fingerprint(&[Some(before)]),
        })
    }

    pub fn read_index_snapshot(
        &self,
    ) -> Result<std::sync::Arc<crate::ConversationIndexSnapshot>, StoreError> {
        crate::conversation_records::read_index_snapshot(&self.directory.join("index.jsonl"))
    }

    /// Construction performs no migration, mkdir or write.
    pub fn new(data_home: impl AsRef<Path>) -> Self {
        Self {
            directory: data_home.as_ref().join("conversations"),
        }
    }

    pub fn read_committed(
        &self,
        conversation_id: &str,
        expected_revision: Option<u64>,
        budget: usize,
    ) -> Result<HistorySnapshot, StoreError> {
        if !valid_id(conversation_id, false) || budget == 0 || budget > MAX_HISTORY_BYTES {
            return Err(StoreError::InvalidInput);
        }
        read_stable_snapshot(|| {
            self.read_committed_snapshot(conversation_id, expected_revision, budget)
        })
    }

    /// Fold facts from a stable committed source with one bounded JSONL row
    /// in memory. A failed source check discards the entire accumulator.
    pub fn fold_committed<T>(
        &self,
        id: &str,
        initial: impl Fn() -> T,
        mut visit: impl FnMut(&mut T, Value, usize) -> Result<(), StoreError>,
    ) -> Result<(T, HistorySnapshot), StoreError> {
        if !valid_id(id, false) {
            return Err(StoreError::InvalidInput);
        }
        read_stable_snapshot(|| {
            let records = crate::conversation_records::ConversationRecords::open_for_read(
                &self.directory,
                id,
            )?;
            let mut result = initial();
            let count = records.scan(None, |line, row, committed| {
                if let Some(row) = row.filter(|_| committed) {
                    visit(&mut result, row, line.len())?;
                }
                Ok(())
            })?;
            if records.row.metadata["messageCount"].is_number() {
                records.indexed_count(count)?;
            }
            if records.revision > 0 && records.body_version.is_none() {
                return Err(StoreError::HistoryMissing);
            }
            Ok((result, records.snapshot(Vec::new())))
        })
    }

    /// Read a bounded execution window. If the window crosses a compaction
    /// boundary, retain the marker and resolve its exact selected origins.
    pub fn read_execution_history(&self, id: &str) -> Result<HistorySnapshot, StoreError> {
        use crate::conversation_records::RecentRows;
        const WINDOW_ROWS: usize = 4096;
        const WINDOW_BYTES: usize = MAX_HISTORY_BYTES - 2;
        let (window, mut snapshot) = self.fold_committed(
            id,
            || (RecentRows::new(WINDOW_ROWS, WINDOW_BYTES), None, 0usize),
            |(recent, boundary, ordinal), row, bytes| {
                if compaction_marker(&row).is_some() {
                    *boundary = Some((*ordinal, row.clone(), bytes));
                }
                recent.push(row, bytes);
                *ordinal += 1;
                Ok(())
            },
        )?;
        let (recent, boundary, ordinal) = window;
        let mut messages = recent.into_rows();
        if let Some((position, marker, marker_bytes)) = boundary
            && messages.len() != ordinal
        {
            let wanted = compaction_marker(&marker)
                .and_then(|marker| marker.get("historySelection"))
                .map(|raw| {
                    peer_protocol::normalize_compaction_history_selection(raw)
                        .ok_or(StoreError::ContextInvalid)
                })
                .transpose()?;
            let ordered = wanted
                .as_ref()
                .map(|selection| selection.retained_message_ids.as_slice())
                .unwrap_or_default();
            let ids: std::collections::HashSet<&str> = ordered.iter().map(String::as_str).collect();
            let tail_limit = WINDOW_ROWS
                .checked_sub(1 + ordered.len())
                .ok_or(StoreError::ContextInvalid)?;
            if marker_bytes > WINDOW_BYTES {
                return Err(StoreError::ContextInvalid);
            }
            let ((mut retained, tail, total, reserved), observed) = self.fold_committed(
                id,
                || {
                    (
                        Vec::new(),
                        RecentRows::new(tail_limit, WINDOW_BYTES),
                        0usize,
                        marker_bytes,
                    )
                },
                |(retained, tail, ordinal, reserved), row, bytes| {
                    let at = *ordinal;
                    *ordinal += 1;
                    if row["id"].as_str().is_some_and(|id| ids.contains(id)) {
                        if at >= position
                            || compaction_marker(&row).is_some()
                            || !matches!(row["role"].as_str(), Some("user" | "assistant" | "tool"))
                            || matches!(
                                row["kind"].as_str(),
                                Some("agent_message" | "agent_activity")
                            )
                            || ordered
                                .get(retained.len())
                                .is_none_or(|id| row["id"] != id.as_str())
                        {
                            return Err(StoreError::ContextInvalid);
                        }
                        *reserved += bytes;
                        if *reserved > WINDOW_BYTES {
                            return Err(StoreError::ContextInvalid);
                        }
                        retained.push(row);
                    } else if at > position {
                        tail.push(row, bytes);
                    }
                    Ok(())
                },
            )?;
            if observed.source_revision != snapshot.source_revision {
                return Err(StoreError::VersionChanged);
            }
            if ordered.len() != retained.len() {
                return Err(StoreError::ContextInvalid);
            }
            let remaining = WINDOW_BYTES.saturating_sub(reserved);
            let mut tail = tail.into_rows_with_budget(remaining);
            if tail.len() < total.saturating_sub(position + 1) {
                remove_orphaned_tool_results(&mut tail);
            }
            retained.push(marker);
            retained.extend(tail);
            messages = retained;
        } else if messages.len() != ordinal {
            remove_orphaned_tool_results(&mut messages);
        }
        snapshot.history.messages = messages;
        Ok(snapshot)
    }

    /// Resolve an exact committed record for recovery or settlement. Duplicate
    /// records with this identity cannot authorize an operation.
    pub fn read_committed_message(
        &self,
        id: &str,
        message_id: &str,
    ) -> Result<HistorySnapshot, StoreError> {
        let (message, mut snapshot) = self.fold_committed(
            id,
            || None,
            |target, row, _| {
                if row["id"] == message_id && target.replace(row).is_some() {
                    return Err(StoreError::HistoryCorrupt);
                }
                Ok(())
            },
        )?;
        snapshot.history.messages.extend(message);
        Ok(snapshot)
    }

    /// Read the latest committed rows of one kind in chronological order.
    pub fn read_recent_committed_by_kind(
        &self,
        id: &str,
        kind: &str,
        limit: usize,
        budget: usize,
    ) -> Result<Vec<Value>, StoreError> {
        if limit == 0 || budget == 0 || budget > MAX_HISTORY_BYTES {
            return Err(StoreError::InvalidInput);
        }
        let (recent, _) = self.fold_committed(
            id,
            || crate::conversation_records::RecentRows::new(limit, budget),
            |recent, row, bytes| {
                if row["kind"] == kind {
                    recent.push(row, bytes - 1);
                }
                Ok(())
            },
        )?;
        if recent.bytes() > budget {
            return Err(StoreError::HistoryLimit);
        }
        Ok(recent.into_rows())
    }

    fn read_committed_snapshot(
        &self,
        conversation_id: &str,
        expected_revision: Option<u64>,
        budget: usize,
    ) -> Result<HistorySnapshot, StoreError> {
        let files = [
            self.directory.join("index.jsonl"),
            self.directory.join(format!("{conversation_id}.jsonl")),
            self.directory
                .join(format!("{conversation_id}.stream.json")),
        ];
        let before: Vec<_> = files
            .iter()
            .map(|file| identity(file))
            .collect::<Result<_, _>>()?;
        let mut remaining = budget;
        // Shared across index, history and sidecar, including overwritten keys.
        // Bytes alone do not bound the number of small allocated JSON nodes.
        let mut decode = DecodeBudget(JsonLimits {
            bytes: budget,
            nodes: MAX_HISTORY_NODES,
            depth: 64,
            string_bytes: budget,
        });
        let index = files::read(&files[0], remaining)?.ok_or(StoreError::NotFound)?;
        remaining = remaining
            .checked_sub(index.len())
            .ok_or(StoreError::HistoryLimit)?;
        let mut selected = None;
        for line in index.split(|byte| *byte == b'\n') {
            if line.iter().all(u8::is_ascii_whitespace) {
                continue;
            }
            let row = decode.decode(line, StoreError::HistoryCorrupt)?;
            if !row.is_object() {
                return Err(StoreError::HistoryCorrupt);
            }
            if row["id"] == conversation_id && selected.replace((line, row)).is_some() {
                return Err(StoreError::HistoryCorrupt);
            }
        }
        let (index_line, meta) = selected.ok_or(StoreError::NotFound)?;
        let revision = if meta.get("contentRevision").is_none_or(Value::is_null) {
            0
        } else {
            meta["contentRevision"]
                .as_f64()
                .filter(|r| {
                    r.is_finite() && *r >= 0.0 && r.fract() == 0.0 && *r <= MAX_SAFE_INTEGER as f64
                })
                .ok_or(StoreError::HistoryCorrupt)? as u64
        };
        if expected_revision.is_some_and(|expected| expected != revision) {
            return Err(StoreError::VersionChanged);
        }
        let body = files::read(&files[1], remaining)?;
        if revision > 0 && body.is_none() {
            return Err(StoreError::HistoryMissing);
        }
        remaining = remaining
            .checked_sub(body.as_ref().map_or(0, Vec::len))
            .ok_or(StoreError::HistoryLimit)?;
        let body = body.as_deref().unwrap_or_default();
        let mut messages = rows(body, &mut decode)?;
        if revision > 0 && body.iter().all(u8::is_ascii_whitespace) {
            return Err(StoreError::HistoryCorrupt);
        }
        let sidecar = files::read(&files[2], remaining)?;
        let excluded = if let Some(sidecar) = sidecar {
            let marker = decode.decode(&sidecar, StoreError::StreamStateInvalid)?;
            if marker["version"].as_f64() != Some(1.0)
                || marker["conversationId"].as_str() != Some(conversation_id)
                || !marker["patch"].is_object()
            {
                return Err(StoreError::StreamStateInvalid);
            }
            let id = marker["messageId"]
                .as_str()
                .filter(|id| !id.is_empty())
                .ok_or(StoreError::StreamStateInvalid)?;
            Some(id.to_owned())
        } else {
            None
        };
        if let Some(id) = excluded.as_deref() {
            let index = messages
                .iter()
                .position(|row| row["id"].as_str() == Some(id))
                .ok_or(StoreError::StreamTargetMissing)?;
            messages.truncate(index);
        }
        let after: Vec<_> = files
            .iter()
            .map(|file| identity(file))
            .collect::<Result<_, _>>()?;
        if before != after {
            return Err(StoreError::VersionChanged);
        }
        Ok(HistorySnapshot {
            history: PersistedHistory {
                conversation_id: conversation_id.to_owned(),
                content_revision: revision,
                messages,
                excluded_from_message_id: excluded,
                requires_runtime_check: true,
            },
            source_revision: source_revision(&Sha256::digest(index_line).into(), &before[1..]),
            index_version: before.into_iter().next().flatten(),
        })
    }
}

pub(crate) fn source_revision(
    index_digest: &[u8; 32],
    body_versions: &[Option<files::FileIdentity>],
) -> String {
    let mut source = Sha256::new();
    source.update(b"conversation-source-v2\0");
    source.update(index_digest);
    source.update(files::fingerprint(body_versions));
    format!("{:x}", source.finalize())
}

fn compaction_marker(row: &Value) -> Option<&Value> {
    row.get("_compaction")
        .filter(|value| value.is_object())
        .or_else(|| row.get("compaction").filter(|value| value.is_object()))
}

// The legacy projector folds standalone tool rows into the preceding assistant.
// A cropped window cannot attach such a result to an unrelated retained origin.
fn remove_orphaned_tool_results(rows: &mut Vec<Value>) {
    let mut has_assistant = false;
    rows.retain(|row| {
        has_assistant |= row["role"] == "assistant";
        has_assistant || row["role"] != "tool"
    });
}

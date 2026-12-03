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
/// In-memory witness for the committed prefix observed before a browser approval.
pub struct BrowserHistoryPrefix {
    conversation: String,
    revision: u64,
    rows: u64,
    digest: [u8; 32],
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

    /// Validate the consecutive committed rows without retaining model history.
    /// An optional earlier witness permits only newly appended user input.
    pub fn browser_dispatch_history(
        &self,
        id: &str,
        prior: Option<&BrowserHistoryPrefix>,
    ) -> Result<(HistorySnapshot, BrowserHistoryPrefix), StoreError> {
        if !valid_id(id, false) || prior.is_some_and(|p| p.conversation != id) {
            return Err(StoreError::InvalidInput);
        }
        read_stable_snapshot(|| {
            let records = crate::conversation_records::ConversationRecords::open_for_read(
                &self.directory,
                id,
            )?;
            let mut rows = 0u64;
            let mut digest = Sha256::new();
            let mut bytes = 0;
            let mut compacted = false;
            let count = records.scan(None, |line, row, committed| {
                if let Some(row) = row.filter(|_| committed) {
                    if let Some(prior) = prior
                        && rows >= prior.rows
                    {
                        if rows == prior.rows
                            && <[u8; 32]>::from(digest.clone().finalize()) != prior.digest
                        {
                            return Err(StoreError::VersionChanged);
                        }
                        if row["role"] != "user" || row["kind"] != "user_input" {
                            return Err(StoreError::VersionChanged);
                        }
                    }
                    digest.update(line);
                    rows += 1;
                    bytes += line.len();
                    compacted |= compaction_marker(&row).is_some();
                }
                Ok(())
            })?;
            if records.row.metadata["messageCount"].is_number()
                && records.indexed_count(count)? != count
            {
                return Err(StoreError::CommitUncertain);
            }
            if records.excluded().is_some() {
                return Err(StoreError::StreamStateInvalid);
            }
            if records.revision > 0 && records.body_version.is_none() {
                return Err(StoreError::HistoryMissing);
            }
            let source = records.snapshot(Vec::new());
            if compacted && (rows > 4096 || bytes > MAX_HISTORY_BYTES - 2) {
                // An out-of-window marker still needs the standard retained-origin validation.
                if self.read_execution_history(id)?.source_revision != source.source_revision {
                    return Err(StoreError::VersionChanged);
                }
            }
            if let Some(prior) = prior
                && (rows <= prior.rows
                    || prior.revision.checked_add(rows - prior.rows) != Some(records.revision))
            {
                return Err(StoreError::VersionChanged);
            }
            Ok((
                source,
                BrowserHistoryPrefix {
                    conversation: id.into(),
                    revision: records.revision,
                    rows,
                    digest: digest.finalize().into(),
                },
            ))
        })
    }

    /// Recheck a previously admitted Core snapshot for an in-flight browser Grant.
    /// Initial admission and recovery must obtain their snapshot from a full read.
    pub fn browser_source_matches(&self, expected: &HistorySnapshot) -> Result<bool, StoreError> {
        self.check_browser_source(expected, cfg!(unix))
    }

    fn check_browser_source(
        &self,
        expected: &HistorySnapshot,
        use_identity: bool,
    ) -> Result<bool, StoreError> {
        let id = &expected.history.conversation_id;
        if !valid_id(id, false) {
            return Err(StoreError::InvalidInput);
        }
        let matches = |current: &HistorySnapshot| {
            current.source_revision == expected.source_revision
                && current.history.content_revision == expected.history.content_revision
        };
        if use_identity {
            let result = read_stable_snapshot(|| {
                let records = crate::conversation_records::ConversationRecords::open_for_read(
                    &self.directory,
                    id,
                )?;
                // Coarse timestamps or filesystems without physical file identity
                // cannot attest that a previously parsed body is unchanged.
                let strong = |v: &files::FileIdentity| {
                    v.dev != 0
                        && v.ino != 0
                        && v.changed_ns > 0
                        && v.changed_ns % 1_000_000_000 != 0
                };
                let sufficient = records.row.version.as_ref().is_some_and(strong)
                    && records.body_version.as_ref().is_some_and(strong)
                    && records.stream_version.as_ref().is_none_or(strong);
                let snapshot = records.snapshot(Vec::new());
                records.check()?;
                Ok(sufficient.then(|| matches(&snapshot)))
            })?;
            if let Some(same) = result {
                return Ok(same);
            }
        }
        Ok(matches(&self.read_execution_history(id)?))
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

#[cfg(test)]
mod browser_source_tests {
    use super::*;
    use serde_json::json;
    use std::fs;

    #[test]
    fn streaming_browser_receipt_accepts_only_exact_prefix_and_user_followup() {
        let temp = tempfile::tempdir().unwrap();
        let store = ConversationStore::new(temp.path());
        fs::create_dir_all(&store.directory).unwrap();
        let body = store.directory.join("turn.jsonl");
        let index = store.directory.join("index.jsonl");
        let update_index = |rev| {
            fs::write(
                &index,
                format!(
                    "{}\n",
                    json!({"id":"turn","messageCount":rev,"contentRevision":rev})
                ),
            )
            .unwrap()
        };
        let intent = format!(
            "{}\n",
            json!({"id":"one","role":"assistant","content":"prepared"})
        );
        let followup = format!(
            "{}\n",
            json!({"id":"two","role":"user","kind":"user_input","content":"continue"})
        );
        fs::write(&body, &intent).unwrap();
        update_index(1);
        let (snapshot, proof) = store.browser_dispatch_history("turn", None).unwrap();
        assert!(snapshot.history.messages.is_empty());
        fs::write(&body, format!("{intent}{followup}")).unwrap();
        assert!(matches!(
            store.browser_dispatch_history("turn", Some(&proof)),
            Err(StoreError::CommitUncertain)
        ));
        update_index(2);
        let (advanced, next) = store
            .browser_dispatch_history("turn", Some(&proof))
            .unwrap();
        assert_eq!(advanced.history.content_revision, 2);
        update_index(3);
        let extra = followup.replace("two", "three");
        fs::write(
            &body,
            format!(
                "{intent}{}{extra}",
                followup.replace("continue", "replaced")
            ),
        )
        .unwrap();
        assert!(store.browser_dispatch_history("turn", Some(&next)).is_err());
        update_index(2);
        fs::write(
            &body,
            format!("{}{followup}", intent.replace("prepared", "tampered")),
        )
        .unwrap();
        assert!(
            store
                .browser_dispatch_history("turn", Some(&proof))
                .is_err()
        );
        fs::write(
            body,
            format!("{intent}{}", followup.replace("user_input", "model_input")),
        )
        .unwrap();
        assert!(
            store
                .browser_dispatch_history("turn", Some(&proof))
                .is_err()
        );
    }

    #[test]
    fn verified_source_changes_and_full_read_fallback() {
        let temp = tempfile::tempdir().unwrap();
        let store = ConversationStore::new(temp.path());
        fs::create_dir_all(&store.directory).unwrap();
        let index = store.directory.join("index.jsonl");
        let body = store.directory.join("turn.jsonl");
        let row = json!({"id":"turn","messageCount":1,"contentRevision":1}).to_string();
        fs::write(&index, format!("{row}\n")).unwrap();
        let message = json!({"id":"one","role":"user","content":"first"}).to_string() + "\n";
        fs::write(&body, &message).unwrap();
        let snapshot = store.read_execution_history("turn").unwrap();
        assert!(store.browser_source_matches(&snapshot).unwrap());
        assert!(store.check_browser_source(&snapshot, false).unwrap());
        let stream = store.directory.join("turn.stream.json");
        let marker = json!({"version":1,"conversationId":"turn","messageId":"one","patch":{}});
        fs::write(&stream, marker.to_string()).unwrap();
        assert!(!store.browser_source_matches(&snapshot).unwrap());
        let streaming = store.read_execution_history("turn").unwrap();
        assert!(store.browser_source_matches(&streaming).unwrap());
        fs::remove_file(&stream).unwrap();
        assert!(!store.browser_source_matches(&streaming).unwrap());
        fs::write(&body, message.replace("first", "other")).unwrap();
        assert!(!store.browser_source_matches(&snapshot).unwrap());
        let snapshot = store.read_execution_history("turn").unwrap();
        fs::rename(&body, store.directory.join("old.jsonl")).unwrap();
        fs::write(&body, &message).unwrap();
        assert!(!store.browser_source_matches(&snapshot).unwrap());
        let replacement = store.read_execution_history("turn").unwrap();
        fs::write(
            &index,
            row.replace(r#""contentRevision":1"#, r#""contentRevision":2"#) + "\n",
        )
        .unwrap();
        assert!(!store.browser_source_matches(&replacement).unwrap());
        let before_truncation = store.read_execution_history("turn").unwrap();
        fs::write(&body, []).unwrap();
        assert!(!matches!(
            store.browser_source_matches(&before_truncation),
            Ok(true)
        ));
        fs::write(&body, "invalid record\n").unwrap();
        assert!(store.check_browser_source(&replacement, false).is_err());
        fs::remove_file(&body).unwrap();
        assert!(store.browser_source_matches(&replacement).is_err());
    }
}

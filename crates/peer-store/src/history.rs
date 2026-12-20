use crate::{StoreError, files, identity, valid_id};
use peer_protocol::{JsonDecodeError, JsonLimits, PersistedHistory, decode_json_bounded};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

const MAX_HISTORY_BYTES: usize = 8 * 1024 * 1024;
const MAX_HISTORY_NODES: usize = 65_536;
const MAX_SAFE_INTEGER: u64 = 9_007_199_254_740_991;

pub struct ConversationStore {
    pub(crate) foreground: Option<crate::matter::v10::ForegroundSession>,
    pub(crate) directory: PathBuf,
}
#[derive(Debug)]
pub struct HistorySnapshot {
    pub history: PersistedHistory,
    pub source_revision: String,
    pub(crate) index_version: Option<files::FileIdentity>,
    pub(crate) execution: ExecutionSource,
}

/// Private Store witness bound to the strict source from which it was sampled.
/// A timestamp alone never witnesses a display edit.
#[derive(Clone, Debug)]
pub(crate) struct ExecutionSource {
    strict: String,
    metadata: Arc<Value>,
    body_stream: String,
    validated_files: Arc<Mutex<Option<ExecutionFileVersions>>>,
    #[cfg(windows)]
    windows_source_keys: Option<crate::conversation_records::WindowsSourceKeys>,
}

fn same_other_fields(a: &Value, b: &Value, owned: &[&str]) -> bool {
    let (Some(a), Some(b)) = (a.as_object(), b.as_object()) else {
        return a == b;
    };
    a.iter()
        .all(|(k, v)| owned.contains(&k.as_str()) || b.get(k) == Some(v))
        && b.keys()
            .all(|k| owned.contains(&k.as_str()) || a.contains_key(k))
}

impl ExecutionSource {
    pub(crate) fn new(
        strict: &str,
        metadata: &Value,
        files: &[Option<files::FileIdentity>],
    ) -> Self {
        Self {
            strict: strict.into(),
            metadata: Arc::new(metadata.clone()),
            body_stream: files::fingerprint(files),
            validated_files: Arc::default(),
            #[cfg(windows)]
            windows_source_keys: None,
        }
    }

    fn continues(&self, previous: &Self) -> bool {
        const DISPLAY: &[&str] = &[
            "title",
            "titleSource",
            "pinnedAt",
            "pinnedOrder",
            "updatedAt",
            "preview",
        ];
        let (before, current) = (previous.metadata.as_ref(), self.metadata.as_ref());
        let changed = |key| before.get(key) != current.get(key);
        let renamed = changed("title") || changed("titleSource");
        let pinned = changed("pinnedAt") || changed("pinnedOrder");
        if (!renamed && !pinned)
            || self.body_stream != previous.body_stream
            || !same_other_fields(before, current, DISPLAY)
        {
            return false;
        }
        if (changed("title") && !current["title"].is_string())
            || (changed("titleSource") && !current["titleSource"].is_string())
            || (changed("updatedAt")
                && !current["updatedAt"]
                    .as_str()
                    .is_some_and(crate::conversation_write::timestamp))
            || (changed("pinnedAt")
                && !current["pinnedAt"].is_null()
                && !current["pinnedAt"]
                    .as_str()
                    .is_some_and(crate::conversation_write::timestamp))
            || (changed("pinnedOrder")
                && !current["pinnedOrder"].is_null()
                && !current["pinnedOrder"].is_i64())
        {
            return false;
        }
        if !renamed {
            return !changed("preview");
        }
        if !same_other_fields(
            &before["preview"],
            &current["preview"],
            &["title", "updatedAt"],
        ) {
            return false;
        }
        // Use the actual preview writer, including its whitespace and 80-character rule.
        let mut projection = serde_json::json!({"title": current["title"]});
        crate::conversation_preview::set_preview(&mut projection, None);
        let preview = &current["preview"];
        if preview["title"] != projection["preview"]["title"] {
            return false;
        }
        let instant = |value: &Value| {
            time::OffsetDateTime::parse(
                value.as_str()?,
                &time::format_description::well_known::Rfc3339,
            )
            .ok()
        };
        let Some(renamed_at) = instant(&preview["updatedAt"]) else {
            return false;
        };
        if preview["updatedAt"] == current["updatedAt"] {
            return true;
        }
        // Pinning can follow the rename before either is sampled. Its timestamp
        // then owns the top-level mirror while the preview still dates the rename.
        pinned
            && current["pinnedAt"] == current["updatedAt"]
            && instant(&current["pinnedAt"]).is_some_and(|at| renamed_at <= at)
            && instant(&before["updatedAt"]).is_some_and(|at| at <= renamed_at)
    }
}

/// Files observed by a successful execution read. Writers' source receipts
/// alone do not prove that a fresh reader can parse the full transcript.
#[derive(Clone, Debug)]
struct ExecutionFileVersions([Option<files::FileIdentity>; 3]);

impl ExecutionFileVersions {
    fn of(records: &crate::conversation_records::ConversationRecords<'_>) -> Self {
        Self([
            records.row.version.clone(),
            records.body_version.clone(),
            records.stream_version.clone(),
        ])
    }

    fn unchanged(&self, directory: &Path, id: &str) -> bool {
        // Coarse timestamps and missing physical identity cannot witness an
        // unchanged file. On Windows FileIdentity.changed_ns is creation time,
        // so the original full reader (including WindowsSourceKeys) is needed.
        if !cfg!(unix)
            || self.0[0].is_none()
            || self.0.iter().flatten().any(|v| {
                v.dev == 0 || v.ino == 0 || v.changed_ns <= 0 || v.changed_ns % 1_000_000_000 == 0
            })
        {
            return false;
        }
        let paths = [
            directory.join("index.jsonl"),
            directory.join(format!("{id}.jsonl")),
            directory.join(format!("{id}.stream.json")),
        ];
        let matches = || {
            paths
                .iter()
                .zip(&self.0)
                .all(|(path, expected)| identity(path).is_ok_and(|current| &current == expected))
        };
        matches() && matches()
    }
}
#[derive(Clone, Copy)]
pub(crate) enum ExpectedSource<'a> {
    Strict(&'a HistorySnapshot),
    Execution(&'a HistorySnapshot),
}

impl<'a> ExpectedSource<'a> {
    pub(crate) fn snapshot(self) -> &'a HistorySnapshot {
        match self {
            Self::Strict(s) | Self::Execution(s) => s,
        }
    }

    pub(crate) fn matches(self, current: &HistorySnapshot) -> bool {
        match self {
            Self::Strict(expected) => {
                expected.source_revision == current.source_revision
                    && expected.history.content_revision == current.history.content_revision
            }
            Self::Execution(expected) => current.same_execution_source(expected),
        }
    }
}

/// In-memory witness for the committed prefix observed before a browser approval.
pub struct BrowserHistoryPrefix {
    conversation: String,
    revision: u64,
    rows: u64,
    digest: [u8; 32],
}

impl HistorySnapshot {
    #[cfg(windows)]
    pub(crate) fn with_windows_source_keys(
        mut self,
        keys: crate::conversation_records::WindowsSourceKeys,
    ) -> Self {
        self.execution.windows_source_keys = Some(keys);
        self
    }

    /// Check this later observation against a previously admitted source.
    pub fn same_execution_source(&self, other: &Self) -> bool {
        #[cfg(windows)]
        if self.execution.windows_source_keys != other.execution.windows_source_keys {
            return false;
        }
        self.history.conversation_id == other.history.conversation_id
            && self.history.content_revision == other.history.content_revision
            && self.execution.strict == self.source_revision
            && other.execution.strict == other.source_revision
            && (self.source_revision == other.source_revision
                || self.execution.continues(&other.execution))
    }

    /// A late observation may be recorded after other committed messages. Callers
    /// must separately verify the specific intent or the exact appended prefix.
    /// The conversation's authority, run, unknown fields and sidecar stay bound.
    pub fn same_authority_after_content_commit(&self, previous: &Self) -> bool {
        let old = previous.execution.metadata.as_ref();
        let new = self.execution.metadata.as_ref();
        self.execution.strict == self.source_revision
            && previous.execution.strict == previous.source_revision
            && self.history.conversation_id == previous.history.conversation_id
            && self.history.content_revision > previous.history.content_revision
            && self.history.excluded_from_message_id.is_none()
            && previous.history.excluded_from_message_id.is_none()
            && new["contextSnapshot"].is_null()
            && same_other_fields(
                old,
                new,
                &[
                    "messageCount",
                    "contentRevision",
                    "updatedAt",
                    "contextSnapshot",
                    "preview",
                ],
            )
            && same_other_fields(
                &old["preview"],
                &new["preview"],
                &[
                    "conversationId",
                    "title",
                    "excerpt",
                    "updatedAt",
                    "contentRevision",
                    "availability",
                    "messageId",
                    "role",
                    "kind",
                    "at",
                    "question",
                    "attachmentNames",
                    "countUnread",
                    "surfacing",
                ],
            )
    }

    /// A result-only patch leaves the message count and all public preview facts
    /// intact. Rebuild the exact metadata the terminal writer would have published.
    pub fn same_result_publication(&self, prior: &Self) -> bool {
        let metadata = self.execution.metadata.as_ref();
        let Some(at) = metadata["updatedAt"]
            .as_str()
            .filter(|at| crate::conversation_write::timestamp(at))
        else {
            return false;
        };
        let Some(count) = prior.execution.metadata["messageCount"].as_u64() else {
            return false;
        };
        if !self.same_authority_after_content_commit(prior)
            || prior.history.content_revision.checked_add(1) != Some(self.history.content_revision)
        {
            return false;
        }
        let mut expected = prior.execution.metadata.as_ref().clone();
        crate::conversation_records::update_metadata(
            &mut expected,
            count,
            self.history.content_revision,
            at,
            None,
        );
        expected == *metadata
    }

    /// Carry an admitted source across an async operation without copying its transcript.
    pub fn source_only(&self) -> Self {
        Self {
            history: peer_protocol::PersistedHistory {
                messages: Vec::new(),
                conversation_id: self.history.conversation_id.clone(),
                content_revision: self.history.content_revision,
                excluded_from_message_id: self.history.excluded_from_message_id.clone(),
                requires_runtime_check: self.history.requires_runtime_check,
            },
            source_revision: self.source_revision.clone(),
            index_version: self.index_version.clone(),
            execution: self.execution.clone(),
        }
    }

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
    read()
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
        match self.read_metadata_snapshot(conversation_id) {
            Err(StoreError::VersionChanged) => {
                let _held =
                    crate::conversation_write::locks(&self.directory, Some(conversation_id), None)?;
                self.read_metadata_snapshot(conversation_id)
                    .map_err(|error| error.log_storage_error("conversation", "metadata"))
            }
            result => result,
        }
    }

    fn read_metadata_snapshot(
        &self,
        conversation_id: &str,
    ) -> Result<ConversationMetadataSnapshot, StoreError> {
        let path = self.directory.join("index.jsonl");
        let before = identity(&path)?.ok_or(StoreError::NotFound)?;
        if let Some(mut row) = crate::conversation_records::indexed(&path, conversation_id) {
            if let Some(home) = self.directory.parent() {
                crate::usage_ledger::monthly::apply(home, &mut row.metadata)
            }
            return Ok(ConversationMetadataSnapshot {
                metadata: Some(row.metadata),
                source_revision: files::fingerprint(&[row.version]),
            });
        }
        let snapshot = self.read_index_snapshot()?;
        snapshot.check(&path)?;
        if identity(&path)?.as_ref() != Some(&before) {
            return Err(StoreError::VersionChanged);
        }
        Ok(ConversationMetadataSnapshot {
            metadata: snapshot.metadata(conversation_id).cloned().map(|mut meta| {
                if let Some(home) = self.directory.parent() {
                    crate::usage_ledger::monthly::apply(home, &mut meta)
                }
                meta
            }),
            source_revision: files::fingerprint(&[Some(before)]),
        })
    }

    pub fn read_index_snapshot(
        &self,
    ) -> Result<std::sync::Arc<crate::ConversationIndexSnapshot>, StoreError> {
        crate::conversation_records::read_index_snapshot(&self.directory.join("index.jsonl"))
    }

    /// Construction performs no migration, mkdir or write.
    pub fn with_foreground(mut self, foreground: crate::matter::v10::ForegroundSession) -> Self {
        self.foreground = Some(foreground);
        self
    }
    pub fn foreground(&self) -> Option<&crate::matter::v10::ForegroundSession> {
        self.foreground.as_ref()
    }
    pub fn new(data_home: impl AsRef<Path>) -> Self {
        Self {
            directory: data_home.as_ref().join("conversations"),
            foreground: None,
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
        let index = self.directory.join("index.jsonl");
        let initial = identity(&index)?;
        let read = || self.read_committed_snapshot(conversation_id, expected_revision, budget);
        match read_stable_snapshot(read) {
            Err(StoreError::VersionChanged) if identity(&index)? != initial => {
                let _held =
                    crate::conversation_write::locks(&self.directory, Some(conversation_id), None)?;
                read()
            }
            result => result,
        }
        .map_err(|error| error.log_storage_error("conversation", "read_committed"))
    }

    /// Fold facts from a stable committed source with one bounded JSONL row
    /// in memory. A failed source check discards the entire accumulator.
    pub fn fold_committed<T>(
        &self,
        id: &str,
        initial: impl Fn() -> T,
        mut visit: impl FnMut(&mut T, Value, usize) -> Result<(), StoreError>,
    ) -> Result<(T, HistorySnapshot), StoreError> {
        let (result, snapshot, _) = self.fold_history(id, false, initial, |acc, row, line| {
            visit(acc, row, line.len())
        })?;
        Ok((result, snapshot))
    }

    fn fold_history<T>(
        &self,
        id: &str,
        locked: bool,
        initial: impl Fn() -> T,
        mut visit: impl FnMut(&mut T, Value, &[u8]) -> Result<(), StoreError>,
    ) -> Result<(T, HistorySnapshot, ExecutionFileVersions), StoreError> {
        if !valid_id(id, false) {
            return Err(StoreError::InvalidInput);
        }
        read_stable_snapshot(|| {
            use crate::conversation_records::ConversationRecords;
            let records = if locked {
                ConversationRecords::open(&self.directory, id, None)?
            } else {
                ConversationRecords::open_execution_read(&self.directory, id)?
            };
            let mut result = initial();
            let count = records.scan(None, |line, row, committed| {
                if let Some(row) = row.filter(|_| committed) {
                    visit(&mut result, row, line)?;
                }
                Ok(())
            })?;
            if records.row.metadata["messageCount"].is_number()
                && records.indexed_count(count)? != count
            {
                return Err(StoreError::CommitUncertain);
            }
            if records.revision > 0 && records.body_version.is_none() {
                return Err(StoreError::HistoryMissing);
            }
            Ok((
                result,
                records.snapshot(Vec::new()),
                ExecutionFileVersions::of(&records),
            ))
        })
    }

    /// Validate the consecutive committed rows without retaining model history.
    /// An optional earlier witness permits only newly appended user input.
    pub fn browser_dispatch_history(
        &self,
        id: &str,
        prior: Option<&BrowserHistoryPrefix>,
    ) -> Result<(HistorySnapshot, BrowserHistoryPrefix), StoreError> {
        if let Some(f) = &self.foreground {
            let snapshot = f.view(id)?.0;
            let revision = snapshot.history.content_revision;
            let digest = Sha256::digest(snapshot.source_revision.as_bytes()).into();
            return Ok((
                snapshot,
                BrowserHistoryPrefix {
                    conversation: id.into(),
                    revision,
                    rows: revision,
                    digest,
                },
            ));
        }

        if !valid_id(id, false) || prior.is_some_and(|p| p.conversation != id) {
            return Err(StoreError::InvalidInput);
        }
        read_stable_snapshot(|| {
            let records = crate::conversation_records::ConversationRecords::open_execution_read(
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
            let mut source = records.snapshot(Vec::new());
            if compacted && (rows > 4096 || bytes > MAX_HISTORY_BYTES - 2) {
                // An out-of-window marker still needs the standard retained-origin validation.
                if !self
                    .read_execution_history(id)?
                    .same_execution_source(&source)
                {
                    return Err(StoreError::VersionChanged);
                }
            }
            if let Some(prior) = prior
                && (rows <= prior.rows
                    || prior.revision.checked_add(rows - prior.rows) != Some(records.revision))
            {
                return Err(StoreError::VersionChanged);
            }
            source.execution.validated_files =
                Arc::new(Mutex::new(Some(ExecutionFileVersions::of(&records))));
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
        if let Some(f) = &self.foreground {
            return Ok(f.view(&expected.history.conversation_id)?.0.source_revision
                == expected.source_revision);
        }

        self.execution_source_matches(expected)
    }

    /// Revalidate the exact admitted execution source. Unchanged, previously
    /// validated files need only a fixed number of metadata observations.
    pub fn execution_source_matches(&self, expected: &HistorySnapshot) -> Result<bool, StoreError> {
        if let Some(f) = &self.foreground {
            return Ok(f.view(&expected.history.conversation_id)?.0.source_revision
                == expected.source_revision);
        }

        self.check_execution_source(expected, true)
    }

    fn check_execution_source(
        &self,
        expected: &HistorySnapshot,
        use_identity: bool,
    ) -> Result<bool, StoreError> {
        let id = &expected.history.conversation_id;
        if !valid_id(id, false) {
            return Err(StoreError::InvalidInput);
        }
        let source = &expected.execution;
        if use_identity
            && source.strict == expected.source_revision
            && source.metadata["id"] == id.as_str()
            && source.metadata["contentRevision"].as_u64().unwrap_or(0)
                == expected.history.content_revision
            && source
                .validated_files
                .lock()
                .ok()
                .and_then(|stamp| stamp.clone())
                .is_some_and(|stamp| stamp.unchanged(&self.directory, id))
        {
            return Ok(true);
        }
        let fresh = self.read_execution_history(id)?;
        let same = fresh.same_execution_source(expected);
        if use_identity
            && same
            && let Ok(mut stamp) = source.validated_files.lock()
            && let Ok(fresh_stamp) = fresh.execution.validated_files.lock()
        {
            *stamp = fresh_stamp.clone();
        }
        Ok(same)
    }

    /// Read a bounded execution window. If the window crosses a compaction
    /// boundary, retain the marker and resolve its exact selected origins.
    pub fn read_execution_history(&self, id: &str) -> Result<HistorySnapshot, StoreError> {
        if let Some(f) = &self.foreground {
            return Ok(f.view(id)?.0);
        }

        self.execution_history(id, false)
    }

    pub(crate) fn execution_history(
        &self,
        id: &str,
        locked: bool,
    ) -> Result<HistorySnapshot, StoreError> {
        use crate::conversation_records::RecentRows;
        const WINDOW_ROWS: usize = 4096;
        const WINDOW_BYTES: usize = MAX_HISTORY_BYTES - 2;
        let (window, mut snapshot, validated_files) = self.fold_history(
            id,
            locked,
            || (RecentRows::new(WINDOW_ROWS, WINDOW_BYTES), None, 0usize),
            |(recent, boundary, ordinal), row, line| {
                let bytes = line.len();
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
            let ((mut retained, tail, total, reserved), observed, _) = self.fold_history(
                id,
                locked,
                || {
                    (
                        Vec::new(),
                        RecentRows::new(tail_limit, WINDOW_BYTES),
                        0usize,
                        marker_bytes,
                    )
                },
                |(retained, tail, ordinal, reserved), row, line| {
                    let bytes = line.len();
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
            if !observed.same_execution_source(&snapshot) {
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
        snapshot.execution.validated_files = Arc::new(Mutex::new(Some(validated_files)));
        Ok(snapshot)
    }

    /// Resolve an exact committed record for recovery or settlement. Duplicate
    /// records with this identity cannot authorize an operation.
    pub fn read_committed_message(
        &self,
        id: &str,
        message_id: &str,
    ) -> Result<HistorySnapshot, StoreError> {
        if self.foreground.is_some() {
            return Ok(self.read_tool_intent(id, message_id)?.0);
        }

        if let Ok(snapshot) = crate::store_index::tail::exact(self, id, message_id) {
            return Ok(snapshot);
        }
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

    /// Bind an observed intent to its position and every other committed record.
    /// An identical concurrent result publication can then be recognized without
    /// retaining the rest of the history or dispatching the operation again.
    pub fn read_tool_intent(
        &self,
        id: &str,
        message_id: &str,
    ) -> Result<(HistorySnapshot, [u8; 32]), StoreError> {
        if let Some(f) = &self.foreground {
            let mut snapshot = f.view(id)?.0;
            let mut digest = Sha256::new();
            for m in &snapshot.history.messages {
                if m["id"] != message_id {
                    digest.update(m.to_string().as_bytes());
                }
            }
            snapshot.history.messages.retain(|m| m["id"] == message_id);
            return Ok((snapshot, digest.finalize().into()));
        }

        let ((target, digest), mut snapshot, _) = self.fold_history(
            id,
            false,
            || (None, Sha256::new()),
            |(target, digest), row, line| {
                if row["id"] == message_id {
                    if target.replace(row).is_some() {
                        return Err(StoreError::HistoryCorrupt);
                    }
                    digest.update(0u64.to_be_bytes());
                } else {
                    digest.update((line.len() as u64).to_be_bytes());
                    digest.update(line);
                }
                Ok(())
            },
        )?;
        snapshot.history.messages.extend(target);
        Ok((snapshot, digest.finalize().into()))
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
        if let Ok(rows) = crate::store_index::tail::kind(self, id, kind, limit, budget) {
            return Ok(rows);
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
        #[cfg(windows)]
        let observe_source_keys = || {
            crate::conversation_records::windows_source_keys(
                &files[1],
                before[1].is_some(),
                &files[2],
                before[2].is_some(),
            )
        };
        #[cfg(windows)]
        let windows_source_keys = observe_source_keys()?;
        let mut remaining = budget;
        // Shared across index, history and sidecar, including overwritten keys.
        // Bytes alone do not bound the number of small allocated JSON nodes.
        let mut decode = DecodeBudget(JsonLimits {
            bytes: budget,
            nodes: MAX_HISTORY_NODES,
            depth: 64,
            string_bytes: budget,
        });
        let index = if let Some((raw, version)) =
            crate::store_index::metadata(&files[0], conversation_id)
        {
            if version != before[0] {
                return Err(StoreError::VersionChanged);
            }
            raw
        } else {
            files::read(&files[0], remaining)?.ok_or(StoreError::NotFound)?
        };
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
        #[cfg(windows)]
        if observe_source_keys()? != windows_source_keys {
            return Err(StoreError::VersionChanged);
        }
        let strict = source_revision(&Sha256::digest(index_line).into(), &before[1..]);
        let snapshot = HistorySnapshot {
            history: PersistedHistory {
                conversation_id: conversation_id.to_owned(),
                content_revision: revision,
                messages,
                excluded_from_message_id: excluded,
                requires_runtime_check: true,
            },
            execution: ExecutionSource::new(&strict, &meta, &before[1..]),
            source_revision: strict,
            index_version: before.into_iter().next().flatten(),
        };
        #[cfg(windows)]
        let snapshot = snapshot.with_windows_source_keys(windows_source_keys);
        Ok(snapshot)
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
        let committed = store.read_committed("turn", Some(1), 4096).unwrap();
        assert!(snapshot.same_execution_source(&committed));
        assert!(committed.same_execution_source(&snapshot));
        let scans = std::rc::Rc::new(std::cell::Cell::new(0));
        let observed = scans.clone();
        let _hook = ConversationStore::fixture_sample_hook(move |id, phase| {
            if id == "turn" && phase == "body_scan" {
                observed.set(observed.get() + 1);
            }
        });
        assert!(store.browser_source_matches(&snapshot).unwrap());
        assert!(store.execution_source_matches(&snapshot).unwrap());
        assert_eq!(scans.get(), if cfg!(unix) { 0 } else { 2 });
        assert!(store.check_execution_source(&snapshot, false).unwrap());
        assert_eq!(scans.replace(0), if cfg!(unix) { 1 } else { 3 });
        let mut forged = snapshot.source_only();
        forged.history.content_revision += 1;
        assert!(!store.execution_source_matches(&forged).unwrap());
        let appended = format!("{message}{{\"id\":\"two\",\"role\":\"user\"}}\n");
        fs::write(&body, appended).unwrap();
        assert!(matches!(
            store.execution_source_matches(&snapshot),
            Err(StoreError::CommitUncertain)
        ));
        fs::write(
            &index,
            json!({"id":"turn","messageCount":2,"contentRevision":2}).to_string() + "\n",
        )
        .unwrap();
        assert!(!store.execution_source_matches(&snapshot).unwrap());
        fs::write(&body, &message).unwrap();
        fs::write(&index, format!("{row}\n")).unwrap();
        let snapshot = store.read_execution_history("turn").unwrap();
        let stream = store.directory.join("turn.stream.json");
        let marker = json!({"version":1,"conversationId":"turn","messageId":"one","patch":{}});
        fs::write(&stream, marker.to_string()).unwrap();
        assert!(!store.browser_source_matches(&snapshot).unwrap());
        assert!(!store.execution_source_matches(&snapshot).unwrap());
        let streaming = store.read_execution_history("turn").unwrap();
        let committed = store.read_committed("turn", Some(1), 4096).unwrap();
        assert!(streaming.same_execution_source(&committed));
        assert!(store.browser_source_matches(&streaming).unwrap());
        let mut edited_marker = marker;
        edited_marker["patch"]["content"] = serde_json::json!("changed");
        fs::write(&stream, edited_marker.to_string()).unwrap();
        assert!(!store.execution_source_matches(&streaming).unwrap());
        fs::remove_file(&stream).unwrap();
        assert!(!store.browser_source_matches(&streaming).unwrap());
        assert!(!store.execution_source_matches(&streaming).unwrap());
        let initial_mtime = fs::metadata(&body).unwrap().modified().unwrap();
        fs::write(&body, message.replace("first", "other")).unwrap();
        fs::File::options()
            .write(true)
            .open(&body)
            .unwrap()
            .set_modified(if cfg!(unix) {
                initial_mtime
            } else {
                initial_mtime + std::time::Duration::from_secs(1)
            })
            .unwrap();
        assert!(!store.browser_source_matches(&snapshot).unwrap());
        assert!(!store.execution_source_matches(&snapshot).unwrap());
        let snapshot = store.read_committed("turn", Some(1), 4096).unwrap();
        let modified = fs::metadata(&body).unwrap().modified().unwrap();
        fs::rename(&body, store.directory.join("old.jsonl")).unwrap();
        fs::write(&body, &message).unwrap();
        fs::File::options()
            .write(true)
            .open(&body)
            .unwrap()
            .set_modified(modified)
            .unwrap();
        assert!(!store.browser_source_matches(&snapshot).unwrap());
        assert!(!store.execution_source_matches(&snapshot).unwrap());
        let replacement = store.read_execution_history("turn").unwrap();
        fs::write(
            &index,
            row.replace(r#""contentRevision":1"#, r#""contentRevision":2"#) + "\n",
        )
        .unwrap();
        assert!(!store.browser_source_matches(&replacement).unwrap());
        assert!(!store.execution_source_matches(&replacement).unwrap());
        let before_truncation = store.read_execution_history("turn").unwrap();
        let modified = fs::metadata(&body).unwrap().modified().unwrap();
        fs::write(&body, format!("{}\n", "x".repeat(message.len() - 1))).unwrap();
        fs::File::options()
            .write(true)
            .open(&body)
            .unwrap()
            .set_modified(modified)
            .unwrap();
        assert!(matches!(
            store.execution_source_matches(&before_truncation),
            Err(StoreError::HistoryCorrupt)
        ));
        fs::write(&body, &message).unwrap();
        let before_truncation = store.read_execution_history("turn").unwrap();
        fs::write(&body, []).unwrap();
        assert!(!matches!(
            store.browser_source_matches(&before_truncation),
            Ok(true)
        ));
        fs::write(&body, "invalid record\n").unwrap();
        assert!(store.check_execution_source(&replacement, false).is_err());
        fs::remove_file(&body).unwrap();
        assert!(store.browser_source_matches(&replacement).is_err());
    }
}

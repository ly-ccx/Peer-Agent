//! Existing ConversationStore JSONL write seam. No private execution journal.
use crate::{
    ConversationStore, DirectoryLock, HistorySnapshot, StoreError, durable_jsonl as log, files,
    history::ExpectedSource, valid_id,
};
use crate::{
    conversation_preview::{facts, preview},
    conversation_records::{ConversationRecords, RecentRows, message_id, update_metadata},
};
use serde_json::{Value, json};
use std::{
    collections::{HashMap, VecDeque},
    io::{Read, Seek, SeekFrom},
    path::{Path, PathBuf},
    sync::atomic::AtomicBool,
    sync::{Mutex, OnceLock},
    time::Duration,
};

#[cfg(test)]
thread_local! {
    static FORCE_SCAN: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static ROWS_SCANNED: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

const PREFIX_SLOTS: usize = 8;
const PREFIX_ROWS: usize = 8192; // Each canonical ID is limited to 200 bytes.
const PREFIX_RECEIPT_BYTES: usize = 256 * 1024;
const PREFIX_PREVIEW_BYTES: usize = 16 * 1024;

struct AppendPrefix {
    source: String,
    body: files::FileIdentity,
    index_version: Option<files::FileIdentity>,
    tail: [u8; 32],
    offsets: HashMap<Box<str>, u64>,
    preview: Option<Value>,
    recent: RecentRows,
    receipt_rows: usize,
}

type PrefixCache = Mutex<VecDeque<(PathBuf, AppendPrefix)>>;
fn prefixes() -> &'static PrefixCache {
    static CACHE: OnceLock<PrefixCache> = OnceLock::new();
    CACHE.get_or_init(Mutex::default)
}

fn tail_stamp(path: &Path, appended: &[u8]) -> Option<(files::FileIdentity, [u8; 32])> {
    use sha2::{Digest, Sha256};
    let (mut file, version) = files::open_logical(path, u64::MAX).ok()??;
    // On coarse/non-Unix clocks an equal-size interior overwrite can be
    // indistinguishable from the old generation. Keep the streaming oracle.
    if !cfg!(unix) || version.ino == 0 || version.changed_ns % 1_000_000_000 == 0 {
        return None;
    }
    let len = version.size.min(4096) as usize;
    let mut bytes = [0; 4096];
    file.seek(SeekFrom::Start(version.size - len as u64)).ok()?;
    file.read_exact(&mut bytes[..len]).ok()?;
    let suffix = &appended[appended.len().saturating_sub(len)..];
    (bytes[..len].ends_with(suffix) && files::identity(path).ok()?.as_ref() == Some(&version))
        .then(|| (version, Sha256::digest(&bytes[..len]).into()))
}

fn take_prefix(records: &ConversationRecords<'_>) -> Option<AppendPrefix> {
    let mut cache = prefixes().lock().unwrap_or_else(|e| e.into_inner());
    let i = cache.iter().position(|(p, _)| p == &records.body)?;
    cache.remove(i).map(|(_, prefix)| prefix)
}

fn same_message(row: &Value, candidate: &Value) -> bool {
    row == candidate
        || peer_protocol::javascript_json_string_with_limit(row, log::RECORD_LIMITS.bytes)
            .ok()
            .and_then(|encoded| serde_json::from_str::<Value>(&encoded).ok())
            .as_ref()
            == Some(candidate)
}

fn encode_message<'a>(
    message: &'a Value,
    at: &str,
    classic: bool,
) -> Result<(&'a str, Vec<u8>), StoreError> {
    if !timestamp(at)
        || !message.is_object()
        || (!classic
            && !["user", "assistant", "tool"].contains(&message["role"].as_str().unwrap_or("")))
    {
        return Err(StoreError::InvalidInput);
    }
    let candidate_id = message_id(message).map_err(|_| StoreError::InvalidInput)?;
    if message["role"] == "user"
        && message["content"]
            .as_str()
            .is_none_or(|s| peer_protocol::javascript_trim(s).is_empty())
        && message["attachments"].as_array().is_none_or(Vec::is_empty)
    {
        return Err(StoreError::InvalidInput);
    }
    Ok((candidate_id, log::encode_record(message)?))
}

/// Host creation intent for a project-agent or delegated work-session conversation.
pub struct NewProjectConversation<'a> {
    pub id: Option<&'a str>,
    pub title: &'a str,
    pub workspace_id: &'a str,
    pub workspace_path: Option<&'a str>,
    pub role: &'a str,
    pub parent_conversation_id: Option<&'a str>,
    pub mode: &'a str,
    pub created_at: &'a str,
}
/// Host creation intent. UI text/metadata cannot choose a persisted id.
pub struct NewConversation<'a> {
    pub title: &'a str,
    pub workspace_path: Option<&'a str>,
    pub mode: &'a str,
    pub created_at: &'a str,
}
/// User-selected model metadata, shared with the existing conversation index.
pub struct ConversationModelSelection<'a> {
    pub provider_id: &'a str,
    pub model: &'a str,
    pub effort: &'a str,
}
impl ConversationModelSelection<'_> {
    fn validate(&self) -> Result<(), StoreError> {
        if self.provider_id.is_empty() || self.model.is_empty() {
            return Err(StoreError::InvalidInput);
        }
        Ok(())
    }
    fn stored_effort(&self) -> &str {
        match self.effort {
            "off" | "low" | "high" | "xhigh" | "max" => self.effort,
            _ => "default",
        }
    }
    pub fn matches(&self, meta: &Value) -> bool {
        meta["modelProviderId"] == self.provider_id
            && meta["model"] == self.model
            && meta["effort"] == self.stored_effort()
    }
    fn apply(&self, meta: &mut Value) {
        let before = crate::context_model_key(meta);
        meta["modelProviderId"] = json!(self.provider_id);
        meta["model"] = json!(self.model);
        meta["effort"] = json!(self.stored_effort());
        if crate::context_model_key(meta) != before {
            meta["contextSnapshot"] = Value::Null;
        }
    }
}

#[derive(Debug)]
pub struct MessageCommit {
    /// Durable source and revision with a bounded recent window for legacy
    /// callers. Model projection uses `read_execution_history` to resolve
    /// compaction origins that may predate this receipt window.
    pub snapshot: HistorySnapshot,
    pub already_committed: bool,
}
#[derive(Debug, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ContextBoundaryCommit {
    pub boundary_id: Option<String>,
    pub created: bool,
    pub revision: u64,
    pub timestamp: Option<String>,
}

pub(super) fn timestamp(at: &str) -> bool {
    at.len() <= 64
        && time::OffsetDateTime::parse(at, &time::format_description::well_known::Rfc3339).is_ok()
}
pub(crate) fn lock_index(
    directory: &Path,
    cancel: Option<&AtomicBool>,
) -> Result<DirectoryLock, StoreError> {
    // Bot and worker runtimes serialize durable writes to the same index.
    // Allow ordinary writer contention while returning promptly for a retained lock.
    DirectoryLock::acquire(
        &directory.join("index.jsonl"),
        Duration::from_secs(2),
        cancel,
    )
}
pub(crate) fn locks(
    directory: &Path,
    id: Option<&str>,
    cancel: Option<&AtomicBool>,
) -> Result<Vec<DirectoryLock>, StoreError> {
    let mut held = vec![lock_index(directory, cancel)?];
    if let Some(id) = id {
        held.push(DirectoryLock::acquire(
            &directory.join(format!("{id}.jsonl")),
            Duration::from_millis(100),
            cancel,
        )?);
    }
    Ok(held)
}
// Other users of locks(), including whole-body rewrites and the usage ledger,
// rely on the legacy crash fence. Opt in only for recoverable publications.
struct ConversationLocks(Vec<DirectoryLock>);

impl ConversationLocks {
    fn check(&self) -> Result<(), StoreError> {
        self.0.iter().try_for_each(DirectoryLock::check_owned)
    }

    fn publish_index(
        &self,
        path: &Path,
        rows: &[Value],
        version: &Option<files::FileIdentity>,
        cancel: Option<&AtomicBool>,
    ) -> Result<(), StoreError> {
        use std::io::Write;
        let mut temp = log::replacement(path)?;
        for row in rows {
            log::check_cancel(cancel)?;
            temp.write_all(&log::encode_record(row)?)
                .map_err(|_| StoreError::ReadFailed)?;
        }
        log::publish_replacement(path, temp, version, cancel, || self.check())?;
        self.check().map_err(|_| StoreError::CommitUncertain)
    }
}

fn recoverable_locks(
    directory: &Path,
    id: Option<&str>,
    cancel: Option<&AtomicBool>,
) -> Result<ConversationLocks, StoreError> {
    let mut held = vec![DirectoryLock::acquire_v2(
        &directory.join("index.jsonl"),
        Duration::from_secs(2),
        cancel,
    )?];
    if let Some(id) = id {
        held.push(DirectoryLock::acquire_v2(
            &directory.join(format!("{id}.jsonl")),
            Duration::from_millis(100),
            cancel,
        )?);
    }
    Ok(ConversationLocks(held))
}

pub(super) fn revision(meta: &Value) -> Result<u64, StoreError> {
    meta["contentRevision"]
        .as_u64()
        .filter(|v| *v < 9_007_199_254_740_991)
        .ok_or(StoreError::HistoryCorrupt)
}
pub(super) fn position(index: &[Value], id: &str) -> Result<usize, StoreError> {
    let mut found = None;
    for (i, row) in index.iter().enumerate() {
        if row["id"] == id && found.replace(i).is_some() {
            return Err(StoreError::HistoryCorrupt);
        }
    }
    found.ok_or(StoreError::NotFound)
}
pub(super) fn next_revision(revision: u64) -> Result<u64, StoreError> {
    revision
        .checked_add(1)
        .filter(|v| *v < 9_007_199_254_740_991)
        .ok_or(StoreError::HistoryLimit)
}
type DirectHandoff<'a> = (
    &'a crate::HistorySnapshot,
    &'a peer_protocol::runtime_harness::LockedConversationRuntime,
    &'a peer_protocol::runtime_harness::ContextHandoffPack,
    &'a str,
);

impl ConversationStore {
    pub(crate) fn write_directory(&self) -> Result<PathBuf, StoreError> {
        log::directory(&self.directory)
    }
    pub fn create(
        &self,
        input: &NewConversation<'_>,
        cancel: Option<&AtomicBool>,
    ) -> Result<Value, StoreError> {
        self.create_with_model(input, None, cancel)
    }

    pub fn create_with_model(
        &self,
        input: &NewConversation<'_>,
        model: Option<&ConversationModelSelection<'_>>,
        cancel: Option<&AtomicBool>,
    ) -> Result<Value, StoreError> {
        log::check_cancel(cancel)?;
        if let Some(model) = model {
            model.validate()?;
        }
        if input.title.is_empty()
            || input.title.len() > 1024
            || !["chat", "plan", "goal"].contains(&input.mode)
            || !timestamp(input.created_at)
            || input.workspace_path.is_some_and(|p| p.len() > 16_384)
        {
            return Err(StoreError::InvalidInput);
        }
        let directory = self.write_directory()?;
        let held = recoverable_locks(&directory, None, cancel)?;
        let file = directory.join("index.jsonl");
        let version = files::identity(&file)?;
        let mut index = log::read_records(&file, cancel)?;
        let mut meta = json!({"id":uuid::Uuid::new_v4().to_string(),"title":input.title,"workspacePath":input.workspace_path,"mode":input.mode,"fastMode":false,"preferredExecutionIsolation":"none","effort":"default","modelProviderId":null,"status":"active","archivedAt":null,"lastReadAt":input.created_at,"pinnedAt":null,"pinnedOrder":null,"messageCount":0,"contentRevision":0,"contextSnapshot":null,"createdAt":input.created_at,"updatedAt":input.created_at});
        if let Some(model) = model {
            model.apply(&mut meta);
        }
        preview(&mut meta, &[]);
        index.push(meta.clone());
        held.publish_index(&file, &index, &version, cancel)?;
        Ok(meta)
    }
    /// Publish a Bot-owned conversation and its source closure in the same
    /// atomic index replacement. The source snapshot fences its body and run.
    pub fn create_direct_conversation(
        &self,
        input: &NewProjectConversation<'_>,
        root: &str,
        candidate: &peer_protocol::runtime_harness::RuntimeBinding,
        handoff: Option<DirectHandoff<'_>>,
    ) -> Result<Value, StoreError> {
        self.create_project_conversation_inner(input, None, None, Some((root, candidate, handoff)))
    }

    /// Create a canonical project conversation in the shared index.
    pub fn create_project_conversation(
        &self,
        input: &NewProjectConversation<'_>,
        model: Option<&ConversationModelSelection<'_>>,
        cancel: Option<&AtomicBool>,
    ) -> Result<Value, StoreError> {
        self.create_project_conversation_inner(input, model, cancel, None)
    }

    fn create_project_conversation_inner(
        &self,
        input: &NewProjectConversation<'_>,
        model: Option<&ConversationModelSelection<'_>>,
        cancel: Option<&AtomicBool>,
        direct: Option<(
            &str,
            &peer_protocol::runtime_harness::RuntimeBinding,
            Option<DirectHandoff<'_>>,
        )>,
    ) -> Result<Value, StoreError> {
        log::check_cancel(cancel)?;
        if let Some(model) = model {
            model.validate()?;
        }
        if input.title.is_empty()
            || input.title.len() > 1024
            || !valid_id(input.workspace_id, true)
            || !matches!(
                input.role,
                "project_agent"
                    | "work_session"
                    | "matter_thread"
                    | "group_speaker"
                    | "bus_delivery"
                    | "routine_run"
            )
            || !matches!(input.mode, "chat" | "plan" | "goal" | "project_agent")
            || !timestamp(input.created_at)
            || input.workspace_path.is_some_and(|p| p.len() > 16_384)
            || input
                .parent_conversation_id
                .is_some_and(|id| !valid_id(id, false))
            || input.id.is_some_and(|id| !valid_id(id, false))
        {
            return Err(StoreError::InvalidInput);
        }
        let directory = self.write_directory()?;
        let source = direct.and_then(|(_, _, handoff)| handoff.map(|(source, _, _, _)| source));
        let held = recoverable_locks(
            &directory,
            source.map(|source| source.history.conversation_id.as_str()),
            cancel,
        )?;
        let file = directory.join("index.jsonl");
        let version = files::identity(&file)?;
        let mut index = log::read_records(&file, cancel)?;
        let id = input
            .id
            .map(str::to_owned)
            .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
        if let Some(row) = index.iter().find(|row| row["id"] == id) {
            if direct
                .and_then(|(_, _, handoff)| handoff)
                .is_some_and(|(_, _, _, key)| {
                    row["workspaceId"] == input.workspace_id && row["handoffRequestKey"] == key
                })
            {
                return Ok(row.clone());
            }
            return Err(StoreError::VersionChanged);
        }
        let mut meta = json!({
            "id": id,
            "title": input.title,
            "workspacePath": input.workspace_path,
            "workspaceId": input.workspace_id,
            "role": input.role,
            "mode": input.mode,
            "fastMode": false,
            "preferredExecutionIsolation": "none",
            "effort": "default",
            "modelProviderId": null,
            "status": "active",
            "archivedAt": null,
            "lastReadAt": input.created_at,
            "pinnedAt": null,
            "pinnedOrder": null,
            "messageCount": 0,
            "contentRevision": 0,
            "contextSnapshot": null,
            "createdAt": input.created_at,
            "updatedAt": input.created_at
        });
        if let Some(parent) = input.parent_conversation_id {
            meta["parentConversationId"] = json!(parent);
        }
        if let Some(model) = model {
            model.apply(&mut meta);
        }
        if let Some((root, candidate, handoff)) = direct {
            let root_meta = &index[position(&index, root)?];
            if root_meta["workspaceId"] != input.workspace_id
                || root_meta["role"] != "project_agent"
            {
                return Err(StoreError::InvalidInput);
            }
            meta["directConversationRoot"] = json!(root);
            meta["runtimeCandidate"] = json!(candidate);
            if let Some((source, locked, pack, key)) = handoff {
                let source_id = &source.history.conversation_id;
                let old = position(&index, source_id)?;
                if index[old]["workspaceId"] != input.workspace_id
                    || index[old]["role"] != "project_agent"
                    || (source_id != root && index[old]["directConversationRoot"] != root)
                    || !index[old]["handoffDestinationId"].is_null()
                    || self.execution_history(source_id, true)?.source_revision
                        != source.source_revision
                {
                    return Err(StoreError::VersionChanged);
                }
                index[old]["handoffDestinationId"] = json!(id);
                meta["lockedRuntime"] = json!(locked);
                meta["contextHandoffPack"] = json!(pack);
                meta["handoffRequestKey"] = json!(key);
            }
        }
        preview(&mut meta, &[]);
        index.push(meta.clone());
        held.publish_index(&file, &index, &version, cancel)?;
        Ok(meta)
    }
    /// Validate a project message before accepting it into a durable input queue.
    /// Uses the same per-record checks as append, independently of the conversation.
    pub fn validate_project_message(message: &Value, at: &str) -> Result<(), StoreError> {
        encode_message(message, at, false).map(|_| ())
    }

    /// Append a message to a conversation using the canonical index→body lock,
    /// returning `already_committed = true` if an identical message id already exists.
    pub fn append_message_idempotent(
        &self,
        conversation_id: &str,
        message: &Value,
        at: &str,
        cancel: Option<&AtomicBool>,
    ) -> Result<MessageCommit, StoreError> {
        self.commit_inner(
            conversation_id,
            None,
            message,
            at,
            cancel,
            false,
            4096,
            || Ok(()),
        )
        .map(|(commit, _)| commit)
    }
    /// Append one Bot context boundary after the latest public transcript row.
    /// The Host owns turn admission. The store CAS also fences other writers
    /// such as card publishers, which do not own a model turn.
    pub fn append_context_boundary(
        &self,
        id: &str,
        at: &str,
        is_public: impl Fn(&Value) -> bool,
    ) -> Result<ContextBoundaryCommit, StoreError> {
        use peer_protocol::CONTEXT_BOUNDARY_KIND;
        let marker = json!({
            "id": uuid::Uuid::new_v4().to_string(),
            "kind": CONTEXT_BOUNDARY_KIND,
            "role": "assistant",
            "content": "",
            "createdAt": at,
        });
        for _ in 0..3 {
            let (last, snapshot) = self.fold_committed(
                id,
                || None,
                |last, row, _| {
                    if is_public(&row) {
                        *last = Some(row);
                    }
                    Ok(())
                },
            )?;
            let revision = snapshot.history.content_revision;
            let Some(last) = last else {
                return Ok(ContextBoundaryCommit {
                    boundary_id: None,
                    created: false,
                    revision,
                    timestamp: None,
                });
            };
            if last["kind"] == CONTEXT_BOUNDARY_KIND {
                // A retry also completes index publication if the prior writer
                // durably appended the boundary but did not publish its index.
                let receipt = self.append_message_idempotent(
                    id,
                    &last,
                    last["createdAt"]
                        .as_str()
                        .ok_or(StoreError::HistoryCorrupt)?,
                    None,
                )?;
                return Ok(ContextBoundaryCommit {
                    boundary_id: Some(message_id(&last)?.to_owned()),
                    created: false,
                    revision: receipt.snapshot.history.content_revision,
                    timestamp: last["createdAt"].as_str().map(str::to_owned),
                });
            }
            match self.commit_message(&snapshot, &marker, at, None) {
                Ok(receipt) => {
                    return Ok(ContextBoundaryCommit {
                        boundary_id: Some(message_id(&marker)?.to_owned()),
                        created: !receipt.already_committed,
                        revision: receipt.snapshot.history.content_revision,
                        timestamp: Some(at.to_owned()),
                    });
                }
                Err(StoreError::VersionChanged) => continue,
                Err(StoreError::CommitUncertain) => {
                    self.reconcile_index(id, at, None)?;
                }
                Err(error) => return Err(error),
            }
        }
        Err(StoreError::VersionChanged)
    }

    /// Change the ordinary chat model before acknowledging the selection.
    /// An executing or unreconciled conversation still owns its metadata.
    pub fn update_chat_model(
        &self,
        id: &str,
        workspace: &str,
        model: &ConversationModelSelection<'_>,
        at: &str,
    ) -> Result<(), StoreError> {
        model.validate()?;
        if !valid_id(id, false) || !timestamp(at) {
            return Err(StoreError::InvalidInput);
        }
        let directory = self.write_directory()?;
        let held = recoverable_locks(&directory, Some(id), None)?;
        let file = directory.join("index.jsonl");
        let version = files::identity(&file)?;
        let mut index = log::read_records(&file, None)?;
        let pos = position(&index, id)?;
        let row = &mut index[pos];
        if row["workspacePath"] != workspace
            || row["mode"] != "chat"
            || !row["parentConversationId"].is_null()
            || !row["role"].is_null() && row["role"] != "chat"
        {
            return Err(StoreError::OutOfScope);
        }
        if crate::conversation_execution::decode(row, id)?.is_some_and(|run| !run.permits_new_run())
            || files::identity(&directory.join(format!("{id}.stream.json")))?.is_some()
        {
            return Err(StoreError::ExecutionBusy);
        }
        if model.matches(row) {
            // A retry after rename with uncertain durability must still sync.
            return log::sync_dir(&directory);
        }
        model.apply(row);
        row["updatedAt"] = json!(at);
        if files::identity(&file)? != version {
            return Err(StoreError::VersionChanged);
        }
        held.publish_index(&file, &index, &version, None)
    }

    fn mutate_ordinary_metadata(
        &self,
        id: &str,
        workspace: &str,
        at: &str,
        apply: impl FnOnce(&mut Value, &Path) -> Result<bool, StoreError>,
    ) -> Result<(), StoreError> {
        if !valid_id(id, false) || !timestamp(at) {
            return Err(StoreError::InvalidInput);
        }
        let directory = self.write_directory()?;
        let held = recoverable_locks(&directory, Some(id), None)?;
        let file = directory.join("index.jsonl");
        let version = files::identity(&file)?;
        let mut index = log::read_records(&file, None)?;
        let pos = position(&index, id)?;
        let row = &mut index[pos];
        if row["workspacePath"] != workspace
            || !matches!(row["mode"].as_str(), Some("chat" | "plan" | "goal"))
            || !row["parentConversationId"].is_null()
            || !row["role"].is_null() && row["role"] != "chat"
        {
            return Err(StoreError::OutOfScope);
        }
        if crate::conversation_execution::decode(row, id)?.is_some_and(|run| !run.permits_new_run())
            || files::identity(&directory.join(format!("{id}.stream.json")))?.is_some()
        {
            return Err(StoreError::ExecutionBusy);
        }
        if !apply(row, &directory)? {
            return log::sync_dir(&directory);
        }
        row["updatedAt"] = json!(at);
        if files::identity(&file)? != version {
            return Err(StoreError::VersionChanged);
        }
        held.publish_index(&file, &index, &version, None)
    }

    /// Change the runtime mode (`chat` / `plan` / `goal`) of an idle ordinary conversation.
    pub fn update_ordinary_mode(
        &self,
        id: &str,
        workspace: &str,
        mode: &str,
        at: &str,
    ) -> Result<(), StoreError> {
        if !matches!(mode, "chat" | "plan" | "goal") {
            return Err(StoreError::InvalidInput);
        }
        self.mutate_ordinary_metadata(id, workspace, at, |row, _| {
            if row["mode"] == mode {
                return Ok(false);
            }
            row["mode"] = json!(mode);
            Ok(true)
        })
    }

    /// Change the selected model of an idle ordinary conversation (`chat` / `plan` / `goal`).
    pub fn update_ordinary_model(
        &self,
        id: &str,
        workspace: &str,
        model: &ConversationModelSelection<'_>,
        at: &str,
    ) -> Result<(), StoreError> {
        model.validate()?;
        self.mutate_ordinary_metadata(id, workspace, at, |row, _| {
            if model.matches(row) {
                return Ok(false);
            }
            model.apply(row);
            Ok(true)
        })
    }

    /// CAS protects both logical revision and actual source identity. A repeated
    /// identical message id is a read receipt, never another append or execution.
    pub fn commit_message(
        &self,
        expected: &HistorySnapshot,
        message: &Value,
        at: &str,
        cancel: Option<&AtomicBool>,
    ) -> Result<MessageCommit, StoreError> {
        self.commit_inner(
            &expected.history.conversation_id,
            Some(ExpectedSource::Strict(expected)),
            message,
            at,
            cancel,
            false,
            4096,
            || Ok(()),
        )
        .map(|(commit, _)| commit)
        .map_err(|error| error.log_storage_error("conversation", "append"))
    }

    pub fn commit_execution_message(
        &self,
        expected: &HistorySnapshot,
        message: &Value,
        at: &str,
        cancel: Option<&AtomicBool>,
    ) -> Result<MessageCommit, StoreError> {
        if let Some(f) = &self.foreground {
            return f.commit(expected, message, false);
        }

        self.commit_inner(
            &expected.history.conversation_id,
            Some(ExpectedSource::Execution(expected)),
            message,
            at,
            cancel,
            false,
            4096,
            || Ok(()),
        )
        .map(|(commit, _)| commit)
        .map_err(|error| error.log_storage_error("conversation", "append"))
    }

    /// Keep the regular append transaction and CAS, returning only its source receipt.
    pub fn commit_browser_dispatch_message(
        &self,
        expected: &HistorySnapshot,
        message: &Value,
        at: &str,
    ) -> Result<MessageCommit, StoreError> {
        if let Some(f) = &self.foreground {
            return f.commit(expected, message, false);
        }

        self.commit_inner(
            &expected.history.conversation_id,
            Some(ExpectedSource::Execution(expected)),
            message,
            at,
            None,
            false,
            0,
            || Ok(()),
        )
        .map(|(commit, _)| commit)
        .map_err(|error| error.log_storage_error("conversation", "append"))
    }

    pub(crate) fn commit_classic_message(
        &self,
        id: &str,
        message: &Value,
        at: &str,
    ) -> Result<(Value, bool), StoreError> {
        self.commit_inner(id, None, message, at, None, true, 0, || Ok(()))
            .map(|(commit, metadata)| (metadata, commit.already_committed))
            .map_err(|error| error.log_storage_error("conversation", "append"))
    }

    #[allow(clippy::too_many_arguments)]
    fn commit_inner(
        &self,
        id: &str,
        expected: Option<ExpectedSource<'_>>,
        message: &Value,
        at: &str,
        cancel: Option<&AtomicBool>,
        classic: bool,
        receipt_rows: usize,
        after_body: impl FnOnce() -> Result<(), StoreError>,
    ) -> Result<(MessageCommit, Value), StoreError> {
        log::check_cancel(cancel)?;
        if !valid_id(id, false) {
            return Err(StoreError::InvalidInput);
        }
        let (candidate_id, encoded) = encode_message(message, at, classic)?;
        // Compare the persisted JSON representation (including JS number encoding).
        let candidate =
            serde_json::from_slice::<Value>(&encoded).map_err(|_| StoreError::InvalidInput)?;
        let directory = self.write_directory()?;
        let held = recoverable_locks(&directory, Some(id), cancel)?;
        crate::segments::recover(&directory.join(format!("{id}.jsonl")))?;
        let records = ConversationRecords::open(&directory, id, cancel)?;
        if classic {
            crate::conversation_crud::check_execution_available(&records.row.metadata, id)?;
        } else {
            revision(&records.row.metadata)?;
        }
        let previous = take_prefix(&records);
        let eligible = records.stream_version.is_none()
            && cfg!(unix)
            && expected.is_none_or(|expected| {
                matches!(expected, ExpectedSource::Strict(_))
                    && expected.matches(&records.snapshot(Vec::new()))
            });
        #[cfg(test)]
        let eligible = eligible && !FORCE_SCAN.get();
        let hit = previous.filter(|p| {
            eligible
                && p.receipt_rows == receipt_rows
                && records.row.metadata["messageCount"].as_u64() == Some(p.offsets.len() as u64)
                && p.index_version == records.row.version
                && records.body_version.as_ref() == Some(&p.body)
                && p.offsets.len() < PREFIX_ROWS
                && records.snapshot(Vec::new()).source_revision == p.source
                && tail_stamp(&records.body, &[])
                    .is_some_and(|(v, hash)| v == p.body && hash == p.tail)
        });
        let hit = hit.and_then(|prefix| {
            let existing = match prefix.offsets.get(candidate_id) {
                None => None,
                Some(offset) => {
                    let row = records.cached_record(*offset)?;
                    if row["id"] != candidate_id {
                        return None;
                    }
                    Some(same_message(&row, &candidate))
                }
            };
            Some((prefix, existing))
        });
        let (mut recent, latest_preview, matches, identical, count, mut offsets) =
            if let Some((prefix, existing)) = hit {
                records.check()?;
                (
                    prefix.recent,
                    prefix.preview,
                    usize::from(existing.is_some()),
                    existing.unwrap_or(false),
                    prefix.offsets.len() as u64,
                    Some(prefix.offsets),
                )
            } else if records
                .body_version
                .as_ref()
                .is_some_and(|v| v.size >= 8 * 1024 * 1024)
                && let Ok((count, existing, recent)) =
                    crate::store_index::tail::append_state(self, id, candidate_id, receipt_rows)
            {
                records.check()?;
                (
                    recent,
                    records.row.metadata.get("preview").cloned(),
                    usize::from(existing.is_some()),
                    existing
                        .as_ref()
                        .is_some_and(|old| same_message(old, &candidate)),
                    count,
                    None,
                )
            } else {
                let mut offsets = (eligible
                    && records.row.metadata["messageCount"].as_u64().unwrap_or(0)
                        < PREFIX_ROWS as u64)
                    .then(HashMap::new);
                let mut recent = RecentRows::new(receipt_rows, log::MAX_BYTES);
                let mut latest_preview = None;
                let mut matches = 0;
                let mut identical = false;
                let mut offset = 0;
                let count = records.scan(cancel, |line, row, _| {
                    if let Some(row) = row {
                        #[cfg(test)]
                        ROWS_SCANNED.set(ROWS_SCANNED.get() + 1);
                        if let Some(ids) = offsets.as_mut()
                            && (ids.len() >= PREFIX_ROWS
                                || ids.insert(message_id(&row)?.into(), offset).is_some())
                        {
                            offsets = None;
                        }
                        if row["id"] == candidate_id {
                            matches += 1;
                            identical = same_message(&row, &candidate);
                        }
                        if let Some(preview) = facts(&row) {
                            latest_preview = Some(preview);
                        }
                        recent.push(row, line.len());
                    }
                    offset += line.len() as u64;
                    Ok(())
                })?;
                (recent, latest_preview, matches, identical, count, offsets)
            };
        if records.excluded().is_some() {
            return Err(StoreError::StreamStateInvalid);
        }
        let indexed = if classic && records.row.metadata["messageCount"].is_null() {
            count
        } else {
            records.indexed_count(count)?
        };
        if matches > 1 || (matches == 1 && !identical) {
            return Err(StoreError::VersionChanged);
        }
        if let Some(expected) = expected {
            // An explicit CAS request cannot authorize a new append on top of
            // a partially committed revision. Its owner can reconcile and retry.
            if indexed != count {
                return Err(StoreError::CommitUncertain);
            }
            if (matches == 0 || matches!(expected, ExpectedSource::Execution(_)))
                && !expected.matches(&records.snapshot(Vec::new()))
            {
                return Err(StoreError::VersionChanged);
            }
        }
        if indexed == count && matches == 1 {
            return Ok((
                MessageCommit {
                    snapshot: records.snapshot(recent.into_rows()),
                    already_committed: true,
                },
                records.row.metadata,
            ));
        }

        let mut records = records;
        if indexed < count {
            offsets = None;
            // Prove both revision increments are available before making any
            // change when reconciliation is followed by a new append.
            let repaired = next_revision(records.revision)?;
            if matches == 0 {
                next_revision(repaired)?;
            }
            let (metadata, encoded_meta) = publish_reconciled_index(
                &held,
                &records,
                count,
                repaired,
                at,
                latest_preview.clone(),
                cancel,
            )?;
            if matches == 1 {
                return Ok((
                    MessageCommit {
                        snapshot: records.published_snapshot(
                            repaired,
                            Some(&encoded_meta),
                            None,
                            recent.into_rows(),
                        )?,
                        already_committed: true,
                    },
                    metadata,
                ));
            }
            records.accept_index(metadata, &encoded_meta, repaired)?;
        }

        let next = next_revision(records.revision)?;
        let mut metadata = records.row.metadata.clone();
        if classic
            && metadata["title"].as_str().is_none_or(str::is_empty)
            && candidate["role"] == "user"
            && let Some(content) = candidate["content"]
                .as_str()
                .filter(|content| !peer_protocol::javascript_trim(content).is_empty())
        {
            let (source, draft) = crate::conversation_crud::build_draft_title(content);
            metadata["title"] = json!(draft);
            metadata["titleSource"] = json!(source);
        }
        let preview = facts(&candidate).or(latest_preview);
        update_metadata(&mut metadata, count + 1, next, at, preview.clone());
        let (index, encoded_meta) = records.prepare_index(&metadata, cancel)?;
        records.check()?;
        held.check()?;
        crate::segments::append(
            &records.body,
            count,
            &records.body_version,
            &encoded,
            cancel,
        )?;
        // From this point an error does not imply the body was rolled back.
        let appended_version = offsets
            .as_ref()
            .and_then(|_| files::identity(&records.body).ok().flatten());
        after_body().map_err(|_| StoreError::CommitUncertain)?;
        crate::conversation_records::publish_index(
            &records.index,
            index,
            &records.row.version,
            None,
            || {
                held.check()?;
                if files::identity(&records.stream)? != records.stream_version {
                    return Err(StoreError::VersionChanged);
                }
                Ok(())
            },
        )
        .map_err(|_| StoreError::CommitUncertain)?;
        held.check().map_err(|_| StoreError::CommitUncertain)?;
        // An unavailable projection cannot undo a durable history commit.
        let _ =
            crate::store_index::published(&records, &metadata, &encoded_meta, &candidate, &encoded);
        recent.push(candidate, encoded.len());
        let mut snapshot = records
            .published_snapshot(next, Some(&encoded_meta), None, Vec::new())
            .map_err(|_| StoreError::CommitUncertain)?;
        if let (Some(mut offsets), Some(body)) = (offsets, appended_version)
            && offsets.len() < PREFIX_ROWS
            && recent.bytes() <= PREFIX_RECEIPT_BYTES
            && preview
                .as_ref()
                .is_none_or(|p| p.to_string().len() <= PREFIX_PREVIEW_BYTES)
            && body.size
                == records.body_version.as_ref().map_or(0, |v| v.size) + encoded.len() as u64
            && records
                .body_version
                .as_ref()
                .is_none_or(|v| v.dev == body.dev && v.ino == body.ino)
            && let Some((published, tail)) = tail_stamp(&records.body, &encoded)
            && published == body
        {
            offsets.insert(candidate_id.into(), body.size - encoded.len() as u64);
            let prefix = AppendPrefix {
                source: snapshot.source_revision.clone(),
                body,
                index_version: snapshot.index_version.clone(),
                tail,
                offsets,
                preview,
                recent: recent.clone(),
                receipt_rows,
            };
            let mut cache = prefixes().lock().unwrap_or_else(|e| e.into_inner());
            cache.push_front((records.body.clone(), prefix));
            cache.truncate(PREFIX_SLOTS);
        }
        snapshot.history.messages = recent.into_rows();
        Ok((
            MessageCommit {
                snapshot,
                already_committed: false,
            },
            metadata,
        ))
    }

    /// Host-owned repair of derived counts from a fully validated body.
    /// Recovery of tool outcomes still requires its own ledger and handles.
    pub fn reconcile_index(
        &self,
        id: &str,
        at: &str,
        cancel: Option<&AtomicBool>,
    ) -> Result<HistorySnapshot, StoreError> {
        if !valid_id(id, false) || !timestamp(at) {
            return Err(StoreError::InvalidInput);
        }
        let directory = self.write_directory()?;
        let held = recoverable_locks(&directory, Some(id), cancel)?;
        if files::identity(&directory.join(format!("{id}.stream.json")))?.is_some() {
            return Err(StoreError::StreamStateInvalid);
        }
        let records = ConversationRecords::open(&directory, id, cancel)?;
        let mut recent = RecentRows::new(4096, log::MAX_BYTES);
        let mut latest_preview = None;
        let count = records.scan(cancel, |line, row, _| {
            if let Some(row) = row {
                if let Some(preview) = facts(&row) {
                    latest_preview = Some(preview);
                }
                recent.push(row, line.len());
            }
            Ok(())
        })?;
        if records.indexed_count(count)? == count {
            return Ok(records.snapshot(recent.into_rows()));
        }
        let next = next_revision(records.revision)?;
        let (_, encoded) =
            publish_reconciled_index(&held, &records, count, next, at, latest_preview, cancel)?;
        records.published_snapshot(next, Some(&encoded), None, recent.into_rows())
    }
    /// Inject a competing metadata publication through the active fact source.
    #[cfg(feature = "test-fixtures")]
    pub fn fixture_edit_metadata(
        &self,
        id: &str,
        edit: impl FnOnce(&mut Value),
    ) -> Result<(), StoreError> {
        let directory = self.write_directory()?;
        let held = recoverable_locks(&directory, None, None)?;
        let file = directory.join("index.jsonl");
        let version = files::identity(&file)?;
        let mut rows = log::read_records(&file, None)?;
        let pos = position(&rows, id)?;
        edit(&mut rows[pos]);
        held.publish_index(&file, &rows, &version, None)
    }

    #[cfg(feature = "test-fixtures")]
    pub fn commit_message_fixture(
        &self,
        expected: &HistorySnapshot,
        message: &Value,
        at: &str,
        crash: bool,
    ) -> Result<MessageCommit, StoreError> {
        self.commit_inner(
            &expected.history.conversation_id,
            Some(ExpectedSource::Strict(expected)),
            message,
            at,
            None,
            false,
            4096,
            || {
                if crash {
                    std::process::exit(77)
                }
                Err(StoreError::ReadFailed)
            },
        )
        .map(|(commit, _)| commit)
    }
}

fn publish_reconciled_index(
    held: &ConversationLocks,
    records: &ConversationRecords<'_>,
    count: u64,
    revision: u64,
    at: &str,
    latest_preview: Option<Value>,
    cancel: Option<&AtomicBool>,
) -> Result<(Value, Vec<u8>), StoreError> {
    let mut metadata = records.row.metadata.clone();
    update_metadata(&mut metadata, count, revision, at, latest_preview);
    let (index, encoded) = records.prepare_index(&metadata, cancel)?;
    // The index can claim only body bytes that have reached durable storage.
    log::append_checked(
        &records.body,
        &[],
        u64::MAX,
        records.body_version.clone(),
        cancel,
    )?;
    crate::conversation_records::publish_index(
        &records.index,
        index,
        &records.row.version,
        cancel,
        || {
            held.check()?;
            records.check()
        },
    )?;
    held.check().map_err(|_| StoreError::CommitUncertain)?;
    Ok((metadata, encoded))
}

#[cfg(test)]
mod prefix_tests {
    use super::*;
    use std::{fs, time::Instant};

    #[test]
    fn shadow_classic_append_prefix() {
        compare_classic_appends(12);
    }

    #[test]
    #[ignore = "explicit 2000 durable commits on the caller's filesystem"]
    fn shadow_classic_append_benchmark() {
        compare_classic_appends(1000);
    }

    #[cfg(feature = "test-fixtures")]
    #[test]
    fn shadow_execution_read_waits_for_index_publication() {
        use std::sync::mpsc;
        use std::time::Duration;

        let root = tempfile::tempdir().unwrap();
        let directory = root.path().join("conversations");
        fs::create_dir_all(&directory).unwrap();
        fs::write(
            directory.join("index.jsonl"),
            b"{\"id\":\"shadow\",\"messageCount\":0,\"contentRevision\":0}\n",
        )
        .unwrap();
        let store = ConversationStore::new(root.path());
        let row = json!({"id":"one","role":"assistant","content":"committed"});
        let (synced, paused) = mpsc::channel();
        let (publish, resume) = mpsc::channel();
        let (ahead, waiting) = mpsc::channel();
        let timeout = Duration::from_secs(5);
        std::thread::scope(|scope| {
            let store = &store;
            let row = &row;
            let writer = scope.spawn(move || {
                store
                    .commit_inner(
                        "shadow",
                        None,
                        row,
                        "2026-12-01T00:00:00Z",
                        None,
                        true,
                        0,
                        || {
                            synced.send(()).unwrap();
                            resume.recv_timeout(timeout).unwrap();
                            Ok(())
                        },
                    )
                    .unwrap()
            });
            paused.recv_timeout(timeout).unwrap();
            let reader = scope.spawn(move || {
                let _hook = ConversationStore::fixture_sample_hook(move |id, phase| {
                    if id == "shadow" && phase == "body_ahead" {
                        ahead.send(()).unwrap();
                    }
                });
                store
                    .fold_committed("shadow", Vec::new, |rows, value, _| {
                        rows.push(value);
                        Ok(())
                    })
                    .unwrap()
            });
            waiting.recv_timeout(timeout).unwrap();
            assert!(!reader.is_finished());
            publish.send(()).unwrap();
            let (rows, snapshot) = reader.join().unwrap();
            let (commit, _) = writer.join().unwrap();
            assert_eq!(rows.len(), 1);
            assert_eq!(rows[0]["id"], "one");
            assert_eq!(rows[0]["content"], "committed");
            assert_eq!(snapshot.source_revision, commit.snapshot.source_revision);
        });
    }

    #[cfg(feature = "test-fixtures")]
    #[test]
    fn shadow_execution_read_cancels_before_index_publication() {
        use std::sync::{Arc, atomic::Ordering, mpsc};

        let root = tempfile::tempdir().unwrap();
        let directory = root.path().join("conversations");
        fs::create_dir(&directory).unwrap();
        fs::write(
            directory.join("index.jsonl"),
            b"{\"id\":\"shadow\",\"messageCount\":0,\"contentRevision\":0}\n",
        )
        .unwrap();
        let store = ConversationStore::new(root.path());
        store
            .commit_inner(
                "shadow",
                None,
                &json!({"id":"one","role":"assistant","content":"committed"}),
                "2026-12-01T00:00:00Z",
                None,
                true,
                0,
                || {
                    std::thread::scope(|scope| {
                        let (ahead, entered) = mpsc::channel();
                        let (done, result) = mpsc::channel();
                        let directory = &directory;
                        scope.spawn(move || {
                            let cancel = Arc::new(AtomicBool::new(false));
                            let signal = Arc::clone(&cancel);
                            let _hook = ConversationStore::fixture_sample_hook(move |id, phase| {
                                if id == "shadow" && phase == "body_ahead" {
                                    signal.store(true, Ordering::Release);
                                    ahead.send(()).unwrap();
                                }
                            });
                            let records =
                                ConversationRecords::open_execution_read(directory, "shadow")
                                    .unwrap();
                            let read = records
                                .scan(Some(&cancel), |_, _, _| Ok(()))
                                .and_then(|count| records.indexed_count(count));
                            done.send(read).unwrap();
                        });
                        entered.recv_timeout(Duration::from_secs(5)).unwrap();
                        // The writer still holds the index lock, whose wait budget is 2 s.
                        assert_eq!(
                            result.recv_timeout(Duration::from_secs(1)).unwrap(),
                            Err(StoreError::Cancelled)
                        );
                    });
                    Ok(())
                },
            )
            .unwrap();
    }

    fn compare_classic_appends(n: u64) {
        let run = |oracle: bool| {
            let dir = tempfile::tempdir().unwrap();
            let store = ConversationStore::new(dir.path());
            let records = dir.path().join("conversations");
            fs::create_dir_all(&records).unwrap();
            fs::write(
                records.join("index.jsonl"),
                b"{\"id\":\"shadow\",\"messageCount\":0,\"contentRevision\":0}\n",
            )
            .unwrap();
            let at = "2026-12-01T00:00:00Z";
            let t = Instant::now();
            ROWS_SCANNED.set(0);
            let mut receipts = Vec::new();
            for i in 0..n {
                if oracle {
                    FORCE_SCAN.set(true);
                }
                let row =
                    json!({"id":format!("r{i}"),"role":"assistant","content":format!("text {i}")});
                let result = store.commit_classic_message("shadow", &row, at);
                FORCE_SCAN.set(false);
                receipts.push(result.unwrap());
            }
            let elapsed = t.elapsed();
            eprintln!("classic oracle={oracle} old_rows={}", ROWS_SCANNED.get());
            if oracle {
                assert_eq!(ROWS_SCANNED.get(), n * (n - 1) / 2);
            }
            let body = fs::read(records.join("shadow.jsonl")).unwrap();
            let index = fs::read(records.join("index.jsonl")).unwrap();
            assert_eq!(
                store
                    .commit_classic_message(
                        "shadow",
                        &json!({"id":"r0","role":"assistant","content":"changed"}),
                        at,
                    )
                    .unwrap_err(),
                StoreError::VersionChanged
            );
            assert!(
                store
                    .commit_classic_message(
                        "shadow",
                        &json!({"id":"r3","role":"assistant","content":"text 3"}),
                        at
                    )
                    .unwrap()
                    .1
            );
            assert_eq!(
                store
                    .commit_classic_message(
                        "shadow",
                        &json!({"id":"r3","role":"assistant","content":"changed"}),
                        at
                    )
                    .unwrap_err(),
                StoreError::VersionChanged
            );
            (receipts, body, index, elapsed)
        };
        let (receipts, body, index, full) = run(true);
        let (candidate, fast_body, fast_index, warm) = run(false);
        assert_eq!(candidate, receipts);
        assert_eq!(fast_body, body);
        assert_eq!(fast_index, index);
        eprintln!("classic N={n} full={full:?} consecutive={warm:?}");
    }
}

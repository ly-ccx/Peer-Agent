//! Durable project input queue (`project-runtime/<workspaceId>/input-queue.jsonl`
//! and `input-cursor.json`).
//!
//! Matches `packages/runtime-node/src/project-agent/input-queue.mjs` (ADR 85 §2):
//! - Any surface (`desktop`, `quick_chat`, `tui`, `remote`) can append idempotently.
//! - Only the lease-holding Host consumes pending inputs, appends `user_input`
//!   messages to the bot conversation (`id = "input-<inputId>"`), and advances cursor.
//! - Replay after message append but before cursor advance never duplicates a message.

use crate::matter::ConversationThreadTarget;
use crate::{ProjectError, atomic_write, is_valid_input_id, is_valid_workspace_id, now_iso};
use peer_store::{ConversationStore, DirectoryLock, SourceRevision};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    fs::{self, OpenOptions},
    io::{Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    sync::Mutex,
    time::Duration,
};

mod projection;

const MAX_QUEUE_BYTES: u64 = 256 * 1024 * 1024;
const MAX_TEXT_BYTES: usize = 200_000;
const LOCK_TIMEOUT: Duration = Duration::from_secs(5);

pub fn is_handoff_answer(answer: &str) -> bool {
    answer
        .trim()
        .strip_prefix("card:question:")
        .and_then(|rest| rest.split_once(':'))
        .is_some_and(|(session, question)| {
            !matches!(session, "reply" | "objective")
                && question
                    .split(':')
                    .any(|part| part.trim().starts_with("handoff"))
        })
}

pub fn input_message_id(input_id: &str) -> Result<String, ProjectError> {
    let trimmed = input_id.trim();
    if !is_valid_input_id(trimmed) {
        return Err(ProjectError::code("INVALID_INPUT_ID"));
    }
    Ok(format!("input-{trimmed}"))
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectInput {
    pub input_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runtime_override: Option<peer_protocol::runtime_harness::RuntimeBinding>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) locked_runtime: Option<peer_protocol::runtime_harness::LockedConversationRuntime>,
    pub workspace_id: String,
    #[serde(default, skip_serializing_if = "ConversationThreadTarget::is_main")]
    pub thread_target: ConversationThreadTarget,
    #[serde(default)]
    pub memory_proposal_epoch: Option<u64>,
    #[serde(default)]
    pub memory_source_origin: peer_protocol::memory::MemorySourceOrigin,
    pub surface: String,
    pub text: String,
    #[serde(default)]
    pub anchor_refs: Vec<String>,
    #[serde(default)]
    pub quote_refs: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub task_refs: Vec<String>,
    #[serde(default)]
    pub attachment_refs: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attachments: Option<Vec<Value>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resource_feedback: Option<Vec<Value>>,
    pub created_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory_source_admission: Option<crate::memory::policy::SourceAdmission>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub answer_to: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub history_ref: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub history_snapshot_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub history_confirmed: Option<bool>,
}

impl ProjectInput {
    pub(crate) fn conversation_text(&self) -> &str {
        if !has_user_content(&self.text, self.attachments.as_deref())
            && self
                .task_refs
                .iter()
                .chain(&self.attachment_refs)
                .any(|reference| !peer_protocol::javascript_trim(reference).is_empty())
        {
            // Earlier releases durably accepted reference-only input. Keep its
            // identity and structured refs in a canonical, deliverable record.
            "[References]"
        } else {
            &self.text
        }
    }

    pub(crate) fn conversation_message(
        &self,
        attachments: Option<&[Value]>,
    ) -> Result<Value, ProjectError> {
        let msg_id = input_message_id(&self.input_id)?;
        let mut msg = json!({
            "id": msg_id,
            "role": "user",
            "kind": "user_input",
            "inputId": self.input_id,
            "surface": self.surface,
            "memorySourceOrigin": self.memory_source_origin,
            "content": self.conversation_text(),
            "createdAt": self.created_at,
        });
        if let Some(locked) = &self.locked_runtime {
            msg["lockedRuntime"] = json!(locked);
        }
        if !self.anchor_refs.is_empty() {
            msg["anchorRefs"] = json!(self.anchor_refs);
        }
        if !self.quote_refs.is_empty() {
            msg["quoteRefs"] = json!(self.quote_refs);
        }
        if !self.task_refs.is_empty() {
            msg["taskRefs"] = json!(self.task_refs);
        }
        if !self.attachment_refs.is_empty() {
            msg["attachmentRefs"] = json!(self.attachment_refs);
        }
        if let Some(atts) = attachments
            && !atts.is_empty()
        {
            msg["attachments"] = json!(atts);
        }
        if let Some(ref answer_to) = self.answer_to {
            msg["answerTo"] = json!(answer_to);
        }
        if let Some(ref history_ref) = self.history_ref
            && !history_ref.is_null()
        {
            msg["historyRef"] = history_ref.clone();
        }
        if let Some(ref history_snapshot_id) = self.history_snapshot_id
            && !history_snapshot_id.is_empty()
        {
            msg["historySnapshotId"] = json!(history_snapshot_id);
        }
        if self.history_confirmed == Some(true) {
            msg["historyConfirmed"] = json!(true);
        }
        Ok(msg)
    }

    fn validate_for_delivery(&self) -> Result<(), ProjectError> {
        self.validate_record(self.attachments.as_deref())
    }

    fn validate_record(&self, attachments: Option<&[Value]>) -> Result<(), ProjectError> {
        if !has_user_content(self.conversation_text(), attachments) {
            return Err(ProjectError::code("EMPTY_INPUT"));
        }
        ConversationStore::validate_project_message(
            &self.conversation_message(attachments)?,
            &self.created_at,
        )
        .map_err(|error| match error {
            peer_store::StoreError::HistoryLimit => ProjectError::code("INPUT_TOO_LARGE"),
            _ => ProjectError::code("INVALID_QUEUED_INPUT"),
        })
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CursorState {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    input_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    consumed_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    executed_input_id: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    completed_input_ids: Vec<String>,
    /// Unread rows the user explicitly abandoned. Consume skips them.
    /// Completion and retry still may not skip an unread row by themselves.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    abandoned_input_ids: Vec<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    explicit_retries: BTreeMap<String, String>,
    /// Single-row permanent delivery rejections quarantined so they cannot block later inputs.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    quarantined_inputs: BTreeMap<String, String>,
}

fn cursor_skips(cursor: &CursorState, id: &str) -> bool {
    cursor.completed_input_ids.iter().any(|item| item == id)
        || cursor.abandoned_input_ids.iter().any(|item| item == id)
}

pub struct SubmitInputRequest<'a> {
    pub workspace_id: &'a str,
    pub input_id: &'a str,
    pub surface: &'a str,
    pub text: &'a str,
    pub anchor_refs: Vec<String>,
    pub quote_refs: Vec<String>,
    pub task_refs: Vec<String>,
    pub attachment_refs: Vec<String>,
    pub attachments: Vec<Value>,
    pub answer_to: Option<String>,
    pub history_ref: Option<String>,
    pub history_snapshot_id: Option<String>,
    pub history_confirmed: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InputDiagnosticSnapshot {
    pub depth: usize,
    pub execution_depth: usize,
    pub cursor: Option<String>,
    pub executed_cursor: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QueuedInputMeta {
    pub input_id: String,
    pub created_at: String,
    pub answer_to: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawInputMeta {
    input_id: String,
    workspace_id: String,
    surface: String,
    created_at: String,
    #[serde(default)]
    answer_to: Option<String>,
}

#[derive(Debug, Clone)]
pub struct ConsumeOutcome {
    pub consumed: Vec<ProjectInput>,
    pub pending_execution: Vec<ProjectInput>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PendingProbe {
    Empty,
    Pending { count: usize, unread: usize },
    Blocked { code: &'static str },
}

impl PendingProbe {
    pub fn count(self) -> Option<u32> {
        match self {
            Self::Empty => Some(0),
            Self::Pending { count, .. } => u32::try_from(count).ok(),
            Self::Blocked { .. } => None,
        }
    }
}

pub struct InputQueue {
    runtime_root: PathBuf,
    idle_sources: Mutex<HashMap<String, (SourceRevision, SourceRevision)>>,
}

fn has_user_content(text: &str, attachments: Option<&[Value]>) -> bool {
    !peer_protocol::javascript_trim(text).is_empty() || attachments.is_some_and(|a| !a.is_empty())
}

fn valid_surface(surface: &str) -> bool {
    matches!(surface, "desktop" | "quick_chat" | "tui" | "remote")
}

fn optional_history_token(value: Option<&str>) -> Option<String> {
    let trimmed = value?.trim();
    if trimmed.is_empty() || trimmed.encode_utf16().count() > 200 || trimmed.contains(['\r', '\n'])
    {
        return None;
    }
    Some(trimmed.to_owned())
}

fn open_queue_for_append(file: &Path) -> Result<(fs::File, u64), ProjectError> {
    let mut options = OpenOptions::new();
    options.read(true).create(true).append(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let handle = options
        .open(file)
        .map_err(|e| ProjectError::new("IO_ERROR", e.to_string()))?;
    let metadata = handle
        .metadata()
        .map_err(|_| ProjectError::code("IO_ERROR"))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        // Repair older queues before appending. Never chmod a link target.
        let named = fs::symlink_metadata(file).map_err(|_| ProjectError::code("IO_ERROR"))?;
        if !named.is_file()
            || metadata.nlink() != 1
            || (metadata.dev(), metadata.ino()) != (named.dev(), named.ino())
        {
            return Err(ProjectError::code("IO_ERROR"));
        }
        if metadata.mode() & 0o7777 != 0o600 {
            handle
                .set_permissions(fs::Permissions::from_mode(0o600))
                .map_err(|_| ProjectError::code("IO_ERROR"))?;
        }
    }
    Ok((handle, metadata.len()))
}

impl InputQueue {
    pub fn new(data_home: impl AsRef<Path>) -> Self {
        Self::from_runtime_root(data_home.as_ref().join("project-runtime"))
    }

    pub fn from_runtime_root(runtime_root: impl AsRef<Path>) -> Self {
        Self {
            runtime_root: runtime_root.as_ref().to_path_buf(),
            idle_sources: Mutex::default(),
        }
    }

    fn queue_file(&self, workspace_id: &str) -> Result<PathBuf, ProjectError> {
        if !is_valid_workspace_id(workspace_id) {
            return Err(ProjectError::code("INVALID_WORKSPACE"));
        }
        Ok(self
            .runtime_root
            .join(workspace_id)
            .join("input-queue.jsonl"))
    }

    fn cursor_file(&self, workspace_id: &str) -> Result<PathBuf, ProjectError> {
        if !is_valid_workspace_id(workspace_id) {
            return Err(ProjectError::code("INVALID_WORKSPACE"));
        }
        Ok(self
            .runtime_root
            .join(workspace_id)
            .join("input-cursor.json"))
    }

    fn with_lock<T>(
        &self,
        workspace_id: &str,
        f: impl FnOnce(&DirectoryLock) -> Result<T, ProjectError>,
    ) -> Result<T, ProjectError> {
        let qfile = self.queue_file(workspace_id)?;
        if let Some(parent) = qfile.parent() {
            fs::create_dir_all(parent).map_err(|e| ProjectError::new("IO_ERROR", e.to_string()))?;
        }
        let lock = DirectoryLock::acquire_recoverable(&qfile, LOCK_TIMEOUT, None)?;
        f(&lock)
    }

    fn read_inputs_unlocked(&self, workspace_id: &str) -> Result<Vec<ProjectInput>, ProjectError> {
        self.scan_inputs(workspace_id, None).map(|(rows, _)| rows)
    }

    fn scan_inputs(
        &self,
        workspace_id: &str,
        delivered: Option<&str>,
    ) -> Result<(Vec<ProjectInput>, bool), ProjectError> {
        let file = self.queue_file(workspace_id)?;
        let meta = match fs::metadata(&file) {
            Ok(m) => m,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok((Vec::new(), false)),
            Err(e) => return Err(ProjectError::new("IO_ERROR", e.to_string())),
        };
        if !meta.is_file() || meta.len() > MAX_QUEUE_BYTES {
            return Err(ProjectError::code("INPUT_QUEUE_LIMIT"));
        }
        let raw = fs::read(&file).map_err(|e| ProjectError::new("IO_ERROR", e.to_string()))?;
        let mut out = Vec::new();
        let mut seen = HashSet::new();
        let mut damaged_suffix = false;
        for line in raw.split(|byte| *byte == b'\n') {
            if line.iter().all(u8::is_ascii_whitespace) {
                continue;
            }
            let Ok(row) = serde_json::from_slice::<ProjectInput>(line) else {
                damaged_suffix = true;
                continue;
            };
            if row.workspace_id != workspace_id
                || !is_valid_input_id(&row.input_id)
                || !valid_surface(&row.surface)
            {
                damaged_suffix = true;
                continue;
            }
            if seen.insert(row.input_id.clone()) {
                if delivered == Some(&row.input_id) {
                    damaged_suffix = false;
                }
                out.push(row);
            }
        }
        Ok((out, damaged_suffix))
    }

    fn read_cursor_state(&self, workspace_id: &str) -> Result<CursorState, ProjectError> {
        let file = self.cursor_file(workspace_id)?;
        let raw = match fs::read_to_string(&file) {
            Ok(s) => s,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(CursorState::default()),
            Err(e) => return Err(ProjectError::new("IO_ERROR", e.to_string())),
        };
        serde_json::from_str(&raw).map_err(|_| ProjectError::code("CORRUPT_INPUT_CURSOR"))
    }

    fn write_cursor_state(
        &self,
        workspace_id: &str,
        state: &CursorState,
    ) -> Result<(), ProjectError> {
        let file = self.cursor_file(workspace_id)?;
        let mut body = serde_json::to_string(state)
            .map_err(|e| ProjectError::new("SERIALIZE_ERROR", e.to_string()))?;
        body.push('\n');
        atomic_write(&file, body.as_bytes())
    }

    /// Append a user input idempotently. Re-submitting an existing `inputId` returns
    /// the original stored row without writing a duplicate.
    pub fn submit_input(
        &self,
        request: &SubmitInputRequest<'_>,
    ) -> Result<ProjectInput, ProjectError> {
        self.submit_input_target(request, ConversationThreadTarget::MainChat)
    }

    pub(crate) fn submit_input_target(
        &self,
        request: &SubmitInputRequest<'_>,
        target: ConversationThreadTarget,
    ) -> Result<ProjectInput, ProjectError> {
        self.submit_with_runtime(request, target, None)
    }

    pub(crate) fn submit_with_runtime(
        &self,
        request: &SubmitInputRequest<'_>,
        target: ConversationThreadTarget,
        runtime_override: Option<&peer_protocol::runtime_harness::RuntimeBinding>,
    ) -> Result<ProjectInput, ProjectError> {
        self.submit_guarded(request, target, runtime_override, |_, _| Ok(None))
    }

    pub(crate) fn prepare_input(
        &self,
        request: &SubmitInputRequest<'_>,
        target: ConversationThreadTarget,
        runtime_override: Option<&peer_protocol::runtime_harness::RuntimeBinding>,
    ) -> Result<(ProjectInput, Option<crate::attachments::StagedUploads>), ProjectError> {
        let ws = request.workspace_id.trim();
        let input_id = request.input_id.trim();
        if request.answer_to.as_deref().is_some_and(is_handoff_answer) {
            return Err(ProjectError::code("HANDOFF_ACTION_REQUIRED"));
        }
        if !is_valid_workspace_id(ws) {
            return Err(ProjectError::code("INVALID_WORKSPACE"));
        }
        if !is_valid_input_id(input_id) {
            return Err(ProjectError::code("INVALID_INPUT_ID"));
        }
        if !valid_surface(request.surface) {
            return Err(ProjectError::code("INVALID_SURFACE"));
        }
        let text = request.text.trim();
        if let Some(binding) = runtime_override {
            binding.validate().map_err(ProjectError::code)?;
        }
        if text.len() > MAX_TEXT_BYTES {
            return Err(ProjectError::code("INPUT_TOO_LARGE"));
        }
        let mut staged = (!request.attachments.is_empty())
            .then(|| {
                crate::attachments::StagedUploads::prepare(
                    &self.runtime_root.join(ws),
                    &request.attachments,
                )
            })
            .transpose()?;
        let history_ref = optional_history_token(request.history_ref.as_deref()).map(Value::String);
        let history_snapshot_id = optional_history_token(request.history_snapshot_id.as_deref());
        let history_confirmed = (request.history_confirmed == Some(true)).then_some(true);
        use crate::memory::policy::{PolicyGate, SourceAdmission};
        let source_gate = self
            .runtime_root
            .parent()
            .and_then(|root| PolicyGate::open(root, ws).ok());
        let source_admission = source_gate
            .as_ref()
            .map_or(SourceAdmission::Blocked, |(_, policy)| {
                SourceAdmission::from_policy(policy)
            });
        let row = ProjectInput {
            locked_runtime: None,
            runtime_override: runtime_override.cloned(),
            input_id: input_id.to_owned(),
            workspace_id: ws.to_owned(),
            memory_proposal_epoch: source_gate
                .as_ref()
                .and_then(|(_, p)| crate::memory::proposal::available(p).then_some(p.policy_epoch)),
            memory_source_origin: if target.is_direct() {
                peer_protocol::memory::MemorySourceOrigin::DirectUserChat
            } else {
                peer_protocol::memory::MemorySourceOrigin::MatterDelivery
            },
            thread_target: target,
            surface: request.surface.to_owned(),
            text: request.text.to_owned(),
            anchor_refs: request.anchor_refs.clone(),
            quote_refs: request.quote_refs.clone(),
            task_refs: request.task_refs.clone(),
            attachment_refs: request.attachment_refs.clone(),
            attachments: staged
                .as_mut()
                .map(|uploads| std::mem::take(&mut uploads.inline)),
            resource_feedback: None,
            created_at: now_iso(),
            memory_source_admission: Some(source_admission),
            answer_to: request.answer_to.clone(),
            history_ref,
            history_snapshot_id,
            history_confirmed,
        };
        // The history budget covers blob references. Admission additionally
        // checks image content and per-engine limits before the first write.
        row.validate_record(staged.as_ref().map(|uploads| uploads.records.as_slice()))?;
        Ok((row, staged))
    }
    pub(crate) fn submit_guarded(
        &self,
        request: &SubmitInputRequest<'_>,
        target: ConversationThreadTarget,
        runtime_override: Option<&peer_protocol::runtime_harness::RuntimeBinding>,
        admit: impl FnOnce(
            &ProjectInput,
            &[ProjectInput],
        ) -> Result<
            Option<(
                peer_protocol::runtime_harness::LockedConversationRuntime,
                peer_protocol::runtime_harness::RuntimeBinding,
            )>,
            ProjectError,
        >,
    ) -> Result<ProjectInput, ProjectError> {
        if request.answer_to.as_deref().is_some_and(is_handoff_answer) {
            return Err(ProjectError::code("HANDOFF_ACTION_REQUIRED"));
        }
        let ws = request.workspace_id.trim();
        let input_id = request.input_id.trim();
        if !is_valid_workspace_id(ws) {
            return Err(ProjectError::code("INVALID_WORKSPACE"));
        }
        if !is_valid_input_id(input_id) {
            return Err(ProjectError::code("INVALID_INPUT_ID"));
        }
        if !valid_surface(request.surface) {
            return Err(ProjectError::code("INVALID_SURFACE"));
        }
        self.with_lock(ws, |lock| {
            let existing = self.read_inputs_unlocked(ws)?;
            if let Some(found) = existing.iter().find(|r| r.input_id == input_id) {
                if found.thread_target != target {
                    return Err(ProjectError::code("INPUT_THREAD_CONFLICT"));
                }
                if let Some(requested) = runtime_override {
                    if let Some(locked) = &found.locked_runtime {
                        if !crate::runtime_binding::same_runtime_target(locked, requested)
                            || found.runtime_override.as_ref().is_some_and(|stored| {
                                stored.model != requested.model || stored.effort != requested.effort
                            })
                        {
                            return Err(ProjectError::code("input_runtime_conflict"));
                        }
                    } else if found.runtime_override.as_ref() != Some(requested) {
                        return Err(ProjectError::code("input_runtime_conflict"));
                    }
                }
                return Ok(found.clone());
            }
            let (mut row, staged) = self.prepare_input(request, target, runtime_override)?;
            if let Some((locked, binding)) = admit(&row, &existing)? {
                row.locked_runtime = Some(locked);
                row.runtime_override = Some(binding);
            }
            if let Some(uploads) = staged {
                lock.check_owned()?;
                row.attachments = Some(uploads.persist()?);
            }
            let file = self.queue_file(ws)?;
            let mut line = serde_json::to_string(&row)
                .map_err(|e| ProjectError::new("SERIALIZE_ERROR", e.to_string()))?;
            line.push('\n');
            lock.check_owned()?;
            let (mut handle, bytes) = open_queue_for_append(&file)?;
            if bytes.saturating_add(line.len() as u64) > MAX_QUEUE_BYTES {
                return Err(ProjectError::code("INPUT_QUEUE_LIMIT"));
            }
            if bytes > 0 {
                let mut last = [0];
                handle
                    .seek(SeekFrom::End(-1))
                    .and_then(|_| handle.read_exact(&mut last))
                    .map_err(|_| ProjectError::code("IO_ERROR"))?;
                if last[0] != b'\n' {
                    return Err(ProjectError::code("CORRUPT_INPUT_QUEUE"));
                }
            }
            handle
                .write_all(line.as_bytes())
                .map_err(|e| ProjectError::new("IO_ERROR", e.to_string()))?;
            handle
                .sync_all()
                .map_err(|e| ProjectError::new("IO_ERROR", e.to_string()))?;
            Ok(row)
        })
    }

    pub fn list(&self, workspace_id: &str) -> Result<Vec<ProjectInput>, ProjectError> {
        let ws = workspace_id.trim();
        if !is_valid_workspace_id(ws) {
            return Err(ProjectError::code("INVALID_WORKSPACE"));
        }
        self.read_inputs_unlocked(ws)
    }

    /// Lightweight read-only view of durably queued inputs that have not yet been
    /// consumed into the canonical conversation log (past `input-cursor.json`).
    /// Skips deserializing heavy payload fields such as text and image attachments.
    pub fn list_unconsumed_meta(
        &self,
        workspace_id: &str,
    ) -> Result<Vec<QueuedInputMeta>, ProjectError> {
        let ws = workspace_id.trim();
        if !is_valid_workspace_id(ws) {
            return Err(ProjectError::code("INVALID_WORKSPACE"));
        }
        let file = self.queue_file(ws)?;
        let meta = match fs::metadata(&file) {
            Ok(m) => m,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => return Err(ProjectError::new("IO_ERROR", e.to_string())),
        };
        if !meta.is_file() || meta.len() > MAX_QUEUE_BYTES {
            return Err(ProjectError::code("INPUT_QUEUE_LIMIT"));
        }
        let cursor = self.read_cursor_state(ws)?;
        let raw =
            fs::read_to_string(&file).map_err(|e| ProjectError::new("IO_ERROR", e.to_string()))?;
        let mut rows = Vec::new();
        let mut seen = HashSet::new();
        for line in raw.lines() {
            if line.trim().is_empty() {
                continue;
            }
            let Ok(row) = serde_json::from_str::<RawInputMeta>(line) else {
                continue;
            };
            if row.workspace_id != ws
                || !is_valid_input_id(&row.input_id)
                || !valid_surface(&row.surface)
            {
                continue;
            }
            if seen.insert(row.input_id.clone()) {
                rows.push(QueuedInputMeta {
                    input_id: row.input_id,
                    created_at: row.created_at,
                    answer_to: row.answer_to,
                });
            }
        }
        let start = match cursor.input_id.as_deref() {
            Some(last_id) => rows
                .iter()
                .position(|row| row.input_id == last_id)
                .map(|idx| idx + 1)
                .unwrap_or(0),
            None => 0,
        };
        Ok(rows.into_iter().skip(start).collect())
    }

    /// Runtime validation ignores malformed historical rows covered by delivery.
    /// Damage in the unread suffix and invalid cursor identities remain explicit.
    fn delivery_snapshot(
        &self,
        workspace_id: &str,
    ) -> Result<(Vec<ProjectInput>, CursorState, usize, usize), ProjectError> {
        let (inputs, cursor, delivered, executed) = self.consume_snapshot(workspace_id)?;
        if inputs[delivered..]
            .iter()
            .any(|item| item.validate_for_delivery().is_err())
        {
            return Err(ProjectError::code("INVALID_QUEUED_INPUT"));
        }
        Ok((inputs, cursor, delivered, executed))
    }

    /// Snapshot used by `consume_with_route`: preserves strict cursor/file integrity
    /// while validating unread rows individually so a single malformed row can be
    /// quarantined without head-of-line blocking later valid messages.
    fn consume_snapshot(
        &self,
        workspace_id: &str,
    ) -> Result<(Vec<ProjectInput>, CursorState, usize, usize), ProjectError> {
        let cursor = self.read_checked_cursor(workspace_id)?;
        let (inputs, damaged_suffix) =
            self.scan_inputs(workspace_id, cursor.input_id.as_deref())?;
        let (delivered, executed) = Self::cursor_offsets(&inputs, &cursor)?;
        if damaged_suffix {
            return Err(ProjectError::code("CORRUPT_INPUT_QUEUE"));
        }
        Ok((inputs, cursor, delivered, executed))
    }

    pub fn quarantined_reason(&self, workspace_id: &str, input_id: &str) -> Option<String> {
        self.read_checked_cursor(workspace_id)
            .ok()?
            .quarantined_inputs
            .get(input_id)
            .cloned()
    }

    fn cursor_offsets(
        inputs: &[ProjectInput],
        cursor: &CursorState,
    ) -> Result<(usize, usize), ProjectError> {
        let offset = |id: Option<&str>| match id {
            None => Ok(0),
            Some(id) => inputs
                .iter()
                .position(|item| item.input_id == id)
                .map(|index| index + 1)
                .ok_or_else(|| ProjectError::code("CORRUPT_INPUT_CURSOR")),
        };
        let delivered = offset(cursor.input_id.as_deref())?;
        let executed = offset(cursor.executed_input_id.as_deref())?;
        if executed > delivered {
            return Err(ProjectError::code("CORRUPT_INPUT_CURSOR"));
        }
        // Legacy queues may omit old, independently settled identities.
        // A completion or retry may never authorize skipping a known unread row.
        // An explicit handoff abandon is the only unread hole, and consume honors it.
        if inputs[delivered..].iter().any(|row| {
            cursor.completed_input_ids.contains(&row.input_id)
                || cursor.explicit_retries.contains_key(&row.input_id)
        }) {
            return Err(ProjectError::code("CORRUPT_INPUT_CURSOR"));
        }
        Ok((delivered, executed))
    }

    fn probe_sources(&self, workspace_id: &str) -> Option<(SourceRevision, SourceRevision)> {
        // A remembered empty result is a scheduling hint only. Delivery and
        // mutation still check the live queue under their existing ownership rules.
        let queue = self.queue_file(workspace_id).ok()?;
        let cursor = self.cursor_file(workspace_id).ok()?;
        Some((
            SourceRevision::read(&queue).ok()?,
            SourceRevision::read(&cursor).ok()?,
        ))
    }

    fn is_known_empty(
        &self,
        workspace_id: &str,
        sources: Option<&(SourceRevision, SourceRevision)>,
    ) -> bool {
        sources.is_some_and(|sources| {
            self.idle_sources
                .lock()
                .is_ok_and(|cache| cache.get(workspace_id) == Some(sources))
        })
    }

    fn remember_empty(
        &self,
        workspace_id: &str,
        sources: Option<(SourceRevision, SourceRevision)>,
    ) {
        if let Some(sources) = sources
            && self.probe_sources(workspace_id).as_ref() == Some(&sources)
            && let Ok(mut cache) = self.idle_sources.lock()
        {
            if cache.len() >= 1024 {
                cache.clear();
            }
            cache.insert(workspace_id.to_owned(), sources);
        }
    }

    pub fn pending_probe(&self, workspace_id: &str) -> PendingProbe {
        let sources = self.probe_sources(workspace_id);
        if self.is_known_empty(workspace_id, sources.as_ref()) {
            return PendingProbe::Empty;
        }
        // A parseable unread row with invalid input is work for the consumer:
        // it records a quarantine receipt and continues through the queue.
        match self.consume_snapshot(workspace_id) {
            Ok((inputs, cursor, delivered, executed)) => {
                let unread = inputs[delivered..]
                    .iter()
                    .filter(|item| !cursor_skips(&cursor, &item.input_id))
                    .count();
                let count = unread
                    + inputs[executed..delivered]
                        .iter()
                        .filter(|item| !cursor_skips(&cursor, &item.input_id))
                        .count();
                if count == 0 {
                    self.remember_empty(workspace_id, sources);
                    PendingProbe::Empty
                } else {
                    PendingProbe::Pending { count, unread }
                }
            }
            Err(err) => PendingProbe::Blocked { code: err.code },
        }
    }

    pub fn has_pending(&self, workspace_id: &str) -> bool {
        self.pending_probe(workspace_id) != PendingProbe::Empty
    }

    pub(crate) fn has_runnable(
        &self,
        workspace_id: &str,
        mut can_execute: impl FnMut(&ProjectInput) -> bool,
    ) -> Result<bool, ProjectError> {
        let sources = self.probe_sources(workspace_id);
        if self.is_known_empty(workspace_id, sources.as_ref()) {
            return Ok(false);
        }
        let (inputs, cursor, delivered, executed) = self.consume_snapshot(workspace_id)?;
        if inputs[delivered..]
            .iter()
            .any(|item| !cursor_skips(&cursor, &item.input_id))
        {
            return Ok(true);
        }
        let mut any_pending = false;
        for input in &inputs[executed..delivered] {
            if !cursor_skips(&cursor, &input.input_id) {
                any_pending = true;
                if can_execute(input) {
                    return Ok(true);
                }
            }
        }
        if !any_pending {
            self.remember_empty(workspace_id, sources);
        }
        Ok(false)
    }

    pub(crate) fn has_pending_for_conversation(
        &self,
        workspace_id: &str,
        main_conversation: &str,
        target_conversation: &str,
    ) -> bool {
        let sources = self.probe_sources(workspace_id);
        if self.is_known_empty(workspace_id, sources.as_ref()) {
            return false;
        }
        let Ok((inputs, cursor, _delivered, executed)) = self.consume_snapshot(workspace_id) else {
            return false;
        };
        inputs[executed..].iter().any(|input| {
            !cursor_skips(&cursor, &input.input_id)
                && input.thread_target.conversation(main_conversation) == target_conversation
        })
    }

    /// Keep input submission and delivery on one side of a context boundary.
    pub(crate) fn with_idle_main<T>(
        &self,
        workspace_id: &str,
        run: impl FnOnce() -> Result<T, ProjectError>,
    ) -> Result<T, ProjectError> {
        self.with_lock(workspace_id, |lock| {
            let (inputs, cursor, _, executed) = self.delivery_snapshot(workspace_id)?;
            if inputs[executed..].iter().any(|input| {
                input.thread_target.is_main() && !cursor_skips(&cursor, &input.input_id)
            }) {
                return Err(ProjectError::code("BOT_TURN_IN_FLIGHT"));
            }
            lock.check_owned()?;
            run()
        })
    }

    pub(crate) fn with_thread_snapshot<T>(
        &self,
        workspace: &str,
        _target: &ConversationThreadTarget,
        read: impl FnOnce(&mut ThreadQueueAccess<'_>) -> Result<T, ProjectError>,
    ) -> Result<T, ProjectError> {
        self.with_lock(workspace, |lock| {
            let mut access = self.queue_access(workspace, lock)?;
            lock.check_owned()?;
            read(&mut access)
        })
    }

    fn queue_access<'a>(
        &'a self,
        workspace: &'a str,
        lock: &'a DirectoryLock,
    ) -> Result<ThreadQueueAccess<'a>, ProjectError> {
        let (inputs, cursor, delivered, executed) = self.delivery_snapshot(workspace)?;
        Ok(ThreadQueueAccess {
            queue: self,
            workspace,
            lock,
            inputs,
            delivered,
            executed,
            completed_input_ids: cursor.completed_input_ids,
            abandoned_input_ids: cursor.abandoned_input_ids,
        })
    }

    pub(crate) fn pending_execution(
        &self,
        workspace_id: &str,
    ) -> Result<Vec<ProjectInput>, ProjectError> {
        let (inputs, cursor, delivered, executed) = self.delivery_snapshot(workspace_id)?;
        Ok(inputs
            .into_iter()
            .take(delivered)
            .skip(executed)
            .filter(|input| {
                !input.answer_to.as_deref().is_some_and(is_handoff_answer)
                    && !cursor_skips(&cursor, &input.input_id)
            })
            .collect())
    }

    pub fn read_cursor(&self, workspace_id: &str) -> Result<Option<String>, ProjectError> {
        let state = self.read_cursor_state(workspace_id)?;
        Ok(state.input_id.filter(|s| !s.trim().is_empty()))
    }

    /// Host-only consumption: moves unread inputs past cursor into the bot's canonical
    /// conversation (`id = "input-<inputId>"`), advances `input-cursor.json`, and
    /// returns both newly consumed inputs and all delivered-but-unexecuted inputs.
    pub fn consume(
        &self,
        workspace_id: &str,
        conversation_id: &str,
        conversations: &ConversationStore,
        holds_lease: bool,
    ) -> Result<ConsumeOutcome, ProjectError> {
        self.consume_with_route(workspace_id, conversations, holds_lease, |input| {
            if input.thread_target.is_main() {
                Ok(conversation_id.to_owned())
            } else {
                Err(ProjectError::code("INPUT_THREAD_REQUIRED"))
            }
        })
    }

    pub(crate) fn consume_with_route(
        &self,
        workspace_id: &str,
        conversations: &ConversationStore,
        holds_lease: bool,
        route: impl Fn(&ProjectInput) -> Result<String, ProjectError>,
    ) -> Result<ConsumeOutcome, ProjectError> {
        if !holds_lease {
            return Err(ProjectError::code("LEASE_REQUIRED"));
        }
        let ws = workspace_id.trim();
        if !is_valid_workspace_id(ws) {
            return Err(ProjectError::code("INVALID_WORKSPACE"));
        }
        // An already-delivered queue requires no cursor write. A legacy ownerless
        // input lock must not block unrelated durable wakes on this read path.
        if let Ok((inputs, cursor, delivered, executed)) = self.delivery_snapshot(ws)
            && executed == delivered
            && delivered == inputs.len()
            && cursor.completed_input_ids.is_empty()
            && cursor.abandoned_input_ids.is_empty()
            && cursor.explicit_retries.is_empty()
        {
            return Ok(ConsumeOutcome {
                consumed: Vec::new(),
                pending_execution: Vec::new(),
            });
        }
        self.with_lock(ws, |lock| {
            let (inputs, mut cursor, start, _) = self.consume_snapshot(ws)?;
            let mut consumed = Vec::new();
            for item in &inputs[start..] {
                if cursor
                    .abandoned_input_ids
                    .iter()
                    .any(|id| id == &item.input_id)
                {
                    cursor.input_id = Some(item.input_id.clone());
                    cursor.consumed_at = Some(now_iso());
                    cursor.abandoned_input_ids.retain(|id| id != &item.input_id);
                    if !cursor
                        .completed_input_ids
                        .iter()
                        .any(|id| id == &item.input_id)
                    {
                        cursor.completed_input_ids.push(item.input_id.clone());
                    }
                    lock.check_owned()?;
                    self.write_cursor_state(ws, &cursor)?;
                    continue;
                }
                let quarantine = |cursor: &mut CursorState, reason: &str| -> Result<(), ProjectError> {
                    peer_runtime::diagnostics::stderr_line(format_args!(
                        "quarantining undeliverable queued input workspace={ws} input_id={} reason={reason}",
                        item.input_id
                    ));
                    cursor.input_id = Some(item.input_id.clone());
                    cursor.consumed_at = Some(now_iso());
                    cursor.abandoned_input_ids.retain(|id| id != &item.input_id);
                    if !cursor
                        .completed_input_ids
                        .iter()
                        .any(|id| id == &item.input_id)
                    {
                        cursor.completed_input_ids.push(item.input_id.clone());
                    }
                    if cursor.quarantined_inputs.len() >= 200
                        && let Some(oldest) = cursor.quarantined_inputs.keys().next().cloned()
                    {
                        cursor.quarantined_inputs.remove(&oldest);
                    }
                    cursor
                        .quarantined_inputs
                        .insert(item.input_id.clone(), reason.to_owned());
                    lock.check_owned()?;
                    self.write_cursor_state(ws, cursor)
                };
                if item.answer_to.as_deref().is_some_and(is_handoff_answer) {
                    quarantine(&mut cursor, "HANDOFF_ACTION_REQUIRED")?;
                    continue;
                }
                if let Err(err) = item.validate_for_delivery() {
                    quarantine(&mut cursor, err.code)?;
                    continue;
                }
                let conversation = match route(item) {
                    Ok(conv) => conv,
                    Err(err)
                        if matches!(
                            err.code,
                            "NOT_FOUND"
                                | "MATTER_NOT_FOUND"
                                | "MATTER_CLOSED"
                                | "MATTER_ARCHIVED"
                                | "CONVERSATION_REQUIRED"
                                | "INPUT_THREAD_REQUIRED"
                                | "INVALID_INPUT"
                                | "INVALID_QUEUED_INPUT"
                        ) =>
                    {
                        quarantine(&mut cursor, err.code)?;
                        continue;
                    }
                    Err(err) => return Err(err),
                };
                let mut msg = match item.conversation_message(item.attachments.as_deref()) {
                    Ok(msg) => msg,
                    Err(err) => {
                        quarantine(&mut cursor, err.code)?;
                        continue;
                    }
                };
                if let Some(rows) = item
                    .resource_feedback
                    .as_deref()
                    .filter(|rows| !rows.is_empty())
                {
                    if item.workspace_id != ws
                        || !item.thread_target.is_main()
                        || peer_protocol::design_selection::reviewed_summary(
                            rows,
                            ws,
                            &conversation,
                        )
                        .is_none()
                    {
                        quarantine(&mut cursor, "history_resource_feedback_unsupported")?;
                        continue;
                    }
                    msg["resourceFeedback"] = json!(rows);
                    msg["feedbackOwner"] = json!(ws);
                    msg["feedbackConversation"] = json!(conversation);
                }
                lock.check_owned()?;
                conversations
                    .append_message_idempotent(&conversation, &msg, &item.created_at, None)
                    .map_err(|error| match error.code() {
                        "BACKGROUND_HISTORY_CORRUPT"
                        | "BACKGROUND_HISTORY_LIMIT"
                        | "BACKGROUND_VERSION_CHANGED" => ProjectError::from(error),
                        _ => ProjectError::code("INPUT_COMMIT_FAILED"),
                    })?;
                cursor.input_id = Some(item.input_id.clone());
                cursor.consumed_at = Some(now_iso());
                lock.check_owned()?;
                self.write_cursor_state(ws, &cursor)?;
                consumed.push(item.clone());
            }
            lock.check_owned()?;
            let pending_execution =
                self.compute_pending_execution(ws, &inputs, &mut cursor, &[], &[])?;
            Ok(ConsumeOutcome {
                consumed,
                pending_execution,
            })
        })
    }

    /// Mark inputs as executed/replied so they are not re-dispatched after restart.
    pub fn mark_executed(
        &self,
        workspace_id: &str,
        completed_input_ids: &[String],
        replied_message_ids: &[String],
        holds_lease: bool,
    ) -> Result<Vec<ProjectInput>, ProjectError> {
        if !holds_lease {
            return Err(ProjectError::code("LEASE_REQUIRED"));
        }
        let ws = workspace_id.trim();
        self.with_lock(ws, |lock| {
            let inputs = self.read_inputs_unlocked(ws)?;
            let mut cursor = self.read_checked_cursor(ws)?;
            Self::cursor_offsets(&inputs, &cursor)?;
            lock.check_owned()?;
            self.compute_pending_execution(
                ws,
                &inputs,
                &mut cursor,
                completed_input_ids,
                replied_message_ids,
            )
        })
    }

    fn compute_pending_execution(
        &self,
        ws: &str,
        inputs: &[ProjectInput],
        cursor: &mut CursorState,
        completed: &[String],
        replied_message_ids: &[String],
    ) -> Result<Vec<ProjectInput>, ProjectError> {
        let Some(delivered_id) = cursor.input_id.as_deref() else {
            return Ok(Vec::new());
        };
        let Some(delivered_idx) = inputs.iter().position(|r| r.input_id == delivered_id) else {
            return Ok(Vec::new());
        };
        let mut through: Option<usize> = cursor
            .executed_input_id
            .as_deref()
            .and_then(|id| inputs.iter().position(|r| r.input_id == id));
        let mut acked: HashSet<String> = cursor.completed_input_ids.iter().cloned().collect();
        let replies: HashSet<&str> = replied_message_ids.iter().map(String::as_str).collect();
        for item in &inputs[..=delivered_idx] {
            let msg_id = format!("input-{}", item.input_id);
            if item.answer_to.as_deref().is_some_and(is_handoff_answer)
                || completed.contains(&item.input_id)
                || replies.contains(msg_id.as_str())
            {
                acked.insert(item.input_id.clone());
            }
        }
        loop {
            let next_idx = match through {
                None => 0,
                Some(idx) => idx + 1,
            };
            if next_idx > delivered_idx {
                break;
            }
            if acked.remove(&inputs[next_idx].input_id) {
                through = Some(next_idx);
            } else {
                break;
            }
        }
        let start = through.map(|i| i + 1).unwrap_or(0);
        let pending: Vec<ProjectInput> = inputs[start..=delivered_idx]
            .iter()
            .filter(|item| !acked.contains(&item.input_id))
            .cloned()
            .collect();
        let next_executed = through.map(|idx| inputs[idx].input_id.clone());
        let mut next_completed: Vec<String> = acked.into_iter().collect();
        next_completed.sort();
        let retries_before = cursor.explicit_retries.len();
        cursor
            .explicit_retries
            .retain(|id, _| pending.iter().any(|row| row.input_id == *id));
        if cursor.executed_input_id != next_executed
            || cursor.completed_input_ids != next_completed
            || retries_before != cursor.explicit_retries.len()
        {
            cursor.executed_input_id = next_executed;
            cursor.completed_input_ids = next_completed;
            self.write_cursor_state(ws, cursor)?;
        }
        Ok(pending)
    }

    /// Requeue a previously stopped/executed input so the next `consume` dispatches it again.
    pub fn requeue_executed(
        &self,
        workspace_id: &str,
        input_id: &str,
        holds_lease: bool,
    ) -> Result<bool, ProjectError> {
        self.requeue_for_retry(workspace_id, input_id, holds_lease, None)
    }

    pub(crate) fn explicit_retry_turn(
        &self,
        workspace_id: &str,
        input_id: &str,
    ) -> Result<Option<String>, ProjectError> {
        Ok(self
            .read_cursor_state(workspace_id)?
            .explicit_retries
            .remove(input_id))
    }

    pub(crate) fn requeue_for_retry(
        &self,
        workspace_id: &str,
        input_id: &str,
        holds_lease: bool,
        turn_id: Option<&str>,
    ) -> Result<bool, ProjectError> {
        if !holds_lease {
            return Err(ProjectError::code("LEASE_REQUIRED"));
        }
        let ws = workspace_id.trim();
        if !is_valid_workspace_id(ws) {
            return Err(ProjectError::code("INVALID_WORKSPACE"));
        }
        let target_id = input_id.trim();
        if target_id.is_empty() {
            return Ok(false);
        }
        self.with_lock(ws, |lock| {
            let inputs = self.read_inputs_unlocked(ws)?;
            let mut cursor = self.read_checked_cursor(ws)?;
            Self::cursor_offsets(&inputs, &cursor)?;
            if turn_id.is_some() && cursor.explicit_retries.contains_key(target_id) {
                return Ok(false);
            }
            let Some(delivered_idx) = cursor
                .input_id
                .as_deref()
                .and_then(|id| inputs.iter().position(|r| r.input_id == id))
            else {
                return Ok(false);
            };
            let Some(idx) = inputs
                .iter()
                .take(delivered_idx + 1)
                .position(|r| r.input_id == target_id)
            else {
                return Ok(false);
            };
            let through = cursor
                .executed_input_id
                .as_deref()
                .and_then(|id| inputs.iter().position(|r| r.input_id == id));
            let mut acked: HashSet<String> = cursor.completed_input_ids.iter().cloned().collect();
            if let Some(t) = through
                && t >= idx
            {
                for row in &inputs[(idx + 1)..=t] {
                    acked.insert(row.input_id.clone());
                }
                cursor.executed_input_id = if idx > 0 {
                    Some(inputs[idx - 1].input_id.clone())
                } else {
                    None
                };
            }
            acked.remove(target_id);
            if let Some(turn_id) = turn_id {
                cursor.explicit_retries.insert(
                    target_id.to_owned(),
                    format!("{turn_id}~{}", uuid::Uuid::new_v4()),
                );
            } else {
                cursor.explicit_retries.remove(target_id);
            }
            let mut next_completed: Vec<String> = acked.into_iter().collect();
            next_completed.sort();
            cursor.completed_input_ids = next_completed;
            lock.check_owned()?;
            self.write_cursor_state(ws, &cursor)?;
            Ok(true)
        })
    }

    fn read_inputs_strict(&self, workspace_id: &str) -> Result<Vec<ProjectInput>, ProjectError> {
        match self.scan_inputs(workspace_id, None) {
            Ok((rows, false)) => Ok(rows),
            _ => Err(ProjectError::code("CORRUPT_INPUT_QUEUE")),
        }
    }

    fn read_checked_cursor(&self, workspace_id: &str) -> Result<CursorState, ProjectError> {
        let file = self.cursor_file(workspace_id)?;
        let raw = match fs::read_to_string(&file) {
            Ok(s) => s,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(CursorState::default()),
            Err(_) => return Err(ProjectError::code("CORRUPT_INPUT_CURSOR")),
        };
        let val: Value =
            serde_json::from_str(&raw).map_err(|_| ProjectError::code("CORRUPT_INPUT_CURSOR"))?;
        let Some(obj) = val.as_object() else {
            return Err(ProjectError::code("CORRUPT_INPUT_CURSOR"));
        };
        for key in ["inputId", "executedInputId"] {
            if let Some(v) = obj.get(key) {
                let Some(s) = v.as_str() else {
                    return Err(ProjectError::code("CORRUPT_INPUT_CURSOR"));
                };
                if !is_valid_input_id(s) {
                    return Err(ProjectError::code("CORRUPT_INPUT_CURSOR"));
                }
            }
        }
        for key in ["completedInputIds", "abandonedInputIds"] {
            if let Some(comp) = obj.get(key) {
                let Some(arr) = comp.as_array() else {
                    return Err(ProjectError::code("CORRUPT_INPUT_CURSOR"));
                };
                if arr
                    .iter()
                    .any(|item| !item.as_str().is_some_and(is_valid_input_id))
                {
                    return Err(ProjectError::code("CORRUPT_INPUT_CURSOR"));
                }
            }
        }
        serde_json::from_value(val).map_err(|_| ProjectError::code("CORRUPT_INPUT_CURSOR"))
    }

    /// Read-only queue & cursor metrics matching `input-queue.mjs#diagnosticSnapshot`.
    pub fn diagnostic_snapshot(
        &self,
        workspace_id: &str,
    ) -> Result<InputDiagnosticSnapshot, ProjectError> {
        let ws = workspace_id.trim();
        if !is_valid_workspace_id(ws) {
            return Err(ProjectError::code("INVALID_WORKSPACE"));
        }
        let inputs = self.read_inputs_strict(ws)?;
        let state = self.read_checked_cursor(ws)?;
        let (delivered, executed) = Self::cursor_offsets(&inputs, &state)?;
        let depth = inputs[delivered..]
            .iter()
            .filter(|item| !cursor_skips(&state, &item.input_id))
            .count();
        let execution_depth = inputs[executed..delivered]
            .iter()
            .filter(|item| !cursor_skips(&state, &item.input_id))
            .count();
        Ok(InputDiagnosticSnapshot {
            depth,
            execution_depth,
            cursor: state.input_id,
            executed_cursor: state.executed_input_id,
        })
    }

    fn settle_handoff_unlocked(
        &self,
        workspace: &str,
        thread: &ConversationThreadTarget,
        failure_ids: &[String],
        abandon_unread: bool,
    ) -> Result<(), ProjectError> {
        if !failure_ids.is_empty() {
            let inputs = self.read_inputs_unlocked(workspace)?;
            let mut cursor = self.read_checked_cursor(workspace)?;
            Self::cursor_offsets(&inputs, &cursor)?;
            self.compute_pending_execution(workspace, &inputs, &mut cursor, failure_ids, &[])?;
        }
        if abandon_unread {
            self.abandon_unread_unlocked(workspace, thread)?;
        }
        Ok(())
    }

    fn abandon_unread_unlocked(
        &self,
        workspace: &str,
        thread: &ConversationThreadTarget,
    ) -> Result<(), ProjectError> {
        let (inputs, mut cursor, mut delivered, mut executed) =
            self.delivery_snapshot(workspace)?;
        let mut abandoned: HashSet<String> = cursor.abandoned_input_ids.iter().cloned().collect();
        for item in &inputs[delivered..] {
            if item.thread_target == *thread {
                abandoned.insert(item.input_id.clone());
            }
        }
        while delivered < inputs.len() && abandoned.contains(&inputs[delivered].input_id) {
            let id = inputs[delivered].input_id.clone();
            abandoned.remove(&id);
            cursor.input_id = Some(id.clone());
            cursor.consumed_at = Some(now_iso());
            if executed == delivered {
                cursor.executed_input_id = Some(id);
                executed += 1;
            } else if !cursor.completed_input_ids.iter().any(|item| item == &id) {
                cursor.completed_input_ids.push(id);
            }
            delivered += 1;
        }
        cursor.abandoned_input_ids = abandoned
            .into_iter()
            .filter(|id| {
                inputs
                    .iter()
                    .position(|row| row.input_id == *id)
                    .is_some_and(|index| index >= delivered)
            })
            .collect();
        cursor.abandoned_input_ids.sort();
        cursor.completed_input_ids.sort();
        cursor.completed_input_ids.dedup();
        self.write_cursor_state(workspace, &cursor)
    }
}

pub(crate) struct ThreadQueueAccess<'a> {
    queue: &'a InputQueue,
    workspace: &'a str,
    lock: &'a DirectoryLock,
    inputs: Vec<ProjectInput>,
    delivered: usize,
    executed: usize,
    completed_input_ids: Vec<String>,
    abandoned_input_ids: Vec<String>,
}

impl ThreadQueueAccess<'_> {
    pub(crate) fn inputs(&self) -> &[ProjectInput] {
        &self.inputs
    }

    pub(crate) fn pending_for<'b>(
        &'b self,
        target: &'b ConversationThreadTarget,
    ) -> impl Iterator<Item = (bool, &'b ProjectInput)> + 'b {
        self.inputs
            .iter()
            .enumerate()
            .filter_map(move |(index, row)| {
                if index < self.executed
                    || row.thread_target != *target
                    || self
                        .completed_input_ids
                        .iter()
                        .any(|id| id == &row.input_id)
                    || self
                        .abandoned_input_ids
                        .iter()
                        .any(|id| id == &row.input_id)
                {
                    return None;
                }
                Some((index < self.delivered, row))
            })
    }

    pub(crate) fn settle(
        &mut self,
        thread: &ConversationThreadTarget,
        failure_ids: &[String],
        abandon_unread: bool,
    ) -> Result<(), ProjectError> {
        if failure_ids.is_empty() && !abandon_unread {
            return Ok(());
        }
        self.lock.check_owned()?;
        self.queue
            .settle_handoff_unlocked(self.workspace, thread, failure_ids, abandon_unread)?;
        let refreshed = self.queue.queue_access(self.workspace, self.lock)?;
        self.inputs = refreshed.inputs;
        self.delivered = refreshed.delivered;
        self.executed = refreshed.executed;
        self.completed_input_ids = refreshed.completed_input_ids;
        self.abandoned_input_ids = refreshed.abandoned_input_ids;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use peer_store::NewProjectConversation;
    use tempfile::tempdir;

    #[test]
    fn idle_delivery_proceeds_with_a_legacy_ownerless_input_lock() {
        let home = tempfile::tempdir().unwrap();
        let queue = InputQueue::new(home.path());
        let workspace = "test-workspace";
        let path = queue.queue_file(workspace).unwrap();
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let legacy = DirectoryLock::acquire(&path, Duration::ZERO, None).unwrap();
        let outcome = queue
            .consume(
                workspace,
                "main",
                &ConversationStore::new(home.path()),
                true,
            )
            .unwrap();
        assert!(outcome.consumed.is_empty());
        assert!(outcome.pending_execution.is_empty());
        assert!(legacy.check_owned().is_ok());
    }

    #[cfg(unix)]
    #[test]
    fn input_queue_is_private_on_create_and_legacy_append() {
        use std::os::unix::fs::PermissionsExt;
        let home = tempdir().unwrap();
        let queue = InputQueue::new(home.path());
        let file = queue.queue_file("ws").unwrap();
        for input_id in ["first", "second"] {
            if file.exists() {
                fs::set_permissions(&file, fs::Permissions::from_mode(0o644)).unwrap();
            }
            queue
                .submit_input(&SubmitInputRequest {
                    workspace_id: "ws",
                    input_id,
                    surface: "desktop",
                    text: "Private",
                    anchor_refs: vec![],
                    quote_refs: vec![],
                    task_refs: vec![],
                    attachment_refs: vec![],
                    attachments: vec![],
                    answer_to: None,
                    history_ref: None,
                    history_snapshot_id: None,
                    history_confirmed: None,
                })
                .unwrap();
            assert_eq!(
                fs::metadata(&file).unwrap().permissions().mode() & 0o7777,
                0o600
            );
        }
        assert_eq!(queue.list("ws").unwrap().len(), 2);
    }

    #[test]
    fn legacy_handoff_input_is_quarantined_even_if_previously_delivered() {
        let dir = tempdir().unwrap();
        let conv_store = ConversationStore::new(dir.path());
        let conv = conv_store
            .create_project_conversation(
                &NewProjectConversation {
                    id: None,
                    title: "Bot",
                    workspace_id: "ws-1",
                    workspace_path: Some("/tmp/repo"),
                    role: "project_agent",
                    parent_conversation_id: None,
                    mode: "project_agent",
                    created_at: &now_iso(),
                },
                None,
                None,
            )
            .unwrap();
        let conv_id = conv["id"].as_str().unwrap();

        let queue = InputQueue::new(dir.path());
        let mut req = SubmitInputRequest {
            workspace_id: "ws-1",
            input_id: "in-1",
            surface: "tui",
            text: "Hello bot",
            anchor_refs: vec![],
            quote_refs: vec![],
            task_refs: vec![],
            attachment_refs: vec![],
            attachments: vec![],
            answer_to: None,
            history_ref: None,
            history_snapshot_id: None,
            history_confirmed: None,
        };
        let legacy = "card:question:s:handoff_conflict-old";
        req.answer_to = Some(legacy.into());
        assert_eq!(
            queue.submit_input(&req).unwrap_err().code,
            "HANDOFF_ACTION_REQUIRED"
        );
        req.answer_to = None;
        let mut row = queue.submit_input(&req).unwrap();
        row.answer_to = Some(legacy.into());
        fs::write(
            queue.queue_file("ws-1").unwrap(),
            format!("{}\n", json!(row)),
        )
        .unwrap();
        let outcome = queue.consume("ws-1", conv_id, &conv_store, true).unwrap();
        assert!(outcome.consumed.is_empty() && outcome.pending_execution.is_empty());
        let mut cursor = queue.read_cursor_state("ws-1").unwrap();
        cursor.executed_input_id = None;
        cursor.completed_input_ids.clear();
        assert!(
            queue
                .compute_pending_execution("ws-1", &[row], &mut cursor, &[], &[])
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn submit_consume_idempotency_and_execution_cursor_work() {
        let dir = tempdir().unwrap();
        let conv_store = ConversationStore::new(dir.path());
        let conv = conv_store
            .create_project_conversation(
                &NewProjectConversation {
                    id: None,
                    title: "Bot",
                    workspace_id: "ws-1",
                    workspace_path: Some("/tmp/repo"),
                    role: "project_agent",
                    parent_conversation_id: None,
                    mode: "project_agent",
                    created_at: &now_iso(),
                },
                None,
                None,
            )
            .unwrap();
        let conv_id = conv["id"].as_str().unwrap();

        let queue = InputQueue::new(dir.path());
        let req = SubmitInputRequest {
            workspace_id: "ws-1",
            input_id: "in-1",
            surface: "tui",
            text: "Hello bot",
            anchor_refs: vec![],
            quote_refs: vec![],
            task_refs: vec![],
            attachment_refs: vec![],
            attachments: vec![],
            answer_to: None,
            history_ref: None,
            history_snapshot_id: None,
            history_confirmed: None,
        };
        let first = queue.submit_input(&req).unwrap();
        let dup = queue.submit_input(&req).unwrap();
        assert_eq!(first, dup);

        // Non-host cannot consume.
        assert_eq!(
            queue
                .consume("ws-1", conv_id, &conv_store, false)
                .unwrap_err()
                .code,
            "LEASE_REQUIRED"
        );

        let snap_before = queue.diagnostic_snapshot("ws-1").unwrap();
        assert_eq!(snap_before.depth, 1);
        assert_eq!(snap_before.execution_depth, 0);
        assert_eq!(snap_before.cursor, None);

        let out = queue.consume("ws-1", conv_id, &conv_store, true).unwrap();
        assert_eq!(out.consumed.len(), 1);
        assert_eq!(out.pending_execution.len(), 1);

        let snap_delivered = queue.diagnostic_snapshot("ws-1").unwrap();
        assert_eq!(snap_delivered.depth, 0);
        assert_eq!(snap_delivered.execution_depth, 1);
        assert_eq!(snap_delivered.cursor.as_deref(), Some("in-1"));
        assert_eq!(snap_delivered.executed_cursor, None);

        // Re-consuming produces no duplicate messages.
        let out2 = queue.consume("ws-1", conv_id, &conv_store, true).unwrap();
        assert!(out2.consumed.is_empty());
        assert_eq!(out2.pending_execution.len(), 1);

        let remaining = queue
            .mark_executed("ws-1", &["in-1".to_owned()], &[], true)
            .unwrap();
        assert!(remaining.is_empty());

        let snap_done = queue.diagnostic_snapshot("ws-1").unwrap();
        assert_eq!(snap_done.depth, 0);
        assert_eq!(snap_done.execution_depth, 0);
        assert_eq!(snap_done.cursor.as_deref(), Some("in-1"));
        assert_eq!(snap_done.executed_cursor.as_deref(), Some("in-1"));
    }

    #[test]
    fn history_fields_roundtrip_and_strict_diagnostics_detect_corruption() {
        let dir = tempdir().unwrap();
        let conv_store = ConversationStore::new(dir.path());
        let conv = conv_store
            .create_project_conversation(
                &NewProjectConversation {
                    id: None,
                    title: "Bot",
                    workspace_id: "ws-h",
                    workspace_path: Some("/tmp/repo"),
                    role: "project_agent",
                    parent_conversation_id: None,
                    mode: "project_agent",
                    created_at: &now_iso(),
                },
                None,
                None,
            )
            .unwrap();
        let conv_id = conv["id"].as_str().unwrap();

        let queue = InputQueue::new(dir.path());
        let submitted = queue
            .submit_input(&SubmitInputRequest {
                workspace_id: "ws-h",
                input_id: "hist-in-1",
                surface: "desktop",
                text: "继续：Old chat",
                anchor_refs: vec![],
                quote_refs: vec![],
                task_refs: vec![],
                attachment_refs: vec![],
                attachments: vec![],
                answer_to: None,
                history_ref: Some("old-conv-1".to_owned()),
                history_snapshot_id: Some("a".repeat(64)),
                history_confirmed: Some(true),
            })
            .unwrap();
        assert_eq!(submitted.history_ref, Some(json!("old-conv-1")));
        assert_eq!(
            submitted.history_snapshot_id.as_deref(),
            Some("a".repeat(64).as_str())
        );
        assert_eq!(submitted.history_confirmed, Some(true));

        let consumed = queue.consume("ws-h", conv_id, &conv_store, true).unwrap();
        assert_eq!(consumed.consumed.len(), 1);
        let hist = conv_store
            .read_committed(conv_id, None, 1024 * 1024)
            .unwrap();
        let msg = hist
            .history
            .messages
            .iter()
            .find(|m| m["id"] == "input-hist-in-1")
            .unwrap();
        assert_eq!(msg["historyRef"], "old-conv-1");
        assert_eq!(msg["historySnapshotId"], "a".repeat(64));
        assert_eq!(msg["historyConfirmed"], true);

        // Corrupt cursor fails strict snapshot.
        let cursor_path = dir.path().join("project-runtime/ws-h/input-cursor.json");
        fs::write(&cursor_path, "{bad json").unwrap();
        assert_eq!(
            queue.diagnostic_snapshot("ws-h").unwrap_err().code,
            "CORRUPT_INPUT_CURSOR"
        );
        fs::remove_file(&cursor_path).unwrap();

        // Corrupt queue line fails strict snapshot.
        let q_path = dir.path().join("project-runtime/ws-h/input-queue.jsonl");
        fs::write(&q_path, "{\"inputId\":\"ok\"}\n{bad\n").unwrap();
        assert_eq!(
            queue.diagnostic_snapshot("ws-h").unwrap_err().code,
            "CORRUPT_INPUT_QUEUE"
        );
    }

    #[test]
    fn runtime_probe_distinguishes_historical_damage_from_unread_corruption() {
        let home = tempdir().unwrap();
        let queue = InputQueue::new(home.path());
        let ws = "probe-ws";
        let request = |id| SubmitInputRequest {
            workspace_id: ws,
            input_id: id,
            surface: "desktop",
            text: "?",
            anchor_refs: vec![],
            quote_refs: vec![],
            task_refs: vec![],
            attachment_refs: vec![],
            attachments: vec![],
            answer_to: None,
            history_ref: None,
            history_snapshot_id: None,
            history_confirmed: None,
        };
        assert_eq!(queue.pending_probe(ws), PendingProbe::Empty);
        let first = queue.submit_input(&request("first")).unwrap();
        let file = queue.queue_file(ws).unwrap();
        fs::write(
            &file,
            format!("malformed historical row\n{}\n", json!(first)),
        )
        .unwrap();
        queue
            .write_cursor_state(
                ws,
                &CursorState {
                    input_id: Some(first.input_id.clone()),
                    executed_input_id: Some(first.input_id),
                    ..Default::default()
                },
            )
            .unwrap();
        let next = queue.submit_input(&request("next")).unwrap();
        assert_eq!(
            queue.pending_probe(ws),
            PendingProbe::Pending {
                count: 1,
                unread: 1
            }
        );
        assert_eq!(
            queue.diagnostic_snapshot(ws).unwrap_err().code,
            "CORRUPT_INPUT_QUEUE"
        );

        let mut poison = next;
        poison.input_id = "poison".into();
        poison.text = "\u{feff}".into();
        poison.task_refs = vec![" ".into()];
        writeln!(
            OpenOptions::new().append(true).open(&file).unwrap(),
            "{}",
            json!(poison)
        )
        .unwrap();
        assert_eq!(
            queue.pending_probe(ws),
            PendingProbe::Pending {
                count: 2,
                unread: 2
            }
        );
        assert!(queue.has_runnable(ws, |_| false).unwrap());
        let mut rejected = request("ref-only");
        rejected.text = "\u{feff}";
        rejected.attachment_refs = vec![" ".into()];
        assert_eq!(
            queue.submit_input(&rejected).unwrap_err().code,
            "EMPTY_INPUT"
        );

        fs::write(queue.cursor_file(ws).unwrap(), r#"{"inputId":"missing"}"#).unwrap();
        assert_eq!(
            queue.pending_probe(ws),
            PendingProbe::Blocked {
                code: "CORRUPT_INPUT_CURSOR"
            }
        );
        fs::remove_file(&file).unwrap();
        fs::create_dir(file).unwrap();
        assert_eq!(
            queue.pending_probe(ws),
            PendingProbe::Blocked {
                code: "INPUT_QUEUE_LIMIT"
            }
        );
    }

    #[test]
    fn reference_only_receipts_are_delivered_with_the_original_identity_and_references() {
        let home = tempdir().unwrap();
        let ws_dir = tempdir().unwrap();
        let host = crate::NativeProjectHost::new(home.path(), "test", None).unwrap();
        let (workspace, profile) = host
            .bind_workspace(ws_dir.path(), Some("References"))
            .unwrap();
        let ws = &workspace.workspace_id;
        let conversation = profile.agent_conversation_id.unwrap();
        let queue = host.inputs();
        let mut request = SubmitInputRequest {
            workspace_id: ws,
            input_id: "legacy-references",
            surface: "desktop",
            text: "",
            anchor_refs: vec![],
            quote_refs: vec![],
            task_refs: vec!["task-1".into()],
            attachment_refs: vec!["attachment-1".into()],
            attachments: vec![],
            answer_to: None,
            history_ref: None,
            history_snapshot_id: None,
            history_confirmed: None,
        };
        let queued = queue.submit_input(&request).unwrap();
        assert!(queued.text.is_empty());
        request.input_id = "after-references";
        request.text = "?";
        request.task_refs.clear();
        request.attachment_refs.clear();
        queue.submit_input(&request).unwrap();
        assert_eq!(
            queue.pending_probe(ws),
            PendingProbe::Pending {
                count: 2,
                unread: 2
            }
        );
        let consumed = queue
            .consume(ws, &conversation, host.conversations(), true)
            .unwrap();
        assert_eq!(consumed.consumed.len(), 2);
        let stored = host
            .conversations()
            .read_committed_message(&conversation, "input-legacy-references")
            .unwrap();
        let row = &stored.history.messages[0];
        assert_eq!(row["taskRefs"], json!(["task-1"]));
        assert_eq!(row["attachmentRefs"], json!(["attachment-1"]));
        assert_eq!(row["content"], "[References]");
        assert_eq!(
            queue.read_cursor(ws).unwrap().as_deref(),
            Some("after-references")
        );
    }

    #[test]
    fn queue_rejects_an_attachment_group_beyond_the_canonical_record_budget() {
        let home = tempdir().unwrap();
        let queue = InputQueue::new(home.path());
        let text = "x".repeat(crate::attachments::MAX_TEXT_ATTACHMENT_BYTES);
        let attachments = (0..16)
            .map(|id| {
                json!({
                    "kind": "text",
                    "id": format!("attachment-{id}"),
                    "name": format!("attachment-{id}.txt"),
                    "mimeType": "text/plain",
                    "size": text.len(),
                    "text": text,
                })
            })
            .collect();
        let result = queue.submit_input(&SubmitInputRequest {
            workspace_id: "payload-ws",
            input_id: "oversize",
            surface: "desktop",
            text: "",
            anchor_refs: vec![],
            quote_refs: vec![],
            task_refs: vec![],
            attachment_refs: vec![],
            attachments,
            answer_to: None,
            history_ref: None,
            history_snapshot_id: None,
            history_confirmed: None,
        });
        assert_eq!(result.unwrap_err().code, "INPUT_TOO_LARGE");
        assert_eq!(queue.pending_probe("payload-ws"), PendingProbe::Empty);
    }

    #[test]
    fn existing_input_id_returns_idempotently_even_with_empty_text() {
        let dir = tempdir().unwrap();
        let queue = InputQueue::new(dir.path());
        let first = queue
            .submit_input(&SubmitInputRequest {
                workspace_id: "ws-idem",
                input_id: "in-existing-1",
                surface: "desktop",
                text: "original",
                anchor_refs: vec![],
                quote_refs: vec![],
                task_refs: vec![],
                attachment_refs: vec![],
                attachments: vec![],
                answer_to: None,
                history_ref: None,
                history_snapshot_id: None,
                history_confirmed: None,
            })
            .unwrap();

        let re_submitted = queue
            .submit_input(&SubmitInputRequest {
                workspace_id: "ws-idem",
                input_id: "in-existing-1",
                surface: "desktop",
                text: "",
                anchor_refs: vec![],
                quote_refs: vec![],
                task_refs: vec![],
                attachment_refs: vec![],
                attachments: vec![],
                answer_to: None,
                history_ref: None,
                history_snapshot_id: None,
                history_confirmed: None,
            })
            .unwrap();
        assert_eq!(re_submitted, first);

        let err = queue
            .submit_input(&SubmitInputRequest {
                workspace_id: "ws-idem",
                input_id: "in-brand-new",
                surface: "desktop",
                text: "",
                anchor_refs: vec![],
                quote_refs: vec![],
                task_refs: vec![],
                attachment_refs: vec![],
                attachments: vec![],
                answer_to: None,
                history_ref: None,
                history_snapshot_id: None,
                history_confirmed: None,
            })
            .unwrap_err();
        assert_eq!(err.code, "EMPTY_INPUT");
    }

    #[test]
    fn list_unconsumed_meta_tracks_cursor_and_deduplicates() {
        let dir = tempdir().unwrap();
        let queue = InputQueue::new(dir.path());
        let convs = ConversationStore::new(dir.path());
        let conv = convs
            .create_project_conversation(
                &NewProjectConversation {
                    id: None,
                    title: "Meta",
                    workspace_id: "ws-meta",
                    workspace_path: None,
                    role: "project_agent",
                    parent_conversation_id: None,
                    mode: "project_agent",
                    created_at: "2026-11-27T00:00:00.000Z",
                },
                None,
                None,
            )
            .unwrap();
        let conv_id = conv["id"].as_str().unwrap();

        assert!(queue.list_unconsumed_meta("ws-meta").unwrap().is_empty());

        queue
            .submit_input(&SubmitInputRequest {
                workspace_id: "ws-meta",
                input_id: "in-1",
                surface: "desktop",
                text: "First",
                anchor_refs: vec![],
                quote_refs: vec![],
                task_refs: vec![],
                attachment_refs: vec![],
                attachments: vec![],
                answer_to: Some("card:question:reply:q-1".into()),
                history_ref: None,
                history_snapshot_id: None,
                history_confirmed: None,
            })
            .unwrap();
        let unconsumed = queue.list_unconsumed_meta("ws-meta").unwrap();
        assert_eq!(unconsumed.len(), 1);
        assert_eq!(unconsumed[0].input_id, "in-1");
        assert_eq!(
            unconsumed[0].answer_to.as_deref(),
            Some("card:question:reply:q-1")
        );

        // Consuming advances cursor so unconsumed list empties.
        queue.consume("ws-meta", conv_id, &convs, true).unwrap();
        assert!(queue.list_unconsumed_meta("ws-meta").unwrap().is_empty());

        // Submitting a new input after cursor exposes only the newly queued item.
        queue
            .submit_input(&SubmitInputRequest {
                workspace_id: "ws-meta",
                input_id: "in-2",
                surface: "desktop",
                text: "Second",
                anchor_refs: vec![],
                quote_refs: vec![],
                task_refs: vec![],
                attachment_refs: vec![],
                attachments: vec![],
                answer_to: None,
                history_ref: None,
                history_snapshot_id: None,
                history_confirmed: None,
            })
            .unwrap();
        let unconsumed2 = queue.list_unconsumed_meta("ws-meta").unwrap();
        assert_eq!(unconsumed2.len(), 1);
        assert_eq!(unconsumed2[0].input_id, "in-2");
        assert_eq!(unconsumed2[0].answer_to, None);
    }

    #[test]
    fn consume_with_route_quarantines_poison_rows_without_blocking_later_inputs() {
        let dir = tempdir().unwrap();
        let queue = InputQueue::new(dir.path());
        let convs = ConversationStore::new(dir.path());
        let ws = "ws-poison-quarantine";
        let conv_id = "conv-poison-quarantine";
        convs
            .create_project_conversation(
                &peer_store::NewProjectConversation {
                    id: Some(conv_id),
                    title: "Quarantine",
                    workspace_id: ws,
                    workspace_path: None,
                    role: "project_agent",
                    parent_conversation_id: None,
                    mode: "chat",
                    created_at: "2026-12-10T00:00:00.000Z",
                },
                None,
                None,
            )
            .unwrap();
        let submit = |id: &str, text: &str| {
            queue
                .submit_input(&SubmitInputRequest {
                    workspace_id: ws,
                    input_id: id,
                    surface: "desktop",
                    text,
                    anchor_refs: vec![],
                    quote_refs: vec![],
                    task_refs: vec![],
                    attachment_refs: vec![],
                    attachments: vec![],
                    answer_to: None,
                    history_ref: None,
                    history_snapshot_id: None,
                    history_confirmed: None,
                })
                .unwrap()
        };
        let first = submit("good-1", "before poison");
        // Append a malformed row directly to inputs.jsonl to simulate legacy/corrupt single-row poison.
        let mut bad = first.clone();
        bad.input_id = "poison-malformed".into();
        bad.text = "\u{feff}".into();
        bad.task_refs = vec![" ".into()];
        let file = queue.queue_file(ws).unwrap();
        writeln!(
            OpenOptions::new().append(true).open(&file).unwrap(),
            "{}",
            json!(bad)
        )
        .unwrap();
        // Append an unroutable row (simulating a deleted Matter target).
        let unroutable = submit("poison-missing-matter", "to deleted matter");
        let after = submit("good-2", "after poison");

        let outcome = queue
            .consume_with_route(ws, &convs, true, |item| {
                if item.input_id == unroutable.input_id {
                    Err(ProjectError::code("MATTER_NOT_FOUND"))
                } else {
                    Ok(conv_id.to_owned())
                }
            })
            .unwrap();
        let consumed_ids: Vec<&str> = outcome
            .consumed
            .iter()
            .map(|i| i.input_id.as_str())
            .collect();
        assert_eq!(
            consumed_ids,
            vec![first.input_id.as_str(), after.input_id.as_str()]
        );
        assert_eq!(
            queue.quarantined_reason(ws, "poison-malformed").as_deref(),
            Some("EMPTY_INPUT")
        );
        assert_eq!(
            queue
                .quarantined_reason(ws, "poison-missing-matter")
                .as_deref(),
            Some("MATTER_NOT_FOUND")
        );
        // Queue is no longer blocked after quarantine.
        assert!(matches!(
            queue.pending_probe(ws),
            PendingProbe::Pending {
                count: 2,
                unread: 0
            }
        ));
    }
}

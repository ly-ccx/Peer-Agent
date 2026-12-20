//! Read provenance from the committed Tool Call, Tool Result and Grant triplet.
//! The caller supplies a conversation already admitted by the host.
use crate::{ConversationStore, StoreError};
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet},
    fs,
    io::{BufRead, BufReader, Write},
    path::{Path, PathBuf},
};

const MAX_EXTERNAL_PROVENANCE_ROWS: usize = 4096;
const MAX_EXTERNAL_PROVENANCE_BYTES: u64 = 4 * 1024 * 1024;
const MAX_EXTERNAL_SUMMARY_BYTES: usize = 240;
const MAX_EXTERNAL_PREVIEW_BYTES: usize = 512;
const MAX_EXTERNAL_TOUCHED_PATHS: usize = 32;
const MAX_EXTERNAL_PATH_BYTES: usize = 256;

/// One structured objective tool execution observation from an external runtime
/// harness (Codex, Claude Code, OpenCode, ACP) persisted incrementally by the host.
#[derive(Debug, Clone)]
pub struct ExternalToolProvenanceRecord<'a> {
    pub conversation_id: &'a str,
    pub plan_id: Option<&'a str>,
    pub stream_id: Option<&'a str>,
    pub tool_call_id: &'a str,
    pub tool_name: &'a str,
    pub capability_id: &'a str,
    pub status: &'a str,
    pub summary: &'a str,
    pub exit_code: Option<i32>,
    pub body_preview: Option<&'a str>,
    pub touched_paths: &'a [String],
}

fn clip_utf8(raw: &str, max_bytes: usize) -> &str {
    if raw.len() <= max_bytes {
        return raw;
    }
    let mut end = max_bytes;
    while end > 0 && !raw.is_char_boundary(end) {
        end -= 1;
    }
    &raw[..end]
}

fn sanitize_single_line(raw: &str, max_bytes: usize) -> String {
    let redacted = crate::memory_markdown::redact_credential_text(raw);
    let collapsed: String = redacted
        .chars()
        .map(|ch| if ch.is_control() { ' ' } else { ch })
        .collect();
    clip_utf8(collapsed.trim(), max_bytes).to_owned()
}

fn sanitize_preview(raw: &str, max_bytes: usize) -> Option<String> {
    let redacted = crate::memory_markdown::redact_credential_text(raw);
    let cleaned: String = redacted
        .chars()
        .filter(|ch| !ch.is_control() || matches!(ch, '\n' | '\r' | '\t'))
        .collect();
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.len() <= max_bytes {
        return Some(trimmed.to_owned());
    }
    let head_budget = (max_bytes * 60) / 100;
    let sep = " ... ";
    let tail_budget = max_bytes.saturating_sub(head_budget + sep.len());
    let head = clip_utf8(trimmed, head_budget);
    let tail_start_raw = trimmed.len().saturating_sub(tail_budget);
    let mut tail_start = tail_start_raw;
    while tail_start < trimmed.len() && !trimmed.is_char_boundary(tail_start) {
        tail_start += 1;
    }
    Some(format!("{head}{sep}{}", &trimmed[tail_start..]))
}

fn is_external_bridge_wrapper(tool_name: &str) -> bool {
    matches!(
        tool_name,
        "codex_review_command"
            | "codex_review_file_change"
            | "claude_review_read"
            | "claude_review_edit"
            | "claude_review_shell"
            | "acp_review_file_change"
            | "acp_review_access"
    )
}

fn preview_kind_for_capability(capability_id: &str) -> &'static str {
    match capability_id {
        "local.shell.exec" => "command",
        "local.file.read" | "local.file.edit" | "local.git.query" => "file",
        _ => "tool",
    }
}

fn external_provenance_path(home: &Path, conversation_id: &str) -> Result<PathBuf, StoreError> {
    if !crate::valid_id(conversation_id, false) {
        return Err(StoreError::EvidenceInvalid);
    }
    Ok(home
        .join("conversations")
        .join("external-provenance")
        .join(format!("{conversation_id}.jsonl")))
}

fn ensure_private_dir(path: &Path) -> Result<(), StoreError> {
    if let Ok(meta) = fs::symlink_metadata(path) {
        if meta.file_type().is_symlink() || !meta.is_dir() {
            return Err(StoreError::EvidenceInvalid);
        }
        return Ok(());
    }
    if let Some(parent) = path.parent()
        && parent != path
        && !parent.as_os_str().is_empty()
    {
        ensure_private_dir(parent)?;
    }
    fs::create_dir(path).map_err(|_| StoreError::CommitUncertain)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o700))
            .map_err(|_| StoreError::CommitUncertain)?;
    }
    Ok(())
}

impl ConversationStore {
    /// Check successful tool and artifact references within one owned
    /// conversation. Assistant text, model output and unresolved dispatches
    /// cannot establish provenance.
    pub fn owns_tool_references(
        &self,
        conversation_id: &str,
        references: &[&str],
    ) -> Result<bool, StoreError> {
        if references.len() > 1024 || references.iter().any(|r| r.is_empty() || r.len() > 8192) {
            return Err(StoreError::EvidenceInvalid);
        }
        if references.is_empty() {
            return Ok(true);
        }
        let home = self.directory.parent().ok_or(StoreError::EvidenceInvalid)?;
        let rows = ToolProvenance::new(home).list_for_conversation(conversation_id, None)?;
        Ok(references.iter().all(|reference| {
            rows.iter()
                .any(|row| ToolProvenance::owns_reference(row, reference))
        }))
    }
}

/// Compatibility projection of host facts from explicitly admitted objects.
pub struct ToolProvenance {
    home: std::path::PathBuf,
}

impl ToolProvenance {
    /// Only a settled positive observation can be transferred as a reference.
    pub fn owns_reference(row: &Value, reference: &str) -> bool {
        row["status"] == "success"
            && row["dispatchOutcome"] != "not_dispatched"
            && (row["evidenceRef"] == reference
                || reference
                    .strip_prefix("evidence://")
                    .is_some_and(|key| row["evidenceRef"] == key)
                || row["userArtifacts"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .any(|artifact| artifact["ref"] == reference))
    }

    pub fn new(home: impl AsRef<std::path::Path>) -> Self {
        Self {
            home: home.as_ref().to_owned(),
        }
    }

    /// Incrementally append one redacted, bounded external harness tool observation
    /// to `<data_home>/conversations/external-provenance/<conversation_id>.jsonl`.
    /// Persisted immediately with `sync_all()` so pre-crash tool evidence survives
    /// abrupt worker crashes (`effect_unknown`).
    pub fn append_external(
        &self,
        record: &ExternalToolProvenanceRecord<'_>,
    ) -> Result<Value, StoreError> {
        if !crate::evidence::text(record.conversation_id, 200)
            || !crate::evidence::text(record.tool_call_id, 200)
            || !crate::evidence::text(record.tool_name, 200)
            || !crate::evidence::text(record.capability_id, 200)
            || record
                .plan_id
                .is_some_and(|s| !crate::evidence::text(s, 200))
            || record
                .stream_id
                .is_some_and(|s| !crate::evidence::text(s, 200))
            || !matches!(record.status, "success" | "failed" | "denied" | "unknown")
        {
            return Err(StoreError::EvidenceInvalid);
        }
        let path = external_provenance_path(&self.home, record.conversation_id)?;
        let parent = path.parent().ok_or(StoreError::EvidenceInvalid)?;
        ensure_private_dir(parent)?;
        if let Ok(meta) = fs::symlink_metadata(&path) {
            if meta.file_type().is_symlink() || !meta.is_file() {
                return Err(StoreError::EvidenceInvalid);
            }
            if meta.len() >= MAX_EXTERNAL_PROVENANCE_BYTES {
                return Err(StoreError::HistoryLimit);
            }
        }
        let created_at = time::OffsetDateTime::now_utc()
            .format(&time::format_description::well_known::Rfc3339)
            .map_err(|_| StoreError::EvidenceInvalid)?;
        let tool_name = sanitize_single_line(record.tool_name, 160);
        let summary = sanitize_single_line(record.summary, MAX_EXTERNAL_SUMMARY_BYTES);
        let summary = if summary.is_empty() {
            tool_name.clone()
        } else {
            summary
        };
        let mut touched = Vec::new();
        let mut seen_paths = HashSet::new();
        for raw in record.touched_paths.iter().take(MAX_EXTERNAL_TOUCHED_PATHS) {
            let clean = sanitize_single_line(raw, MAX_EXTERNAL_PATH_BYTES);
            if !clean.is_empty() && seen_paths.insert(clean.clone()) {
                touched.push(clean);
            }
        }
        let mut row = json!({
            "evidenceRef": format!("tool-result://{}", record.tool_call_id),
            "createdAt": created_at,
            "conversationId": record.conversation_id,
            "toolCallId": record.tool_call_id,
            "capabilityId": record.capability_id,
            "toolName": tool_name,
            "status": record.status,
            "dispatchOutcome": if record.status == "denied" { "not_dispatched" } else { "dispatched" },
            "summary": summary,
            "source": "external_harness",
        });
        if let Some(plan_id) = record.plan_id {
            row["planId"] = json!(plan_id);
        }
        if let Some(stream_id) = record.stream_id {
            row["streamId"] = json!(stream_id);
        }
        if let Some(exit_code) = record.exit_code {
            row["exitCode"] = json!(exit_code);
        }
        if !touched.is_empty() {
            row["artifactRefs"] = json!(&touched);
            row["touchedPaths"] = json!(&touched);
        }
        if let Some(preview) = record
            .body_preview
            .and_then(|raw| sanitize_preview(raw, MAX_EXTERNAL_PREVIEW_BYTES))
        {
            row["bodyPreview"] = json!({
                "kind": preview_kind_for_capability(record.capability_id),
                "text": preview,
            });
        }
        let line = serde_json::to_string(&row).map_err(|_| StoreError::EvidenceInvalid)?;
        let mut options = fs::OpenOptions::new();
        options.create(true).append(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options
            .open(&path)
            .map_err(|_| StoreError::CommitUncertain)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(&path, fs::Permissions::from_mode(0o600));
        }
        writeln!(file, "{line}").map_err(|_| StoreError::CommitUncertain)?;
        file.sync_all().map_err(|_| StoreError::CommitUncertain)?;
        Ok(row)
    }

    fn read_external_for_conversation(
        &self,
        conversation: &str,
        cancel: Option<&std::sync::atomic::AtomicBool>,
    ) -> Result<Option<Vec<Value>>, StoreError> {
        let Ok(path) = external_provenance_path(&self.home, conversation) else {
            return Ok(None);
        };
        let meta = match fs::symlink_metadata(&path) {
            Ok(meta) => meta,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(_) => return Err(StoreError::ReadFailed),
        };
        if meta.file_type().is_symlink() || !meta.is_file() {
            return Err(StoreError::EvidenceInvalid);
        }
        let file =
            crate::platform::open_readonly_nofollow(&path).map_err(|_| StoreError::ReadFailed)?;
        let reader = BufReader::new(file);
        let mut rows = Vec::new();
        for line in reader.lines().take(MAX_EXTERNAL_PROVENANCE_ROWS) {
            crate::durable_jsonl::check_cancel(cancel)?;
            let Ok(line) = line else {
                // Tolerate a truncated trailing line after an abrupt crash.
                break;
            };
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            let Ok(row) = serde_json::from_str::<Value>(trimmed) else {
                continue;
            };
            if row["conversationId"].as_str() == Some(conversation)
                && row["toolCallId"].as_str().is_some_and(|s| !s.is_empty())
                && row["source"] == "external_harness"
            {
                rows.push(row);
            }
        }
        Ok(Some(rows))
    }

    /// A bounded Plan read supplies the current acting conversations and any
    /// synthetic observations persisted by a host Plan transaction.
    pub fn list_for_plan(
        &self,
        plan_id: &str,
        cancel: Option<&std::sync::atomic::AtomicBool>,
    ) -> Result<Vec<Value>, StoreError> {
        let source = crate::GoalSourceStore::new(&self.home);
        let initial = source.read_raw_fields(plan_id, 16 * 1024 * 1024, cancel)?;
        let rows = self.list_for_plan_record(&initial.raw_plan, cancel)?;
        if source
            .read_raw_fields(plan_id, 16 * 1024 * 1024, cancel)?
            .source_revision
            != initial.source_revision
        {
            return Err(StoreError::VersionChanged);
        }
        Ok(rows)
    }

    /// `plan` must be a record read by the host or a host-owned pending Plan
    /// transaction. Model input is never a Plan record.
    pub fn list_for_plan_record(
        &self,
        plan: &Value,
        cancel: Option<&std::sync::atomic::AtomicBool>,
    ) -> Result<Vec<Value>, StoreError> {
        let id = plan["planId"].as_str().ok_or(StoreError::EvidenceInvalid)?;
        let owner = &plan["delegationOrigin"];
        let mut rows = Vec::new();
        let mut seen = HashSet::new();
        for conversation in [
            plan["conversationId"].as_str(),
            owner["workerConversationId"].as_str(),
            owner["verifierConversationId"].as_str(),
        ]
        .into_iter()
        .flatten()
        .filter(|conversation| seen.insert(*conversation))
        {
            match self.list_for_conversation(conversation, cancel) {
                Ok(observed) => rows.extend(
                    observed
                        .into_iter()
                        .filter(|row| row["planId"].as_str().is_none_or(|bound| bound == id)),
                ),
                Err(StoreError::NotFound) => {}
                Err(error) => return Err(error),
            }
        }
        rows.extend(
            plan["criterionResults"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|criterion| &criterion["hostToolProvenance"])
                .chain(std::iter::once(
                    &plan["deliveryReview"]["hostToolProvenance"],
                ))
                .chain(std::iter::once(&plan["hostToolProvenance"]))
                .filter_map(Value::as_array)
                .flatten()
                .filter(|row| {
                    row["planId"] == id
                        && row["conversationId"]
                            .as_str()
                            .is_some_and(|conversation| seen.contains(conversation))
                })
                .cloned(),
        );
        Ok(rows)
    }

    pub fn find_for_conversation(
        &self,
        conversation: &str,
        refs: &[String],
        cancel: Option<&std::sync::atomic::AtomicBool>,
    ) -> Result<Vec<Value>, StoreError> {
        if refs.is_empty() {
            return Ok(Vec::new());
        }
        if refs.len() > 1024
            || refs
                .iter()
                .any(|reference| reference.is_empty() || reference.len() > 8192)
        {
            return Err(StoreError::EvidenceInvalid);
        }
        let mut rows = self.list_for_conversation(conversation, cancel)?;
        let wanted: HashSet<_> = refs.iter().map(String::as_str).collect();
        rows.retain(|row| {
            row["evidenceRef"]
                .as_str()
                .is_some_and(|reference| wanted.contains(reference))
        });
        Ok(rows)
    }

    pub fn list_for_conversation(
        &self,
        conversation: &str,
        cancel: Option<&std::sync::atomic::AtomicBool>,
    ) -> Result<Vec<Value>, StoreError> {
        let store = ConversationStore::new(&self.home);
        let external_rows = self.read_external_for_conversation(conversation, cancel)?;
        let execution = store.read_conversation_execution(conversation)?;
        let committed = store.fold_committed(conversation, Vec::new, |rows, message, _| {
            crate::durable_jsonl::check_cancel(cancel)?;
            if message["role"] != "assistant" || message["pending"] == true {
                return Ok(());
            }
            for segment in message["segments"].as_array().into_iter().flatten() {
                let result = &segment["result"];
                let (Some(call), Some(tool), Some(capability)) = (
                    segment["toolCallId"].as_str(),
                    segment["tool"].as_str(),
                    result["capabilityId"].as_str(),
                ) else {
                    continue;
                };
                if segment["type"] != "tool-call"
                    || result["error"]["code"] == "execution_outcome_unknown"
                    || execution.as_ref().is_some_and(|run| {
                        run.pending_tools
                            .iter()
                            .any(|pending| pending.tool_call_id == call)
                    })
                {
                    continue;
                }
                let Some(grant) = message["permissionGrants"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .find(|grant| {
                        grant["toolCallId"] == call
                            && result["evidence"]
                                .get("permissionGrantId")
                                .is_none_or(|id| id == &grant["grantId"])
                    })
                else {
                    continue;
                };
                let report = crate::HostToolEvidence {
                    conversation_id: conversation,
                    plan_id: result["evidence"]["hostPlanId"]
                        .as_str()
                        .or_else(|| message["nativeGoalPlanId"].as_str()),
                    stream_id: message["streamId"].as_str(),
                    tool_name: tool,
                    capability_id: capability,
                    tool_call_id: call,
                    grant,
                    result,
                };
                match report.project(&self.home, cancel) {
                    Ok(projected) => rows.extend(projected.into_iter().map(|mut row| {
                        if message["kind"] == "agent_activity"
                            && message["nativeVerifierId"].is_string()
                            && grant["granted"] == true
                            && grant["metadata"]["readonlyWorkerId"] == message["nativeVerifierId"]
                        {
                            row["nativeVerifierId"] = message["nativeVerifierId"].clone();
                        }
                        row
                    })),
                    Err(StoreError::EvidenceInvalid) => continue,
                    Err(error) => return Err(error),
                }
            }
            Ok(())
        });
        let mut rows = match committed {
            Ok((rows, source)) => {
                source.check_index(&store.directory.join("index.jsonl"))?;
                if store.read_conversation_execution(conversation)? != execution {
                    return Err(StoreError::VersionChanged);
                }
                rows
            }
            Err(StoreError::NotFound) if external_rows.is_some() => Vec::new(),
            Err(error) => return Err(error),
        };
        if let Some(ext_rows) = external_rows
            && !ext_rows.is_empty()
        {
            // Deduplicate external rows by toolCallId (latest status wins, preserving order).
            let mut deduped: Vec<Value> = Vec::with_capacity(ext_rows.len());
            let mut ext_index: HashMap<String, usize> = HashMap::new();
            for row in ext_rows {
                if let Some(call_id) = row["toolCallId"].as_str() {
                    if let Some(&idx) = ext_index.get(call_id) {
                        deduped[idx] = row;
                    } else {
                        ext_index.insert(call_id.to_owned(), deduped.len());
                        deduped.push(row);
                    }
                }
            }
            // Replace external approval bridge wrapper rows when a richer external_harness
            // row already recorded that same toolCallId (or matching externalToolCallId).
            rows.retain(|row| {
                let tool_name = row["toolName"].as_str().unwrap_or_default();
                if !is_external_bridge_wrapper(tool_name) {
                    return true;
                }
                let call_id = row["toolCallId"].as_str().unwrap_or_default();
                let ext_call_id = row["externalToolCallId"].as_str().unwrap_or_default();
                !ext_index.contains_key(call_id)
                    && (ext_call_id.is_empty() || !ext_index.contains_key(ext_call_id))
            });
            rows.extend(deduped);
        }
        Ok(rows)
    }
}

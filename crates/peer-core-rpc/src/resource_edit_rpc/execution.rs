//! Governed conditional file replace execution, Bot access-policy permission bridge,
//! and execution journal for ResourceEdit submissions.

use super::state::{
    ExecutionCallFact, ExecutionEvidenceFact, ExecutionGrantFact, ExecutionResultFact,
    RESOURCE_EDIT_TEXT_BYTES, RESOURCE_FILE_REPLACE_CAPABILITY, RESOURCE_FILE_REPLACE_TOOL,
    ResourceEditExecutionRecord, ResourceEditOperation, ResourceEditPostlude, ResourceEditTarget,
    ResourceFileReplacePreview, now_iso, replace_argument_payload_json, sha256_prefixed,
    valid_resource_edit_text,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    fs::{self, OpenOptions},
    io::{Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PermissionChallenge {
    pub(crate) request_id: String,
    pub(crate) challenge_id: String,
    pub(crate) args_digest: String,
    pub(crate) deadline_at: String,
    pub(crate) path: String,
    pub(crate) expected_version: String,
    pub(crate) proposed_version: String,
    pub(crate) reason: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) confirmation: Option<String>,
}

#[derive(Debug, Clone)]
pub(crate) struct ResolvedSubmissionTarget {
    pub(crate) root: PathBuf,
    pub(crate) path: PathBuf,
    pub(crate) resource_id: String,
    pub(crate) content_version: Option<String>,
}

#[derive(Default)]
pub(crate) struct FileMutationLocks {
    locks: Mutex<HashMap<PathBuf, Arc<Mutex<()>>>>,
}

impl FileMutationLocks {
    pub(crate) fn lock_for(&self, path: &Path) -> Arc<Mutex<()>> {
        let mut guard = self.locks.lock().unwrap_or_else(|e| e.into_inner());
        Arc::clone(
            guard
                .entry(path.to_path_buf())
                .or_insert_with(|| Arc::new(Mutex::new(()))),
        )
    }
}

pub(crate) struct GrantDecision {
    pub(crate) grant_id: String,
    pub(crate) granted: bool,
    pub(crate) duration: String,
    pub(crate) scope: Option<Value>,
    pub(crate) decided_at: String,
    pub(crate) policy_revision: Option<String>,
    pub(crate) reason: Option<String>,
}

impl GrantDecision {
    pub(crate) fn auto_allow(policy_revision: Option<String>) -> Self {
        Self {
            grant_id: uuid::Uuid::new_v4().to_string(),
            granted: true,
            duration: "scope".into(),
            scope: Some(json!(RESOURCE_FILE_REPLACE_CAPABILITY)),
            decided_at: now_iso(),
            policy_revision,
            reason: None,
        }
    }

    pub(crate) fn user_decision(
        allow: bool,
        policy_revision: Option<String>,
        reason: Option<String>,
    ) -> Self {
        Self {
            grant_id: uuid::Uuid::new_v4().to_string(),
            granted: allow,
            duration: if allow { "once" } else { "denied" }.into(),
            scope: Some(json!(RESOURCE_FILE_REPLACE_CAPABILITY)),
            decided_at: now_iso(),
            policy_revision,
            reason,
        }
    }
}

pub(crate) fn build_challenge(
    op: &ResourceEditOperation,
    reason: &str,
    timeout_secs: i64,
) -> PermissionChallenge {
    let challenge_id = uuid::Uuid::new_v4().to_string();
    let deadline = chrono::Utc::now() + chrono::Duration::seconds(timeout_secs.max(5));
    let deadline_at = deadline.to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
    let args_material = json!({
        "requestId": op.request_id,
        "path": op.target.reference.path,
        "expectedVersion": op.target.base.content_version,
        "proposedVersion": op.proposed_version,
        "payloadHash": op.payload_hash,
    });
    let args_digest = sha256_prefixed(args_material.to_string().as_bytes());
    PermissionChallenge {
        request_id: op.request_id.clone(),
        challenge_id,
        args_digest,
        deadline_at,
        path: op.target.reference.path.clone(),
        expected_version: op.target.base.content_version.clone(),
        proposed_version: op.proposed_version.clone(),
        reason: reason.chars().take(2048).collect(),
        confirmation: None,
    }
}

struct DiffPreview {
    text: String,
    truncated: bool,
    additions: u64,
    deletions: u64,
}

fn bounded_line_diff(path: &str, before: &str, after: &str) -> DiffPreview {
    let old_lines: Vec<&str> = before.lines().collect();
    let new_lines: Vec<&str> = after.lines().collect();

    // Trim common prefix and suffix for compact diff preview.
    let mut prefix = 0usize;
    let min_len = old_lines.len().min(new_lines.len());
    while prefix < min_len && old_lines[prefix] == new_lines[prefix] {
        prefix += 1;
    }
    let mut old_end = old_lines.len();
    let mut new_end = new_lines.len();
    while old_end > prefix && new_end > prefix && old_lines[old_end - 1] == new_lines[new_end - 1] {
        old_end -= 1;
        new_end -= 1;
    }

    let deletions = (old_end - prefix) as u64;
    let additions = (new_end - prefix) as u64;
    let mut out = format!("--- a/{path}\n+++ b/{path}\n");
    if deletions > 0 || additions > 0 {
        out.push_str(&format!(
            "@@ -{},{} +{},{} @@\n",
            prefix + 1,
            deletions,
            prefix + 1,
            additions
        ));
        for line in &old_lines[prefix..old_end] {
            out.push('-');
            out.push_str(line);
            out.push('\n');
        }
        for line in &new_lines[prefix..new_end] {
            out.push('+');
            out.push_str(line);
            out.push('\n');
        }
    }
    let mut truncated = false;
    if out.len() > 3800 {
        let mut cut = 3800;
        while cut > 0 && !out.is_char_boundary(cut) {
            cut -= 1;
        }
        out.truncate(cut);
        out.push_str("\n... [truncated]");
        truncated = true;
    }
    DiffPreview {
        text: out,
        truncated,
        additions,
        deletions,
    }
}

#[cfg(unix)]
fn file_dev_ino(meta: &fs::Metadata) -> (u64, u64) {
    use std::os::unix::fs::MetadataExt;
    (meta.dev(), meta.ino())
}

#[cfg(not(unix))]
fn file_dev_ino(meta: &fs::Metadata) -> (u64, u64) {
    (0, meta.len())
}

#[cfg(unix)]
fn check_single_link(meta: &fs::Metadata) -> bool {
    use std::os::unix::fs::MetadataExt;
    meta.nlink() == 1
}

#[cfg(not(unix))]
fn check_single_link(_meta: &fs::Metadata) -> bool {
    true
}

fn verify_strict_target(
    bound: &ResolvedSubmissionTarget,
    target: &ResourceEditTarget,
) -> Result<(), (&'static str, &'static str)> {
    if bound.path.to_string_lossy() != target.reference.path
        || bound.resource_id != target.base.resource_id
    {
        return Err(("RESOURCE_EDIT_SCOPE_DENIED", "denied"));
    }
    let canon_root =
        fs::canonicalize(&bound.root).map_err(|_| ("RESOURCE_EDIT_SOURCE_CHANGED", "conflict"))?;
    let canon_path =
        fs::canonicalize(&bound.path).map_err(|_| ("RESOURCE_EDIT_SOURCE_CHANGED", "conflict"))?;
    if canon_root != bound.root || canon_path != bound.path {
        return Err(("RESOURCE_EDIT_SOURCE_CHANGED", "conflict"));
    }
    if canon_path.strip_prefix(&canon_root).is_err() || canon_path == canon_root {
        return Err(("RESOURCE_EDIT_SCOPE_DENIED", "denied"));
    }
    Ok(())
}

type OpenFileSnapshot = (fs::Metadata, Vec<u8>, String, String);
type ReplaceIoError = (&'static str, &'static str);

fn inspect_open_file(
    file: &mut fs::File,
    file_path: &Path,
) -> Result<OpenFileSnapshot, ReplaceIoError> {
    let start = file
        .metadata()
        .map_err(|_| ("RESOURCE_EDIT_IO_UNAVAILABLE", "failed"))?;
    let current = fs::symlink_metadata(file_path)
        .map_err(|_| ("RESOURCE_EDIT_SOURCE_CHANGED", "conflict"))?;
    if !start.is_file()
        || !current.is_file()
        || current.file_type().is_symlink()
        || !check_single_link(&start)
        || !check_single_link(&current)
        || file_dev_ino(&start) != file_dev_ino(&current)
    {
        return Err(("RESOURCE_EDIT_SOURCE_CHANGED", "conflict"));
    }
    let canon =
        fs::canonicalize(file_path).map_err(|_| ("RESOURCE_EDIT_SOURCE_CHANGED", "conflict"))?;
    if canon != file_path {
        return Err(("RESOURCE_EDIT_SOURCE_CHANGED", "conflict"));
    }
    if start.len() as usize > RESOURCE_EDIT_TEXT_BYTES {
        return Err(("RESOURCE_EDIT_TEXT_LIMIT", "failed"));
    }
    file.seek(SeekFrom::Start(0))
        .map_err(|_| ("RESOURCE_EDIT_IO_UNAVAILABLE", "failed"))?;
    let mut bytes = Vec::with_capacity(start.len() as usize);
    file.read_to_end(&mut bytes)
        .map_err(|_| ("RESOURCE_EDIT_IO_UNAVAILABLE", "failed"))?;
    if bytes.len() > RESOURCE_EDIT_TEXT_BYTES {
        return Err(("RESOURCE_EDIT_TEXT_LIMIT", "failed"));
    }
    let finish = file
        .metadata()
        .map_err(|_| ("RESOURCE_EDIT_IO_UNAVAILABLE", "failed"))?;
    let node = fs::symlink_metadata(file_path)
        .map_err(|_| ("RESOURCE_EDIT_SOURCE_CHANGED", "conflict"))?;
    if file_dev_ino(&start) != file_dev_ino(&finish)
        || file_dev_ino(&finish) != file_dev_ino(&node)
        || !check_single_link(&node)
        || start.len() != finish.len()
    {
        return Err(("RESOURCE_EDIT_SOURCE_CHANGED", "conflict"));
    }
    let text = String::from_utf8(bytes.clone())
        .map_err(|_| ("RESOURCE_EDIT_UNSUPPORTED_TEXT", "failed"))?;
    if !valid_resource_edit_text(&text) {
        return Err(("RESOURCE_EDIT_UNSUPPORTED_TEXT", "failed"));
    }
    let version = sha256_prefixed(&bytes);
    Ok((finish, bytes, text, version))
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn execute_conditional_file_replace(
    locks: &FileMutationLocks,
    op: &ResourceEditOperation,
    proposed_content: &str,
    bound: Result<&ResolvedSubmissionTarget, &'static str>,
    grant: GrantDecision,
    occurred_at: String,
    cancelled: bool,
) -> (ResourceEditExecutionRecord, ResourceEditPostlude) {
    let tool_call_id = format!("resource-edit:{}", op.request_id);
    let session_id = op
        .target
        .reference
        .task
        .as_ref()
        .map(|t| t.session_id.clone())
        .unwrap_or_else(|| op.target.recipient.conversation_id.clone());
    let arg_digest = sha256_prefixed(
        replace_argument_payload_json(
            &op.request_id,
            &op.target,
            proposed_content,
            &op.proposed_version,
        )
        .as_bytes(),
    );

    let make_records = |outcome: &str,
                        reason: Option<String>,
                        effect_started: bool,
                        observed_version: Option<String>,
                        bytes_before: Option<u64>,
                        bytes_after: Option<u64>,
                        diff: Option<DiffPreview>,
                        grant_fact: &GrantDecision| {
        let status = match outcome {
            "applied" => "success",
            "denied" => "denied",
            "cancelled" => "cancelled",
            _ => "failed",
        };
        let completed_at = now_iso();
        let summary = match &reason {
            Some(r) => format!("Conditional file edit: {outcome} ({r})."),
            None => format!("Conditional file edit: {outcome}."),
        };
        let observation = ResourceFileReplacePreview {
            kind: "resource_file_replace_result".into(),
            request_id: op.request_id.clone(),
            path: op.target.reference.path.clone(),
            resource_id: op.target.base.resource_id.clone(),
            expected_version: op.target.base.content_version.clone(),
            proposed_version: op.proposed_version.clone(),
            observed_version,
            status: status.into(),
            outcome: outcome.into(),
            effect_started,
            reason,
            permission_call_id: Some(tool_call_id.clone()),
            bytes_before,
            bytes_after,
            diff_preview: diff.as_ref().map(|d| d.text.clone()),
            diff_preview_truncated: diff.as_ref().map(|d| d.truncated),
            additions: diff.as_ref().map(|d| d.additions),
            deletions: diff.as_ref().map(|d| d.deletions),
            preview_only: diff.as_ref().map(|_| true),
        };
        let record = ResourceEditExecutionRecord {
            schema_version: 1,
            workspace_id: op.target.recipient.workspace_id.clone(),
            request_id: op.request_id.clone(),
            payload_hash: op.payload_hash.clone(),
            projection_id: tool_call_id.clone(),
            session_id: session_id.clone(),
            call: ExecutionCallFact {
                tool_call_id: tool_call_id.clone(),
                capability_id: RESOURCE_FILE_REPLACE_CAPABILITY.into(),
                tool_name: RESOURCE_FILE_REPLACE_TOOL.into(),
                arguments_digest: arg_digest.clone(),
                occurred_at: occurred_at.clone(),
                permission_call_id: Some(tool_call_id.clone()),
            },
            grant: ExecutionGrantFact {
                grant_id: grant_fact.grant_id.clone(),
                tool_call_id: tool_call_id.clone(),
                granted: grant_fact.granted,
                duration: grant_fact.duration.clone(),
                scope: grant_fact.scope.clone(),
                decided_at: grant_fact.decided_at.clone(),
                policy_revision: grant_fact.policy_revision.clone(),
            },
            result: ExecutionResultFact {
                tool_call_id: tool_call_id.clone(),
                status: status.into(),
                completed_at: completed_at.clone(),
                observation: Some(observation),
                blocked_reason: None,
                evidence: ExecutionEvidenceFact {
                    evidence_id: uuid::Uuid::new_v4().to_string(),
                    tool_call_id: tool_call_id.clone(),
                    summary,
                    locale: "en-US".into(),
                    returned_to_cloud: false,
                    data_level: "D2_sensitive".into(),
                    redactions: Vec::new(),
                    artifact_refs: Vec::new(),
                },
            },
        };
        let postlude = ResourceEditPostlude {
            schema_version: 1,
            request_id: op.request_id.clone(),
            payload_hash: op.payload_hash.clone(),
            completed_at,
            status: "recorded".into(),
            reason: None,
            hook_final_decision: Some(if grant_fact.granted { "allow" } else { "deny" }.into()),
            hooks: Some(Vec::new()),
        };
        (record, postlude)
    };

    if cancelled {
        return make_records(
            "cancelled",
            Some("execution_cancelled".into()),
            false,
            None,
            None,
            None,
            None,
            &grant,
        );
    }

    if !grant.granted {
        return make_records(
            "denied",
            Some(
                grant
                    .reason
                    .clone()
                    .unwrap_or_else(|| "permission_not_granted".into()),
            ),
            false,
            None,
            None,
            None,
            None,
            &grant,
        );
    }

    let bound = match bound {
        Ok(b) => b,
        Err(code) => {
            let outcome = match code {
                "RESOURCE_EDIT_SCOPE_DENIED" => "denied",
                "RESOURCE_EDIT_SOURCE_CHANGED" | "RESOURCE_EDIT_VERSION_CHANGED" => "conflict",
                _ => "failed",
            };
            return make_records(
                outcome,
                Some(code.into()),
                false,
                None,
                None,
                None,
                None,
                &grant,
            );
        }
    };

    if let Err((code, outcome)) = verify_strict_target(bound, &op.target) {
        return make_records(
            outcome,
            Some(code.into()),
            false,
            None,
            None,
            None,
            None,
            &grant,
        );
    }

    if sha256_prefixed(proposed_content.as_bytes()) != op.proposed_version {
        return make_records(
            "failed",
            Some("RESOURCE_EDIT_PAYLOAD_CHANGED".into()),
            false,
            None,
            None,
            None,
            None,
            &grant,
        );
    }

    let path_lock = locks.lock_for(&bound.path);
    let _path_guard = path_lock.lock().unwrap_or_else(|e| e.into_inner());

    let mut file = match OpenOptions::new().read(true).write(true).open(&bound.path) {
        Ok(f) => f,
        Err(err) => {
            let (code, outcome) = match err.kind() {
                std::io::ErrorKind::NotFound => ("RESOURCE_EDIT_FILE_NOT_FOUND", "failed"),
                std::io::ErrorKind::PermissionDenied => ("RESOURCE_EDIT_SCOPE_DENIED", "denied"),
                _ => ("RESOURCE_EDIT_IO_UNAVAILABLE", "failed"),
            };
            return make_records(
                outcome,
                Some(code.into()),
                false,
                None,
                None,
                None,
                None,
                &grant,
            );
        }
    };

    let (before_stat, before_bytes, before_text, before_version) =
        match inspect_open_file(&mut file, &bound.path) {
            Ok(v) => v,
            Err((code, outcome)) => {
                return make_records(
                    outcome,
                    Some(code.into()),
                    false,
                    None,
                    None,
                    None,
                    None,
                    &grant,
                );
            }
        };

    if before_version != op.target.base.content_version {
        return make_records(
            "conflict",
            Some("RESOURCE_EDIT_VERSION_CHANGED".into()),
            false,
            Some(before_version),
            Some(before_bytes.len() as u64),
            Some(proposed_content.len() as u64),
            None,
            &grant,
        );
    }

    if before_version == op.proposed_version {
        let diff = bounded_line_diff(&op.target.reference.path, &before_text, proposed_content);
        return make_records(
            "applied",
            Some("no_change".into()),
            false,
            Some(before_version),
            Some(before_bytes.len() as u64),
            Some(proposed_content.len() as u64),
            Some(diff),
            &grant,
        );
    }

    // Perform in-place atomic-sync conditional replace on verified file descriptor.
    let write_res: Result<(), ()> = (|| {
        file.seek(SeekFrom::Start(0)).map_err(|_| ())?;
        file.write_all(proposed_content.as_bytes())
            .map_err(|_| ())?;
        file.set_len(proposed_content.len() as u64)
            .map_err(|_| ())?;
        file.sync_all().map_err(|_| ())?;
        Ok(())
    })();
    if write_res.is_err() {
        return make_records(
            "uncertain",
            Some("RESOURCE_EDIT_WRITE_UNCONFIRMED".into()),
            true,
            None,
            Some(before_bytes.len() as u64),
            Some(proposed_content.len() as u64),
            None,
            &grant,
        );
    }

    let (after_stat, _, _, after_version) = match inspect_open_file(&mut file, &bound.path) {
        Ok(v) => v,
        Err(_) => {
            return make_records(
                "uncertain",
                Some("RESOURCE_EDIT_WRITE_UNCONFIRMED".into()),
                true,
                None,
                Some(before_bytes.len() as u64),
                Some(proposed_content.len() as u64),
                None,
                &grant,
            );
        }
    };

    if file_dev_ino(&before_stat) != file_dev_ino(&after_stat)
        || after_version != op.proposed_version
    {
        return make_records(
            "uncertain",
            Some("RESOURCE_EDIT_WRITE_UNCONFIRMED".into()),
            true,
            Some(after_version),
            Some(before_bytes.len() as u64),
            Some(proposed_content.len() as u64),
            None,
            &grant,
        );
    }

    let diff = bounded_line_diff(&op.target.reference.path, &before_text, proposed_content);
    make_records(
        "applied",
        None,
        true,
        Some(after_version),
        Some(before_bytes.len() as u64),
        Some(proposed_content.len() as u64),
        Some(diff),
        &grant,
    )
}

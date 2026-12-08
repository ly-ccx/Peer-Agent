//! Publish the authoritative Matter specification and worker report files.

use super::*;
use peer_store::{
    MAX_MATTER_ARTIFACT_BYTES, MatterFileError, MatterFiles, WrittenArtifact,
    matter::{MatterArtifactRecord, MatterStore},
};
use std::path::Path;

pub(super) fn validate_artifact_text(text: &str, field: &'static str) -> Result<()> {
    if text.trim().is_empty()
        || text
            .chars()
            .any(|ch| ch.is_control() && !matches!(ch, '\t' | '\n' | '\r'))
        || crate::memory::memory_secret_reason(text).is_some()
        || redact_check_finds_secret(text)
    {
        return Err(invalid());
    }
    let bytes = text.len() as u64;
    if bytes > MAX_MATTER_ARTIFACT_BYTES {
        return Err(MatterError::ArtifactTooLarge {
            field,
            bytes,
            limit: MAX_MATTER_ARTIFACT_BYTES,
        });
    }
    Ok(())
}

/// `redact_shell_output` also appends a preview suffix past 4000 UTF-16 units.
/// Walk shorter windows so a long Matter spec is rejected only when a secret
/// pattern would actually be rewritten.
fn redact_check_finds_secret(text: &str) -> bool {
    const WINDOW: usize = 2_000;
    const OVERLAP: usize = 256;
    let mut rest = text;
    while !rest.is_empty() {
        let window = crate::utf16_slice(rest, WINDOW);
        if window.is_empty() {
            return false;
        }
        if crate::redact_shell_output(window) != window {
            return true;
        }
        if window.len() == rest.len() {
            return false;
        }
        let overlap = utf16_tail_len(window, OVERLAP);
        let step = window.len().saturating_sub(overlap).max(1);
        rest = &rest[step..];
    }
    false
}

fn utf16_tail_len(text: &str, max_units: usize) -> usize {
    let mut units = 0;
    let mut start = text.len();
    for (pos, ch) in text.char_indices().rev() {
        let next = units + ch.len_utf16();
        if next > max_units {
            break;
        }
        units = next;
        start = pos;
    }
    text.len() - start
}

pub(super) fn render_matter_spec(doc: &Value, instruction: &str) -> String {
    let constraints = doc["constraints"]
        .as_array()
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(|item| format!("- {item}"))
                .collect::<Vec<_>>()
                .join("\n")
        })
        .unwrap_or_default();
    format!(
        "# {}\n\n## Goal\n{}\n\n## Constraints\n{}\n\n## Acceptance\n{}\n\n## Instruction\n{}\n",
        doc["title"].as_str().unwrap_or(""),
        doc["goal"].as_str().unwrap_or(""),
        constraints,
        doc["doneMeans"],
        instruction
    )
}

pub(super) fn bounded_handoff_text(full: &str, spec_path: &str) -> String {
    if full.chars().count() <= 3_500 {
        return format!("{full}\n\nspecPath: {spec_path}\n");
    }
    let head: String = full.chars().take(1_200).collect();
    format!(
        "{head}\n\nThe full specification is {chars} characters and continues in `{spec_path}`. Read that file with read_file. This excerpt is not the complete specification.\n",
        chars = full.chars().count()
    )
}

pub(super) fn publish_spec(
    home: &Path,
    scope: &str,
    doc: &Value,
    instruction: &str,
) -> Result<WrittenArtifact> {
    let id = doc["matterId"].as_str().ok_or_else(invalid)?;
    let revision = doc["briefRevision"].as_u64().unwrap_or(1).max(1);
    let markdown = render_matter_spec(doc, instruction);
    validate_artifact_text(&markdown, "spec")?;
    let written = MatterFiles::new(home)
        .write_spec(id, revision, &markdown)
        .map_err(|error| map_file("spec", error))?;
    MatterStore::new(home)
        .register_matter_artifact(
            scope,
            MatterArtifactRecord {
                matter_id: id.to_owned(),
                kind: "spec".into(),
                run_id: String::new(),
                version: i64::try_from(revision).unwrap_or(i64::MAX),
                relative_path: written.relative_path.clone(),
                sha256: written.sha256.clone(),
                bytes: i64::try_from(written.bytes).unwrap_or(i64::MAX),
                created_at: crate::now_iso(),
            },
        )
        .map_err(MatterError::from)?;
    Ok(written)
}

/// The Matter run directory is the supervisor session. A plan stores that id
/// on `sessionId`; older callers also copied it under `delegationOrigin`.
pub(crate) fn canonical_matter_run_id(plan: &Value) -> Option<&str> {
    plan["sessionId"]
        .as_str()
        .filter(|id| !id.is_empty())
        .or_else(|| plan["delegationOrigin"]["sessionId"].as_str())
        .filter(|id| !id.is_empty())
}

pub(crate) fn record_worker_delivery(home: &Path, plan: &mut Value, output: &str) {
    let matter_id = plan["delegationOrigin"]["matterId"]
        .as_str()
        .filter(|id| !id.is_empty())
        .map(str::to_owned);
    let run_id = canonical_matter_run_id(plan).map(str::to_owned);
    let (Some(matter_id), Some(run_id)) = (matter_id, run_id) else {
        return;
    };
    let scope = plan["workspaceId"]
        .as_str()
        .filter(|id| !id.is_empty())
        .or_else(|| plan["delegationOrigin"]["workspaceId"].as_str())
        .filter(|id| !id.is_empty())
        .map(str::to_owned);
    let files = MatterFiles::new(home);
    let version = plan["delegationOrigin"]["reportVersion"]
        .as_u64()
        .unwrap_or(0)
        .saturating_add(1);
    match files.write_run_report(&matter_id, &run_id, version, output) {
        Ok(written) => {
            plan["delegationOrigin"]["reportPath"] = json!(written.relative_path);
            plan["delegationOrigin"]["reportBytes"] = json!(written.bytes);
            plan["delegationOrigin"]["reportVersion"] = json!(version);
            if let Some(origin) = plan["delegationOrigin"].as_object_mut() {
                origin.remove("reportError");
            }
            if let Some(scope) = scope.as_deref()
                && let Err(error) = register_written(
                    home, scope, &matter_id, &run_id, "report", version, &written,
                )
            {
                plan["delegationOrigin"]["reportRegisterError"] = json!(error);
            }
        }
        Err(error) => {
            plan["delegationOrigin"]["reportError"] = json!(error.to_string());
        }
    }
    let base = plan["deliveryBinding"]["baselineCommit"]
        .as_str()
        .unwrap_or("");
    let diff = match plan["deliveryBinding"]["worktreePath"].as_str() {
        Some(path) if !base.is_empty() => crate::worktree::GoalWorktreeAdapter::new(home, None)
            .collect_structured_diff(Path::new(path), base),
        _ => crate::worktree::StructuredWorktreeDiff::unavailable(base, "no_worktree"),
    };
    if let Ok(body) = serde_json::to_string(&diff) {
        match files.write_run_diff(&matter_id, &run_id, &body) {
            Ok(written) => {
                plan["delegationOrigin"]["diffPath"] = json!(written.relative_path);
                plan["delegationOrigin"]["diffSummary"] = json!({
                    "diffStatus": diff.diff_status,
                    "filesChanged": diff.files_changed,
                    "insertions": diff.insertions,
                    "deletions": diff.deletions,
                    "truncated": diff.truncated,
                    "diffPath": written.relative_path,
                });
                if let Some(scope) = scope.as_deref()
                    && let Err(error) = register_written(
                        home, scope, &matter_id, &run_id, "diff", version, &written,
                    )
                {
                    plan["delegationOrigin"]["diffRegisterError"] = json!(error);
                }
            }
            Err(error) => {
                plan["delegationOrigin"]["diffError"] = json!(error.to_string());
            }
        }
    }
}

pub(crate) fn hydrate_worker_output(home: &Path, plan: &Value, fallback: &str) -> HydratedReport {
    let path = plan["delegationOrigin"]["reportPath"]
        .as_str()
        .map(str::to_owned);
    let diff_path = plan["delegationOrigin"]["diffPath"]
        .as_str()
        .map(str::to_owned);
    let diff_summary = plan["delegationOrigin"]
        .get("diffSummary")
        .filter(|value| !value.is_null())
        .cloned();
    let matter_id = plan["delegationOrigin"]["matterId"].as_str();
    if let (Some(matter_id), Some(relative)) = (matter_id, path.as_deref())
        && let Ok(slice) = MatterFiles::new(home).read_artifact_slice(
            matter_id,
            relative,
            0,
            MAX_MATTER_ARTIFACT_BYTES,
        )
        && slice.bytes.len() as u64 == slice.total_bytes
        && let Ok(text) = String::from_utf8(slice.bytes)
    {
        return HydratedReport {
            worker_output: text,
            report_path: path,
            report_bytes: Some(slice.total_bytes),
            diff_path,
            diff_summary,
        };
    }
    HydratedReport {
        worker_output: fallback.to_owned(),
        report_path: path,
        report_bytes: plan["delegationOrigin"]["reportBytes"].as_u64(),
        diff_path,
        diff_summary,
    }
}

pub(crate) struct HydratedReport {
    pub worker_output: String,
    pub report_path: Option<String>,
    pub report_bytes: Option<u64>,
    pub diff_path: Option<String>,
    pub diff_summary: Option<Value>,
}

pub(crate) fn page_report(full: &str, offset: u64, max_chars: u64) -> (String, u64, bool) {
    let max_chars = max_chars.clamp(1, 32_000);
    let total = full.chars().count() as u64;
    let text: String = full
        .chars()
        .skip(usize::try_from(offset).unwrap_or(usize::MAX))
        .take(usize::try_from(max_chars).unwrap_or(8_000))
        .collect();
    let shown = text.chars().count() as u64;
    (text, total, offset.saturating_add(shown) < total)
}

fn register_written(
    home: &Path,
    scope: &str,
    matter_id: &str,
    run_id: &str,
    kind: &str,
    version: u64,
    written: &WrittenArtifact,
) -> std::result::Result<(), String> {
    MatterStore::new(home)
        .register_matter_artifact(
            scope,
            MatterArtifactRecord {
                matter_id: matter_id.to_owned(),
                kind: kind.to_owned(),
                run_id: run_id.to_owned(),
                version: i64::try_from(version).unwrap_or(i64::MAX),
                relative_path: written.relative_path.clone(),
                sha256: written.sha256.clone(),
                bytes: i64::try_from(written.bytes).unwrap_or(i64::MAX),
                created_at: crate::now_iso(),
            },
        )
        .map(|_| ())
        .map_err(|error| format!("{error:?}"))
}

fn map_file(field: &'static str, error: MatterFileError) -> MatterError {
    match error {
        MatterFileError::TooLarge { bytes, limit } => MatterError::ArtifactTooLarge {
            field,
            bytes,
            limit,
        },
        MatterFileError::Secret(_) => invalid(),
        _ => MatterError::Rejected("MATTER_FILE_REJECTED"),
    }
}

//! Fail-open, secret-redacted host execution diagnostics (`diagnostics.jsonl`).
//!
//! Never depends on SQLite transactions or evidence persistence locks: even when
//! a database write or receipt settlement fails, the original execution error
//! chain (`operation_id`, `stage`, `error_code`, `exit_code`, `redacted_cause`,
//! `retryable`, `actionable_hint`) is preserved on disk via append-only JSONL.

use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    fs::{self, OpenOptions},
    io::Write,
    path::{Path, PathBuf},
    sync::LazyLock,
};

const MAX_WORKSPACE_LOG_BYTES: u64 = 512 * 1024;
const MAX_CAUSE_CHARS: usize = 3072;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiagnosticRecord {
    pub ts: String,
    pub workspace_id: String,
    pub operation_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub matter_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_id: Option<String>,
    pub tool: String,
    pub stage: String,
    pub error_code: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i32>,
    pub redacted_cause: String,
    pub retryable: bool,
    pub actionable_hint: String,
}

impl DiagnosticRecord {
    pub fn sanitized(&self) -> Self {
        Self {
            ts: if self.ts.trim().is_empty() {
                now_rfc3339()
            } else {
                self.ts.clone()
            },
            workspace_id: self.workspace_id.clone(),
            operation_id: redact_diagnostic_text(&self.operation_id),
            matter_id: self.matter_id.clone(),
            run_id: self.run_id.clone(),
            tool: redact_diagnostic_text(&self.tool),
            stage: redact_diagnostic_text(&self.stage),
            error_code: redact_diagnostic_text(&self.error_code),
            exit_code: self.exit_code,
            redacted_cause: redact_diagnostic_text(&self.redacted_cause),
            retryable: self.retryable,
            actionable_hint: redact_diagnostic_text(&self.actionable_hint),
        }
    }
}

/// Strictly scrubs API keys, tokens, credentials, and private key blocks from
/// diagnostic messages while preserving technical error chains, stages, exit
/// codes, and Git stderr.
pub fn redact_diagnostic_text(raw: &str) -> String {
    static SHORT_SK: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)\bsk-(?:test|live|proj|ant|user|org|svc)-[A-Za-z0-9_-]{6,}")
            .expect("short sk redaction regex")
    });
    static GENERIC_SK: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)\bsk-[A-Za-z0-9_-]{12,}").expect("generic sk redaction regex")
    });
    static TOKEN_KV: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r"(?i)\b([A-Za-z0-9_]*(?:api[_-]?key|access[_-]?token|auth[_-]?token|bearer|secret|password)\s*[:=]\s*)([^\s,;'\x22`]+)",
        )
        .expect("token kv redaction regex")
    });

    let first = crate::memory_markdown::redact_credential_text(raw);
    let second = SHORT_SK.replace_all(&first, "[REDACTED]");
    let third = GENERIC_SK.replace_all(&second, "[REDACTED]");
    let fourth = TOKEN_KV.replace_all(&third, "${1}[REDACTED]");
    let normalized = fourth
        .replace("[REDACTED_API_KEY]", "[REDACTED]")
        .replace("[REDACTED_AWS_KEY]", "[REDACTED]")
        .replace("[REDACTED_TOKEN]", "[REDACTED]");
    if normalized.chars().count() > MAX_CAUSE_CHARS {
        let mut out: String = normalized.chars().take(MAX_CAUSE_CHARS).collect();
        out.push('…');
        out
    } else {
        normalized
    }
}

/// Use the run's bound directory only. Missing metadata, conflicting locations
/// and an unreadable directory are not evidence of a deleted worktree.
pub(super) fn worktree_exists(resource: &Value, isolation: &str) -> Option<bool> {
    if isolation != "worktree" {
        return None;
    }
    let binding = &resource["deliveryBinding"];
    let mut path = None;
    for value in [
        &binding["worktreePath"],
        &binding["executionRoot"],
        &resource["git"]["worktreePath"],
        &resource["worktreePath"],
        &resource["executionRoot"],
    ] {
        if value.is_null() {
            continue;
        }
        let candidate = Path::new(value.as_str()?);
        if !candidate.is_absolute() || path.is_some_and(|p| p != candidate) {
            return None;
        }
        path = Some(candidate);
    }
    match fs::symlink_metadata(path?) {
        Ok(meta) if meta.is_symlink() => None,
        Ok(meta) => Some(meta.is_dir()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Some(false),
        Err(_) => None,
    }
}

/// Recursively redacts every string value inside a JSON payload.
pub fn redact_json_value(value: Value) -> Value {
    match value {
        Value::String(s) => Value::String(redact_diagnostic_text(&s)),
        Value::Array(items) => Value::Array(items.into_iter().map(redact_json_value).collect()),
        Value::Object(map) => Value::Object(
            map.into_iter()
                .map(|(k, v)| (k, redact_json_value(v)))
                .collect(),
        ),
        other => other,
    }
}

fn is_safe_segment(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 160
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
        && value != "."
        && value != ".."
}

pub fn run_diagnostics_path(data_home: &Path, matter_id: &str, run_id: &str) -> Option<PathBuf> {
    if !is_safe_segment(matter_id) || !is_safe_segment(run_id) {
        return None;
    }
    Some(
        data_home
            .join("project-runtime")
            .join("matters")
            .join(matter_id)
            .join("runs")
            .join(run_id)
            .join("diagnostics.jsonl"),
    )
}

pub fn workspace_diagnostics_path(data_home: &Path, workspace_id: &str) -> Option<PathBuf> {
    if !is_safe_segment(workspace_id) {
        return None;
    }
    Some(
        data_home
            .join("project-runtime")
            .join(workspace_id)
            .join("diagnostics.jsonl"),
    )
}

pub fn now_rfc3339() -> String {
    time::OffsetDateTime::now_utc()
        .format(&time::format_description::well_known::Rfc3339)
        .unwrap_or_else(|_| "1970-01-01T00:00:00Z".into())
}

fn append_line_fail_open(path: &Path, line: &str, rotate_bytes: Option<u64>) {
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    if let Some(max_bytes) = rotate_bytes
        && fs::metadata(path).is_ok_and(|meta| meta.len() >= max_bytes)
    {
        let rotated = PathBuf::from(format!("{}.1", path.to_string_lossy()));
        let _ = fs::rename(path, rotated);
    }
    if let Ok(mut file) = OpenOptions::new().create(true).append(true).open(path) {
        let _ = writeln!(file, "{line}");
        let _ = file.flush();
    }
}

/// Fail-open append of a redacted diagnostic record to both the run-scoped
/// `matters/<matter_id>/runs/<run_id>/diagnostics.jsonl` (when known) and the
/// workspace-scoped ring log `<workspace_id>/diagnostics.jsonl`.
pub fn append_fail_open(data_home: &Path, record: &DiagnosticRecord) {
    let clean = record.sanitized();
    let Ok(line) = serde_json::to_string(&clean) else {
        return;
    };
    if let (Some(matter_id), Some(run_id)) = (clean.matter_id.as_deref(), clean.run_id.as_deref())
        && let Some(run_path) = run_diagnostics_path(data_home, matter_id, run_id)
    {
        append_line_fail_open(&run_path, &line, None);
    }
    if let Some(ws_path) = workspace_diagnostics_path(data_home, &clean.workspace_id) {
        append_line_fail_open(&ws_path, &line, Some(MAX_WORKSPACE_LOG_BYTES));
    }
}

fn read_jsonl_tail(path: &Path, limit: usize) -> Vec<DiagnosticRecord> {
    if limit == 0 {
        return Vec::new();
    }
    let Ok(text) = fs::read_to_string(path) else {
        return Vec::new();
    };
    let mut rows: Vec<DiagnosticRecord> = text
        .lines()
        .filter_map(|line| {
            let trimmed = line.trim();
            if trimmed.is_empty() {
                return None;
            }
            serde_json::from_str::<DiagnosticRecord>(trimmed)
                .ok()
                .map(|r| r.sanitized())
        })
        .collect();
    if rows.len() > limit {
        rows = rows.split_off(rows.len() - limit);
    }
    rows
}

pub fn read_run_diagnostics(
    data_home: &Path,
    matter_id: &str,
    run_id: &str,
    limit: usize,
) -> Vec<DiagnosticRecord> {
    let Some(path) = run_diagnostics_path(data_home, matter_id, run_id) else {
        return Vec::new();
    };
    read_jsonl_tail(&path, limit)
}

pub fn read_workspace_diagnostics(
    data_home: &Path,
    workspace_id: &str,
    limit: usize,
) -> Vec<DiagnosticRecord> {
    let Some(path) = workspace_diagnostics_path(data_home, workspace_id) else {
        return Vec::new();
    };
    read_jsonl_tail(&path, limit)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn worktree_snapshot_reads_bound_and_legacy_paths_without_guessing() {
        use serde_json::json;
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let check = |value: Value| worktree_exists(&value, "worktree");
        let bound = json!({"deliveryBinding":{"worktreePath":root, "executionRoot":root}});
        assert_eq!(check(bound.clone()), Some(true));
        assert_eq!(worktree_exists(&bound, "none"), None);
        assert_eq!(check(json!({"git":{"worktreePath":root}})), Some(true));
        assert_eq!(check(json!({"executionRoot":root})), Some(true));
        let absent = root.join("removed");
        assert_eq!(check(json!({"worktreePath":absent})), Some(false));
        assert_eq!(
            check(json!({"deliveryBinding":{"worktreePath":root},"git":{"worktreePath":absent}})),
            None
        );
        assert_eq!(check(json!({"worktreePath":"."})), None);
        assert_eq!(check(json!({})), None);
    }

    #[test]
    fn redacts_api_keys_and_tokens_while_preserving_git_stderr() {
        let raw = "fatal: failed with Authorization: Bearer eyJhbGciOi.secret and key=sk-test-secret123456 on branch PeerAgent/task/demo";
        let clean = redact_diagnostic_text(raw);
        assert!(!clean.contains("sk-test-secret123456"), "{clean}");
        assert!(!clean.contains("eyJhbGciOi"), "{clean}");
        assert!(clean.contains("[REDACTED]"), "{clean}");
        assert!(clean.contains("PeerAgent/task/demo"), "{clean}");
    }

    #[test]
    fn fail_open_writes_both_run_and_workspace_jsonl() {
        let dir = tempfile::tempdir().unwrap();
        let rec = DiagnosticRecord {
            ts: now_rfc3339(),
            workspace_id: "ws-demo".into(),
            operation_id: "op-123".into(),
            matter_id: Some("matter-89".into()),
            run_id: Some("run-89".into()),
            tool: "commit_task_changes".into(),
            stage: "git_stage".into(),
            error_code: "worktree_git_candidate_unavailable".into(),
            exit_code: Some(128),
            redacted_cause: "fatal: token sk-test-secret123456 failed".into(),
            retryable: false,
            actionable_hint: "Check git status before retrying.".into(),
        };
        append_fail_open(dir.path(), &rec);
        let run_rows = read_run_diagnostics(dir.path(), "matter-89", "run-89", 10);
        assert_eq!(run_rows.len(), 1);
        assert_eq!(run_rows[0].operation_id, "op-123");
        assert_eq!(run_rows[0].exit_code, Some(128));
        assert!(!run_rows[0].redacted_cause.contains("sk-test-secret123456"));
        assert!(run_rows[0].redacted_cause.contains("[REDACTED]"));
        let ws_rows = read_workspace_diagnostics(dir.path(), "ws-demo", 10);
        assert_eq!(ws_rows.len(), 1);
    }
}

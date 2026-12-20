//! Rotating local obligation audit log (`<dataHome>/logs/obligation.log`).
//!
//! Replaces `apps/desktop/electron/main/host-runtime/project-agent/obligation-log.mjs`
//! so Electron Main never writes obligation diagnostics to disk (ADR 165 Wave 2B).
//! Names, ids, and refusal codes only — tool arguments and file contents stay out.

use peer_project_agent::now_iso;
use serde_json::{Map, Value};
use std::{
    fs::{self, OpenOptions},
    io::Write,
    path::{Path, PathBuf},
    sync::Mutex,
};

const MAX_BYTES: u64 = 256 * 1024;
const KEEP_ROTATED: usize = 3;
const MAX_LINE_CHARS: usize = 2000;

static LOG_LOCK: Mutex<()> = Mutex::new(());

fn log_path(data_home: &Path) -> PathBuf {
    data_home.join("logs").join("obligation.log")
}

fn compact_value(value: &Value) -> Option<Value> {
    match value {
        Value::String(s) => Some(Value::String(s.chars().take(200).collect())),
        Value::Number(_) | Value::Bool(_) | Value::Null => Some(value.clone()),
        Value::Array(items) if items.iter().all(Value::is_string) => {
            let trimmed: Vec<Value> = items
                .iter()
                .take(40)
                .filter_map(Value::as_str)
                .map(|item| Value::String(item.chars().take(80).collect()))
                .collect();
            Some(Value::Array(trimmed))
        }
        _ => None,
    }
}

fn rotate_log_file(file: &Path, keep: usize) {
    let base = file.to_string_lossy();
    let _ = fs::remove_file(format!("{base}.{keep}"));
    for idx in (1..keep).rev() {
        let _ = fs::rename(format!("{base}.{idx}"), format!("{base}.{}", idx + 1));
    }
    let _ = fs::rename(file, format!("{base}.1"));
}

/// Best-effort append to `<dataHome>/logs/obligation.log` with 256 KiB rotation.
/// Canonical audit records remain in the coordination journal; errors are non-fatal.
pub(crate) fn append_obligation_log(data_home: &Path, record: &Value) {
    let Some(obj) = record.as_object() else {
        return;
    };
    if obj.get("event").and_then(Value::as_str) == Some("list")
        && obj.get("raw").and_then(Value::as_u64) == Some(0)
        && obj.get("count").and_then(Value::as_u64) == Some(0)
        && obj
            .get("reason")
            .and_then(Value::as_array)
            .is_none_or(Vec::is_empty)
        && obj.get("code").is_none_or(Value::is_null)
    {
        return;
    }

    let mut body = Map::new();
    body.insert("at".to_owned(), Value::String(now_iso()));
    for (k, v) in obj {
        if let Some(safe) = compact_value(v) {
            body.insert(k.clone(), safe);
        }
    }

    let Ok(serialized) = serde_json::to_string(&Value::Object(body)) else {
        return;
    };
    let mut line: String = serialized
        .chars()
        .map(|c| if c == '\r' || c == '\n' { ' ' } else { c })
        .take(MAX_LINE_CHARS)
        .collect();
    line.push('\n');

    let file = log_path(data_home);
    let _guard = LOG_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(parent) = file.parent()
        && fs::create_dir_all(parent).is_err()
    {
        return;
    }
    let current_size = fs::metadata(&file).map(|m| m.len()).unwrap_or(0);
    if current_size > 0 && current_size.saturating_add(line.len() as u64) > MAX_BYTES {
        rotate_log_file(&file, KEEP_ROTATED);
    }
    if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(&file) {
        let _ = f.write_all(line.as_bytes());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn empty_obligation_list_skips_disk_writes_while_failures_and_state_changes_are_retained() {
        let home = tempfile::tempdir().unwrap();
        let file = log_path(home.path());
        let empty = json!({ "event": "list", "raw": 0, "count": 0, "reason": [], "code": null });
        for _ in 0..10 {
            append_obligation_log(home.path(), &empty);
        }
        assert!(
            !file.exists(),
            "empty obligation list must skip disk writes"
        );

        append_obligation_log(
            home.path(),
            &json!({ "event": "list", "raw": 0, "count": 0, "reason": [], "code": "coordination_unavailable" }),
        );
        append_obligation_log(
            home.path(),
            &json!({ "event": "confirm", "status": "confirmed" }),
        );

        let rows: Vec<Value> = fs::read_to_string(&file)
            .unwrap()
            .lines()
            .filter(|l| !l.trim().is_empty())
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0]["event"], "list");
        assert_eq!(rows[0]["code"], "coordination_unavailable");
        assert_eq!(rows[1]["event"], "confirm");
        assert_eq!(rows[1]["status"], "confirmed");
    }
}

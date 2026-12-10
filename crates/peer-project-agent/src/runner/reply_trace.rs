use super::{memory_secret_reason, tool_preview};
use peer_protocol::reply_trace::{ReplyTraceSummary, ReplyTraceTool, WorkReplyTrace};
use serde_json::Value;
use std::path::Path;

fn first_text<'a>(value: &'a Value, keys: &[&str]) -> Option<&'a str> {
    keys.iter().find_map(|key| {
        value[*key]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
    })
}

fn clean(text: &str) -> Option<String> {
    let redacted = tool_preview::summary(text);
    (!redacted.is_empty() && memory_secret_reason(&redacted).is_none()).then_some(redacted)
}

fn has_absolute_drive(path: &str) -> bool {
    matches!(path.as_bytes(), [drive, b':', b'/', ..] if drive.is_ascii_alphabetic())
}

fn trace_path(path: &str) -> String {
    let normalized = path.replace('\\', "/");
    let drive_path = normalized.strip_prefix("//?/").unwrap_or(&normalized);
    if has_absolute_drive(drive_path) {
        return format!(
            "{}{}",
            drive_path[..1].to_ascii_uppercase(),
            &drive_path[1..]
        );
    }
    normalized
}

fn relative_to<'a>(path: &'a str, root: &Path) -> Option<&'a str> {
    let root = trace_path(root.to_str()?);
    // Trace arguments can use a path syntax unrelated to the host OS.
    let is_absolute = |s: &str| s.starts_with('/') || has_absolute_drive(s);
    if !is_absolute(&root) || !is_absolute(path) {
        return None;
    }
    let root = root.trim_end_matches('/');
    let suffix = path.strip_prefix(root)?;
    if suffix.is_empty() {
        Some(suffix)
    } else {
        suffix
            .strip_prefix('/')
            .map(|tail| tail.trim_start_matches('/'))
    }
}

fn relative(path: &str, workspace: &Path, data: &Path) -> String {
    let normalized = trace_path(path);
    if let Some(relative) = relative_to(&normalized, data) {
        return format!(".peer-agent/{relative}");
    }
    if let Some(relative) = relative_to(&normalized, workspace) {
        return if relative.is_empty() { "." } else { relative }.to_owned();
    }
    normalized.split_once("/.peer-agent/").map_or_else(
        || path.to_owned(),
        |(_, tail)| format!(".peer-agent/{tail}"),
    )
}

pub(super) fn tool(name: &str, args: &Value, workspace: &Path, data: &Path) -> ReplyTraceTool {
    let verb = match name {
        "bash" | "shell" | "run_command" | "exec_command" => "bash",
        "read_file" | "read_files" | "view_image" | "read_image" | "analyze_image" => "read",
        "edit_file" | "apply_patch" => "edit",
        "write_file" => "write",
        "grep_search" | "search_files" | "search_text" | "rg" | "grep" => "grep",
        "glob" | "glob_files" => "glob",
        "spawn_session" => "spawn",
        "cancel_session" => "cancel",
        name if name.contains("_matter") => "matter",
        name if name.starts_with("browser_") => "browser",
        name if name.starts_with("mcp__") => "mcp",
        _ => name,
    };
    let command_preview = (verb == "bash")
        .then(|| first_text(args, &["command", "cmd", "script"]))
        .flatten()
        .and_then(|command| {
            let line = command
                .lines()
                .map(str::trim)
                .find(|line| !line.is_empty())?;
            let command = if line.starts_with("cd ") {
                line.split_once(" && ")
                    .map_or(line, |(_, rest)| rest.trim())
            } else {
                line
            };
            clean(command)
        });
    let target = match verb {
        "bash" | "post_reply" => None,
        "read" | "edit" | "write" | "glob" | "list_files" | "list_directory" => first_text(
            args,
            &[
                "path",
                "file",
                "filePath",
                "file_path",
                "directory",
                "pattern",
            ],
        )
        .or_else(|| args["paths"].get(0).and_then(Value::as_str))
        .map(|path| {
            let path = relative(path, workspace, data);
            let start = ["startLine", "start_line", "offset", "line"]
                .into_iter()
                .find_map(|key| args[key].as_u64());
            let end = ["endLine", "end_line"]
                .into_iter()
                .find_map(|key| args[key].as_u64());
            match (start, end) {
                (Some(start), Some(end)) if start != end => format!("{path}:{start}-{end}"),
                (Some(start), _) => format!("{path}:{start}"),
                _ => path,
            }
        }),
        "grep" | "search_conversation" | "web_search" => {
            first_text(args, &["query", "pattern", "text"])
                .map(|query| format!("{query:?}"))
                .or_else(|| {
                    first_text(args, &["path", "directory"])
                        .map(|path| relative(path, workspace, data))
                })
        }
        "browser" | "mcp" | "web_fetch" => first_text(
            args,
            &["url", "ref", "query", "id", "issueId", "name", "path"],
        )
        .map(|target| {
            if let Some((_, target)) = target.split_once("://") {
                let bounded = target.split(['?', '#']).next().unwrap_or_default();
                let (authority, path) = bounded.split_once('/').unwrap_or((bounded, ""));
                let host = authority.rsplit('@').next().unwrap_or_default();
                return if path.is_empty() {
                    host.to_owned()
                } else {
                    format!("{host}/{path}")
                };
            }
            target.to_owned()
        }),
        _ => first_text(args, &["title"])
            .or_else(|| first_text(&args["brief"], &["title"]))
            .or_else(|| first_text(&args["run"], &["title"]))
            .map(|title| format!("title={title:?}"))
            .or_else(|| {
                first_text(
                    args,
                    &[
                        "operation",
                        "query",
                        "path",
                        "matterId",
                        "matter_id",
                        "sessionId",
                        "session_id",
                        "id",
                    ],
                )
                .map(|target| relative(target, workspace, data))
            }),
    };
    ReplyTraceTool {
        verb: verb.to_owned(),
        command_preview,
        target_summary: target
            .and_then(|target| clean(&target.split_whitespace().collect::<Vec<_>>().join(" "))),
        ..ReplyTraceTool::default()
    }
}

pub(super) fn complete(trace: &mut ReplyTraceTool, output: &Value, successful: bool) {
    trace.status = Some(if successful { "done" } else { "failed" }.into());
    let nested = output.get("output").filter(|v| v.is_object());
    let records = nested.into_iter().chain(std::iter::once(output));
    for row in records {
        if successful {
            if trace.verb == "grep" {
                trace.match_count = trace.match_count.or_else(|| {
                    ["matchCount", "totalMatches", "count"]
                        .into_iter()
                        .find_map(|key| row[key].as_u64())
                        .or_else(|| {
                            row["matches"]
                                .as_array()
                                .map(|matches| matches.len() as u64)
                        })
                });
            }
            continue;
        }
        let error = &row["error"];
        let exit = ["exitCode", "exit_code", "code"]
            .into_iter()
            .find_map(|key| row[key].as_i64())
            .filter(|code| *code != 0);
        trace.error_code = trace.error_code.take().or_else(|| {
            first_text(error, &["reasonCode", "code"])
                .or_else(|| {
                    first_text(row, &["code", "errorCode"]).filter(|code| *code != "tool_failed")
                })
                .or_else(|| {
                    error.as_str().filter(|s| {
                        s.contains('_')
                            && s.bytes()
                                .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_')
                    })
                })
                .and_then(clean)
                .or_else(|| exit.map(|code| format!("exit {code}")))
                .or_else(|| {
                    error
                        .as_str()
                        .filter(|s| s.contains('_') && *s != "tool_failed")
                        .and_then(clean)
                })
        });
        trace.error_summary = trace.error_summary.take().or_else(|| {
            first_text(error, &["message", "detail", "reason"])
                .or_else(|| first_text(row, &["stderr", "message", "reason", "detail"]))
                .or_else(|| error.as_str())
                .and_then(|text| text.lines().map(str::trim).find(|line| !line.is_empty()))
                .and_then(clean)
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn trace_paths_are_relative_across_host_path_syntaxes() {
        let cases = [
            ("/repo/x", "/repo/x/crates/lib.rs:412", "crates/lib.rs:412"),
            (
                r"C:\repo\x",
                r"C:\repo\x\crates\lib.rs:412",
                "crates/lib.rs:412",
            ),
            (
                r"C:/repo\x/",
                r"c:\repo/x\crates/lib.rs:412",
                "crates/lib.rs:412",
            ),
            (
                r"\\?\C:\repo\x",
                r"C:\repo\x\crates\lib.rs:412",
                "crates/lib.rs:412",
            ),
            ("/repo/x", r"/repo\x/crates\lib.rs:412", "crates/lib.rs:412"),
            ("/repo/x", "/repo/xyz/lib.rs:412", "/repo/xyz/lib.rs:412"),
            (
                r"C:\repo\x",
                r"D:\repo\x\lib.rs:412",
                r"D:\repo\x\lib.rs:412",
            ),
            ("C:/", "C:/lib.rs:412", "lib.rs:412"),
            ("C:/", "C:", "C:"),
            ("repo/x", "repo/x/crates/lib.rs", "repo/x/crates/lib.rs"),
            ("/repo/x", "/repo/x", "."),
        ];
        for (root, path, expected) in cases {
            assert_eq!(relative(path, Path::new(root), Path::new("")), expected);
        }
        assert_eq!(
            relative(
                r"C:\repo\x\.peer-agent\logs/trace.jsonl",
                Path::new("C:/repo/x"),
                Path::new("C:/repo/x/.peer-agent"),
            ),
            ".peer-agent/logs/trace.jsonl",
        );
    }

    #[test]
    fn extracts_commands_paths_and_structured_errors_after_redaction() {
        let workspace = Path::new("/repo/x");
        let data = Path::new("/Users/admin/.peer-agent");
        let bash = tool(
            "bash",
            &json!({"command":"\ncd '/repo/x' && git status\ngit diff"}),
            workspace,
            data,
        );
        assert_eq!(bash.command_preview.as_deref(), Some("git status"));
        let read = tool(
            "read_file",
            &json!({"path":"/repo/x/crates/lib.rs","startLine":412}),
            workspace,
            data,
        );
        assert_eq!(read.target_summary.as_deref(), Some("crates/lib.rs:412"));
        let read = tool(
            "read_file",
            &json!({"path":"/Users/admin/.peer-agent/inbox.jsonl"}),
            workspace,
            data,
        );
        assert_eq!(
            read.target_summary.as_deref(),
            Some(".peer-agent/inbox.jsonl")
        );
        let mut spawn = tool(
            "spawn_session",
            &json!({"title":"核对项目说明"}),
            workspace,
            data,
        );
        complete(
            &mut spawn,
            &json!({"error":{"code":"MATTER_REQUIRED","message":"missing owner\nprivate_reasoning"}}),
            false,
        );
        assert_eq!(spawn.error_code.as_deref(), Some("MATTER_REQUIRED"));
        assert_eq!(spawn.error_summary.as_deref(), Some("missing owner"));
        let mut bash = bash;
        complete(
            &mut bash,
            &json!({"exitCode":128,"stderr":"fatal: Bearer synthetic123456"}),
            false,
        );
        assert_eq!(bash.error_code.as_deref(), Some("exit 128"));
        assert!(!bash.error_summary.unwrap_or_default().contains("synthetic"));
    }
}

#[derive(Default)]
pub(super) struct ModelTrace {
    pub(super) spans: Vec<peer_protocol::reply_trace::ReplyTraceModelSpan>,
    text_bytes: usize,
    narration_suppressed: bool,
}

impl ModelTrace {
    pub(super) fn observe(&mut self, started: i64, duration: u64, failed: bool) {
        if self.spans.len() < 100 {
            self.spans
                .push(peer_protocol::reply_trace::ReplyTraceModelSpan {
                    id: None,
                    timing_source: None,
                    started_at_ms: started,
                    ended_at_ms: Some(started.saturating_add(duration as i64)),
                    in_progress: false,
                    duration_ms: duration,
                    failed,
                    text: None,
                });
        }
    }

    pub(super) fn suppress_narration(&mut self) {
        self.narration_suppressed = true;
        clear_model_text(&mut self.spans);
    }

    pub(super) fn narration(&mut self, index: usize, text: &str) {
        let available = 8_000usize.saturating_sub(self.text_bytes);
        if self.narration_suppressed || available == 0 || super::has_literal_tool_call_syntax(text)
        {
            return;
        }
        let visible = super::parse_quiet_reply(text).leading_text;
        let clipped = tool_preview::reply_draft(visible.trim());
        let clipped = super::clip_utf8_bytes(&clipped, available);
        if let Some(span) = self.spans.get_mut(index)
            && !clipped.is_empty()
            && !span.failed
        {
            self.text_bytes += clipped.len();
            span.text = Some(clipped.to_owned());
        }
    }
}

pub(super) fn clear_model_text(spans: &mut [peer_protocol::reply_trace::ReplyTraceModelSpan]) {
    for span in spans {
        span.text = None;
    }
}

pub(super) fn totals(model: &ModelTrace, rounds: &[Value], duration: i64) -> ReplyTraceSummary {
    let mut count = 0;
    let mut failed = 0;
    let mut tool_ms = 0;
    for call in rounds
        .iter()
        .flat_map(|round| round["toolCalls"].as_array().into_iter().flatten())
    {
        if call["name"] == "post_reply" {
            continue;
        }
        count += 1;
        failed += usize::from(
            call["trace"]["errorCode"].is_string()
                || call["trace"]["errorSummary"].is_string()
                || call["trace"]["status"] != "done"
                || call["dispatchOutcome"] == "unknown",
        );
        tool_ms += call["durationMs"].as_u64().unwrap_or(0);
    }
    ReplyTraceSummary {
        steps: count,
        failures: failed,
        total_duration_ms: duration,
        tool_duration_ms: tool_ms,
        model_duration_ms: (!model.spans.is_empty())
            .then(|| model.spans.iter().map(|span| span.duration_ms).sum()),
    }
}

pub(super) fn settle_work_slice(
    prior: Option<&WorkReplyTrace>,
    summary: ReplyTraceSummary,
    started_at: &str,
    finished_at: &str,
    previous_turn_id: Option<String>,
) -> WorkReplyTrace {
    let Some(prior) = prior else {
        return WorkReplyTrace {
            started_at: started_at.to_owned(),
            summary,
            previous_turn_id,
        };
    };
    let previous = &prior.summary;
    let total_duration_ms = crate::parse_iso_ms(&prior.started_at)
        .zip(crate::parse_iso_ms(finished_at))
        .map_or(
            previous
                .total_duration_ms
                .saturating_add(summary.total_duration_ms),
            |(start, end)| end.saturating_sub(start).max(previous.total_duration_ms),
        );
    WorkReplyTrace {
        started_at: prior.started_at.clone(),
        summary: ReplyTraceSummary {
            steps: previous.steps.saturating_add(summary.steps),
            failures: previous.failures.saturating_add(summary.failures),
            total_duration_ms,
            tool_duration_ms: previous
                .tool_duration_ms
                .saturating_add(summary.tool_duration_ms),
            model_duration_ms: match (previous.model_duration_ms, summary.model_duration_ms) {
                (None, None) => None,
                (a, b) => Some(a.unwrap_or_default().saturating_add(b.unwrap_or_default())),
            },
        },
        previous_turn_id,
    }
}

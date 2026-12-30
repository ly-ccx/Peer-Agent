use crate::rpc::{QuietStepItem, QuietStepStatus};
use serde_json::Value;

fn summary(s: &Value) -> String {
    let tool = s["tool"].as_str().unwrap_or_default();
    let a = &s["args"];
    let name = s["displayName"]
        .as_str()
        .filter(|x| !x.is_empty())
        .unwrap_or(tool);
    let arg = ["command", "path", "pattern", "query", "action", "summary"]
        .iter()
        .find_map(|k| a[*k].as_str())
        .unwrap_or("");
    let name = match tool {
        "read_file" => "读取文件",
        "bash" | "shell" | "exec_command" | "codex.commandExecution" => {
            if s["readOnly"] == true {
                "执行只读命令"
            } else {
                "执行命令"
            }
        }
        "search_files" | "batch_search" | "grep" => "检索代码",
        "edit_file" | "write_file" | "apply_patch" | "codex.fileChange" => "修改文件",
        _ => name,
    };
    let target = if arg.contains("/project-runtime/matters/") && arg.ends_with("/spec.md") {
        "任务规格 spec.md".into()
    } else if a["command"].is_string() && (arg.chars().count() > 54 || arg.contains('\n')) {
        let mut names = Vec::new();
        for name in arg
            .split([';', '|', '\n', '&'])
            .filter_map(|v| v.split_whitespace().next())
        {
            if name != "echo"
                && !names.contains(&name)
                && name
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
            {
                names.push(name)
            }
        }
        names.truncate(4);
        if names.is_empty() {
            "命令详情".into()
        } else {
            names.join(" / ")
        }
    } else {
        safe(arg, 60)
    };
    format!("{name}  {target}")
}
fn safe(s: &str, n: usize) -> String {
    let l = s.to_ascii_lowercase();
    if [
        "authorization",
        "token",
        "password",
        "secret",
        "api_key",
        "api-key",
        "sk-",
        "bearer ",
        "private key",
    ]
    .iter()
    .any(|k| l.contains(k))
    {
        return "含敏感信息，已隐藏".into();
    }
    s.chars().take(n).collect()
}
fn step(s: &Value, i: usize, running: bool) -> QuietStepItem {
    let title = summary(s);
    let result = &s["result"];
    let parsed = result
        .as_str()
        .and_then(|s| serde_json::from_str::<Value>(s).ok());
    let facts = parsed.as_ref().unwrap_or(result);
    let denied = facts["code"] == "read_only_shell_denied"
        || facts["error"] == "read_only_shell_denied"
        || facts["status"] == "denied"
        || s["status"] == "denied";
    let failed = s["failed"] == true || facts["failed"] == true || facts["status"] == "failed";
    let status = if denied
        && (facts["dispatched"] == false
            || facts["output"]["dispatched"] == false
            || facts["evidence"]["dispatchOutcome"] == "not_dispatched")
    {
        "已拒绝 · 未启动进程"
    } else if denied {
        "已拒绝"
    } else if failed {
        "失败"
    } else if s["retried"] == true {
        "已重试"
    } else {
        ""
    };
    let output = if denied
        && (facts["code"] == "read_only_shell_denied"
            || facts["output"]["code"] == "read_only_shell_denied")
    {
        match facts["output"]["reason"]
            .as_str()
            .or_else(|| facts["reason"].as_str())
        {
            Some("process_visibility_denied") => "只读模式不支持查看进程，占用情况未知。",
            Some("path_denied" | "directory_unavailable") => {
                "此目录不在允许范围内，或无法安全打开。"
            }
            _ => "只读模式不支持此操作。",
        }
        .to_owned()
    } else if !facts["output"].is_null() {
        let o = &facts["output"];
        if let Some(out) = o["stdout"].as_str() {
            safe(
                &format!("{}\n{}", out, o["stderr"].as_str().unwrap_or_default()),
                16384,
            )
        } else {
            safe(&o.to_string(), 16384)
        }
    } else if let Some(raw) = result.as_str() {
        safe(raw, 16384)
    } else if let Some(rows) = result.as_array() {
        let preview = rows
            .iter()
            .take(3)
            .map(|v| safe(&v.to_string(), 120))
            .collect::<Vec<_>>()
            .join("\n");
        format!("共 {} 项\n{preview}", rows.len())
    } else if result.is_null() {
        String::new()
    } else {
        safe(&result.to_string(), 16384)
    };
    let input = ["command", "path", "pattern", "query"]
        .iter()
        .filter_map(|k| s["args"][*k].as_str())
        .map(|v| safe(v, 16384))
        .collect::<Vec<_>>()
        .join("\n");

    let mut trace: peer_contract::reply_trace::ReplyTraceTool =
        serde_json::from_value(s["trace"].clone()).unwrap_or_default();
    if s["type"] == "thinking" {
        trace.model_reasoning = Some(true);
    }
    if denied || failed {
        trace.error_summary = Some(status.to_owned());
    }
    if s["readOnly"] == true {
        trace.read_only = Some(true);
    }
    QuietStepItem {
        trace,
        id: s["toolCallId"]
            .as_str()
            .or_else(|| s["id"].as_str())
            .map(str::to_owned)
            .unwrap_or_else(|| format!("step-{i}")),
        tool_name: s["tool"].as_str().unwrap_or("thinking").to_owned(),
        args_summary: if s["type"] == "thinking" {
            String::new()
        } else if input.is_empty() {
            title
        } else {
            input
        },
        result_summary: format!("{status} {output}").trim().to_owned(),
        status: if denied {
            QuietStepStatus::Warning
        } else if failed {
            QuietStepStatus::Failed
        } else if running && result.is_null() {
            QuietStepStatus::Running
        } else if result.is_null() && s["type"] == "tool-call" {
            QuietStepStatus::Idle
        } else {
            QuietStepStatus::Done
        },
        duration_ms: s["durationMs"].as_u64(),
    }
}

pub(super) fn message(m: &Value) -> crate::rpc::ConversationMessage {
    let mut msg = crate::rpc::ConversationMessage {
        role: crate::rpc::ConversationRole::Assistant,
        id: m["id"].as_str().unwrap_or_default().to_owned(),
        turn_id: m["turnId"].as_str().map(str::to_owned),
        streaming: m["live"] == true,
        ..Default::default()
    };
    msg.details.timing =
        serde_json::from_value::<crate::rpc::conversation::trace_timing::TimingInput>(m.clone())
            .map(|input| crate::rpc::conversation::trace_timing::TraceTiming::read_input(&input))
            .unwrap_or_default();
    msg.details.duration = m["durationMs"].as_u64();
    msg.details.timing.total = msg.details.timing.total.or(msg.details.duration);
    for (i, s) in m["segments"].as_array().into_iter().flatten().enumerate() {
        if s["type"] == "text" {
            if !msg.content.is_empty() {
                msg.content.push_str("\n\n");
            }
            msg.content
                .push_str(s["content"].as_str().unwrap_or_default());
        } else if s["type"] == "tool-call" || s["type"] == "thinking" {
            let mut item = step(s, i, msg.streaming);
            if s["type"] == "thinking" {
                // Thinking segments identify rows, never measured model spans.
                item.result_summary = safe(s["content"].as_str().unwrap_or_default(), 16384);
            }
            msg.quiet_steps.push(item);
        }
    }
    msg
}
#[test]
fn tool_summary_never_dumps_all_arguments() {
    let s = serde_json::json!({"tool":"read_file","args":{"path":"src/main.rs","secret":"ignore"}});
    assert_eq!(summary(&s), "读取文件  src/main.rs");
}

#[cfg(test)]
mod worker_timing_tests {
    use super::message;
    use crate::state::worker_transcript::Transcript;
    use peer_contract::responses::ClassicChatReattachResult;
    use serde_json::{json, to_value};

    #[test]
    fn r46_worker_timing_survives_typed_reattach_and_same_turn_merge() {
        let t0 = 1_798_611_000_307u64;
        let live: ClassicChatReattachResult = serde_json::from_value(json!({
            "streamId":"worker-t", "turnId":"t", "assistantMessageId":"worker-t",
            "startedAt":t0+500, "streamRevision":5, "isStreaming":true,
            "workerTiming":{"startedAtMs":t0,"modelSpans":[
                {"id":0,"timingSource":"engine_events","startedAtMs":t0+1000,"endedAtMs":t0+5000,"durationMs":4000},
                {"id":1,"timingSource":"engine_events","startedAtMs":t0+673100,"inProgress":true,"durationMs":0}
            ]},
            "segments":[{"type":"thinking","content":"fixture"},
                {"type":"tool-call","tool":"test","toolCallId":"a","startedAtMs":t0+5000,
                "endedAtMs":t0+673100, "durationMs":668100, "result":"done"}]
        })).unwrap();
        let mut state = Transcript::default();
        state.apply(json!({"window":[{"id":"early","role":"assistant","turnId":"t",
            "segments":[{"type":"tool-call","toolCallId":"prior","tool":"test","result":"done"}]}]}), to_value(live).unwrap(),false);
        let rows = state.turns();
        let msg = message(rows.last().unwrap());
        let clock = &msg.details.timing;
        assert!(msg.streaming);
        assert_eq!(clock.origin, Some(t0));
        assert_eq!(clock.tools["a"].start, Some(t0 + 5000));
        assert_eq!(clock.tools["a"].end, Some(t0 + 673100));
        assert_eq!(clock.model.len(), 2);
        assert!(clock.model[1].running);
    }
}

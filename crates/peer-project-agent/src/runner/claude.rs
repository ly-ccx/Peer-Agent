use super::{external_settlement::TurnContent, *};
#[cfg(test)]
use peer_protocol::runtime_harness::RuntimeKind;
use peer_runtime::harness::ClaudeObservation;
pub(super) fn classify_claude_failure(detail: Option<&str>) -> ProjectError {
    let Some(detail) = detail.map(str::trim).filter(|s| !s.is_empty()) else {
        return ProjectError::new(
            "claude_turn_failed",
            "Claude Code 回合失败。 / Claude Code reported a failed turn.",
        );
    };
    let lower = detail.to_ascii_lowercase();
    let code = if lower.contains("unauthorized")
        || lower.contains("invalid api key")
        || lower.contains("not logged in")
        || lower.contains("authentication")
        || lower.contains("401")
        || lower.contains("login")
    {
        "claude_unauthorized"
    } else if lower.contains("usage limit")
        || lower.contains("credit")
        || lower.contains("billing")
        || lower.contains("quota")
        || lower.contains("spending limit")
    {
        "claude_usage_limit"
    } else if lower.contains("rate limit") || lower.contains("429") || lower.contains("overloaded")
    {
        "claude_rate_limit"
    } else if lower.contains("no conversation found")
        || lower.contains("session not found")
        || lower.contains("invalid session")
        || lower.contains("could not resume")
        || lower.contains("failed to resume")
        || lower.contains("unable to resume")
    {
        "claude_session_missing"
    } else {
        "claude_turn_failed"
    };
    ProjectError::new(code, detail.to_owned())
}

pub(super) fn claude_resume_recoverable(error: &ProjectError) -> bool {
    matches!(
        error.code,
        "claude_session_missing"
            | "claude_turn_failed"
            | "runtime_disconnected"
            | "runtime_handshake_failed"
            | "runtime_probe_timeout"
            | "runtime_spawn_failed"
    )
}

impl ProjectAgentRunner {
    pub(super) fn project_claude_observation(
        &self,
        workspace: &str,
        content: &mut TurnContent,
        event: ClaudeObservation,
        tool_input: Option<Value>,
    ) {
        use peer_runtime::harness::turn::{ClaudeDriver, RuntimeDriver};
        if let Some(frame) = ClaudeDriver::translate(&event) {
            return self.project_driver_event(workspace, content, frame);
        }
        match event {
            ClaudeObservation::ToolProposed { id, name } => {
                self.record_external_tool_start(
                    workspace,
                    content,
                    &id,
                    &format!("claude.{name}"),
                    tool_input.unwrap_or_else(|| json!({})),
                );
            }
            ClaudeObservation::ToolResult {
                id,
                name,
                succeeded,
                output_preview,
                exit_code,
                ..
            } => {
                let status = if succeeded { "success" } else { "failed" };
                let mut result = json!({"status": status});
                if let Some(code) = exit_code {
                    result["exitCode"] = json!(code);
                }
                if let Some(preview) = output_preview {
                    result["outputPreview"] = json!(preview);
                }
                self.record_external_tool_finish(
                    workspace,
                    content,
                    &id,
                    &format!("claude.{name}"),
                    succeeded,
                    result,
                );
            }
            ClaudeObservation::ToolDenied {
                id, name, reason, ..
            } => {
                let result = json!({"status": "denied", "reason": reason});
                self.record_external_tool_finish(
                    workspace,
                    content,
                    &id,
                    &format!("claude.{name}"),
                    false,
                    result,
                );
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    pub(super) fn classify_claude_failure_maps_auth_usage_rate_session_and_fallback_codes() {
        let auth = classify_claude_failure(Some("401 Unauthorized: invalid api key"));
        assert_eq!(auth.code, "claude_unauthorized");
        assert!(auth.detail.contains("401 Unauthorized"));

        let usage =
            classify_claude_failure(Some("Credit balance too low / spending limit reached"));
        assert_eq!(usage.code, "claude_usage_limit");
        assert!(usage.detail.contains("Credit balance"));

        let rate = classify_claude_failure(Some("HTTP 429 rate limit exceeded"));
        assert_eq!(rate.code, "claude_rate_limit");

        let missing = classify_claude_failure(Some("No conversation found with session ID abc"));
        assert_eq!(missing.code, "claude_session_missing");
        assert!(claude_resume_recoverable(&missing));

        let failed_resume = classify_claude_failure(Some("Failed to resume session abc"));
        assert_eq!(failed_resume.code, "claude_session_missing");
        let unable_resume = classify_claude_failure(Some("Unable to resume conversation"));
        assert_eq!(unable_resume.code, "claude_session_missing");
        let incidental_resume =
            classify_claude_failure(Some("Please resume normal operation after fixing network"));
        assert_eq!(incidental_resume.code, "claude_turn_failed");

        let generic = classify_claude_failure(Some("unexpected tool failure"));
        assert_eq!(generic.code, "claude_turn_failed");
        assert_eq!(generic.detail, "unexpected tool failure");
        assert!(!claude_resume_recoverable(&auth));
        assert!(!claude_resume_recoverable(&usage));
    }

    #[test]
    pub(super) fn project_claude_observation_records_thought_tool_input_timing_and_reply() {
        let home = tempfile::tempdir().unwrap();
        let ws = tempfile::tempdir().unwrap();
        let host = crate::NativeProjectHost::new(home.path(), "test", Some(1)).unwrap();
        let (entry, _) = host
            .bind_workspace(ws.path(), Some("Claude Telemetry"))
            .unwrap();
        let runner = host.runner();
        let mut content = TurnContent::default();

        runner.project_claude_observation(
            &entry.workspace_id,
            &mut content,
            ClaudeObservation::Thinking {
                index: 0,
                text: "Checking repository files.".into(),
            },
            None,
        );
        runner.project_claude_observation(
            &entry.workspace_id,
            &mut content,
            ClaudeObservation::ToolProposed {
                id: "toolu_1".into(),
                name: "Read",
            },
            Some(json!({"file_path": "README.md"})),
        );
        runner.project_claude_observation(
            &entry.workspace_id,
            &mut content,
            ClaudeObservation::ToolResult {
                id: "toolu_1".into(),
                name: "Read",
                succeeded: true,
                input: Some(json!({"file_path": "README.md"})),
                output_preview: Some("README contents".into()),
                exit_code: None,
            },
            None,
        );
        runner.project_claude_observation(
            &entry.workspace_id,
            &mut content,
            ClaudeObservation::Text("Done reading README.".into()),
            None,
        );

        assert!(content.engine_progress);
        assert_eq!(content.streamed, "Done reading README.");
        assert_eq!(content.steps.len(), 1);
        assert_eq!(content.steps[0]["name"], "claude.Read");
        assert_eq!(content.steps[0]["input"]["file_path"], "README.md");
        assert!(content.steps[0]["startedAtMs"].as_i64().is_some());
        assert!(content.steps[0]["endedAtMs"].as_i64().is_some());
        assert!(content.steps[0]["durationMs"].as_u64().is_some());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn claude_resume_fallback_never_replays_dispatched_input_and_stop_preserves_cancelled() {
        use peer_protocol::{
            runtime_harness::RuntimeBinding, runtime_manifest::RuntimeInstanceUpsertInput,
        };
        use peer_runtime::manifest::{ManifestCatalog, RuntimeInstanceStore, preset};
        use std::os::unix::fs::PermissionsExt;

        let home = tempfile::tempdir().unwrap();
        let ws = tempfile::tempdir().unwrap();
        let log_path = home.path().join("fake-claude.log");
        let bin_path = home.path().join("fake-claude");
        let script = format!(
            r#"#!/usr/bin/env python3
import json, os, sys, time

args = sys.argv[1:]
if "--version" in args:
    print("2.1.300 (Claude Code)", flush=True)
    sys.exit(0)

with open({log_path:?}, "a", encoding="utf-8") as log:
    log.write("ARGS:" + json.dumps(args) + "\n")

sid = None
for flag in ("--resume", "--session-id"):
    if flag in args:
        idx = args.index(flag)
        if idx + 1 < len(args):
            sid = args[idx + 1]
            break

for raw in sys.stdin:
    raw = raw.strip()
    if not raw:
        continue
    msg = json.loads(raw)
    if msg.get("type") == "control_request":
        req_id = msg.get("request_id")
        print(json.dumps({{
            "type": "control_response",
            "response": {{
                "subtype": "success",
                "request_id": req_id,
                "response": {{
                    "models": [{{"value": "claude-sonnet-4-5", "supportedEffortLevels": ["low", "high"]}}]
                }}
            }}
        }}), flush=True)
        continue
    if msg.get("type") == "user":
        content = msg.get("message", {{}}).get("content", "")
        with open({log_path:?}, "a", encoding="utf-8") as log:
            log.write("USER:" + json.dumps(content) + "\n")
        if isinstance(content, str) and "HANG_FOR_STOP" in content:
            time.sleep(30)
            sys.exit(0)
        if "--resume" in args:
            print(json.dumps({{
                "type": "result",
                "subtype": "error_during_execution",
                "is_error": True,
                "result": "No conversation found with session ID "+sid
            }}), flush=True)
            sys.exit(0)
        print(json.dumps({{
            "type": "system",
            "subtype": "init",
            "session_id": sid,
            "model": "claude-sonnet-4-5"
        }}), flush=True)
        print(json.dumps({{
            "type": "assistant",
            "session_id": sid,
            "message": {{
                "id": "msg_1",
                "content": [{{"type": "text", "text": "Recovered on fresh Claude session."}}],
                "usage": {{"input_tokens": 120, "output_tokens": 30}}
            }}
        }}), flush=True)
        print(json.dumps({{
            "type": "result",
            "session_id": sid,
            "subtype": "success",
            "is_error": False,
            "result": "Recovered on fresh Claude session.",
            "usage": {{"input_tokens": 120, "output_tokens": 30}}
        }}), flush=True)
        sys.exit(0)
"#,
        );
        std::fs::write(
            &bin_path,
            script.replacen(
                "\n",
                concat!(
                    "\n",
                    include_str!("../../../peer-runtime/tests/fixtures/control-discovery.py"),
                    "\n"
                ),
                1,
            ),
        )
        .unwrap();
        let mut perms = std::fs::metadata(&bin_path).unwrap().permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&bin_path, perms).unwrap();

        let store = RuntimeInstanceStore::new(home.path());
        let mut settings = preset(ManifestCatalog::get("claude_code").unwrap()).settings;
        settings.binary_path = Some(bin_path.to_string_lossy().into_owned());
        let config = home.path().join("offline-claude-config");
        std::fs::create_dir(&config).unwrap();
        settings.config_dir = Some(config.to_string_lossy().into_owned());
        store
            .upsert(RuntimeInstanceUpsertInput {
                expected_revision: Some(store.list().unwrap().revision),
                instance: settings,
            })
            .unwrap();

        let host = crate::NativeProjectHost::new(home.path(), "test", Some(1)).unwrap();
        let (entry, profile) = host.bind_workspace(ws.path(), Some("Claude Bot")).unwrap();
        let workspace_id = entry.workspace_id;
        let conversation_id = host.logical_main(&profile).unwrap();
        let binding = RuntimeBinding {
            kind: RuntimeKind::ClaudeCode,
            instance_id: Some("claude-code-default".into()),
            model: Some("claude-sonnet-4-5".into()),
            effort: Some("high".into()),
            ..Default::default()
        };
        host.ensure_lease(&workspace_id).unwrap();
        host.set_direct_thread_runtime(&workspace_id, None, &binding)
            .unwrap();
        let model = crate::test_model::mock_model("http://127.0.0.1:1");
        let cancel = CancellationToken::new();
        host.submit_user_input(
            &workspace_id,
            "old",
            "Previous user decision: keep API backward compatible.",
            None,
        )
        .unwrap();
        let prior = host
            .tick_foreground(&workspace_id, &model, json!({}), &cancel)
            .await
            .unwrap();
        assert!(
            matches!(
                prior.last_turn.as_ref().map(|o| &o.end),
                Some(TurnEndKind::ReplyCommitted { .. })
            ),
            "{:?}",
            prior.last_turn
        );
        host.submit_user_input(&workspace_id, "heal-1", "Please continue now.", None)
            .unwrap();
        let outcome = host
            .tick_foreground(&workspace_id, &model, json!({}), &cancel)
            .await
            .unwrap()
            .last_turn
            .unwrap();
        assert!(matches!(outcome.end, TurnEndKind::Failed { .. }));
        let history = host
            .directory()
            .read_interactions(&workspace_id, 100, None)
            .unwrap()
            .messages;
        let reply = history
            .iter()
            .find(|row| {
                row["kind"] == "agent_reply"
                    && row["turnId"] == prior.last_turn.as_ref().unwrap().turn_id
            })
            .unwrap();
        assert_eq!(reply["content"], "Recovered on fresh Claude session.");
        assert_eq!(reply["meta"]["runtimeContextUsage"]["inputTokens"], 120);
        assert!(
            !history
                .iter()
                .any(|row| row["kind"] == "agent_reply" && row["turnId"] == outcome.turn_id)
        );
        assert!(
            !serde_json::to_string(&history)
                .unwrap()
                .contains("No conversation found")
        );
        let log = std::fs::read_to_string(&log_path).unwrap();
        assert!(log.contains("\"--model\", \"claude-sonnet-4-5\""), "{log}");
        assert!(log.contains("\"--effort\", \"high\""), "{log}");
        assert!(log.contains("\"--resume\""), "{log}");
        assert_eq!(log.matches("Please continue now.").count(), 1);
        let db = rusqlite::Connection::open_with_flags(
            home.path().join(peer_store::matter::MATTER_DATABASE),
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        )
        .unwrap();
        assert!(db.prepare("SELECT 1 FROM turn_attempts WHERE logical_conversation_id=? AND input_id='heal-1' AND retryable=1 AND state='failed'").unwrap().exists([&conversation_id]).unwrap());

        // A lost response is never replayed automatically, but a fresh input is admitted.
        host.submit_user_input(&workspace_id, "after-heal", "A new question", None)
            .unwrap();
        assert!(db.prepare("SELECT 1 FROM turn_attempts WHERE logical_conversation_id=? AND input_id='after-heal' AND state='queued'").unwrap().exists([&conversation_id]).unwrap());
        // Exercise cancellation separately so the new question is not consumed.
        let stop_ws = tempfile::tempdir().unwrap();
        let (entry, profile) = host
            .bind_workspace(stop_ws.path(), Some("Stop Bot"))
            .unwrap();
        let workspace_id = entry.workspace_id;
        let conversation_id = host.logical_main(&profile).unwrap();
        host.ensure_lease(&workspace_id).unwrap();
        host.set_direct_thread_runtime(&workspace_id, None, &binding)
            .unwrap();
        host.submit_user_input(&workspace_id, "stop-1", "HANG_FOR_STOP", None)
            .unwrap();
        let stop_cancel = CancellationToken::new();
        let trigger = stop_cancel.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(250)).await;
            trigger.cancel();
        });
        let stopped = host
            .tick_foreground(&workspace_id, &model, json!({}), &stop_cancel)
            .await
            .unwrap()
            .last_turn
            .unwrap();

        let db = rusqlite::Connection::open_with_flags(
            home.path().join(peer_store::matter::MATTER_DATABASE),
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        )
        .unwrap();
        let state:String=db.query_row("SELECT state FROM turn_attempts WHERE logical_conversation_id=? AND input_id='stop-1' AND retryable=1 AND NOT EXISTS(SELECT 1 FROM foreground_user_stops)",[&conversation_id],|r|r.get(0)).unwrap();
        assert_eq!(state, "failed");
        assert!(
            matches!(stopped.end, TurnEndKind::UserStopped),
            "expected UserStopped, got {:?}",
            stopped.end
        );
        let activity = host.runner().activity_for(&workspace_id).unwrap();
        assert_eq!(activity.phase, "stopped");
        assert!(activity.finished_at.is_some());
    }
}

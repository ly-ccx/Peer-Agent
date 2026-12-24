//! Project conversation adapter for the admitted Codex App Server.
use super::external_settlement::*;
use super::{external_model_trace::OutputVisibility, *};
#[cfg(test)]
use peer_protocol::runtime_harness::{RuntimeFrozenIdentity, RuntimeKind};
use peer_runtime::harness::{CodexObservation, CodexTurnFailure};
fn sanitize_external_value(value: &Value, max_bytes: usize) -> Value {
    match value {
        Value::String(s) => {
            let redacted = crate::redact_shell_output(s);
            json!(clip_utf8_bytes(&redacted, max_bytes))
        }
        Value::Number(_) | Value::Bool(_) | Value::Null => value.clone(),
        other => {
            let redacted = crate::redact_shell_output(&other.to_string());
            json!(clip_utf8_bytes(&redacted, max_bytes))
        }
    }
}

fn codex_item_tool_info(item: &Value) -> Option<(String, Value)> {
    match item["type"].as_str()? {
        "commandExecution" => {
            let mut input = serde_json::Map::new();
            if let Some(cmd) = item.get("command").filter(|v| !v.is_null()) {
                input.insert("command".into(), sanitize_external_value(cmd, 512));
            }
            if let Some(cwd) = item.get("cwd").filter(|v| !v.is_null()) {
                input.insert("cwd".into(), sanitize_external_value(cwd, 256));
            }
            Some(("codex.commandExecution".into(), Value::Object(input)))
        }
        "fileChange" => {
            let mut input = serde_json::Map::new();
            if let Some(changes) = item.get("changes").and_then(Value::as_array) {
                let paths: Vec<Value> = changes
                    .iter()
                    .take(16)
                    .filter_map(|c| {
                        c.get("path")
                            .or_else(|| c.get("filePath"))
                            .map(|p| sanitize_external_value(p, 256))
                    })
                    .collect();
                if !paths.is_empty() {
                    input.insert("paths".into(), Value::Array(paths));
                }
            } else if let Some(path) = item.get("path").filter(|v| !v.is_null()) {
                input.insert("path".into(), sanitize_external_value(path, 256));
            }
            Some(("codex.fileChange".into(), Value::Object(input)))
        }
        "mcpToolCall" => {
            let tool = item["tool"]
                .as_str()
                .or_else(|| item["name"].as_str())
                .unwrap_or("tool");
            let server = item["server"].as_str().unwrap_or("");
            let name = if server.is_empty() {
                format!("codex.mcp.{tool}")
            } else {
                format!("codex.mcp.{server}.{tool}")
            };
            let mut input = serde_json::Map::new();
            if !server.is_empty() {
                input.insert("server".into(), json!(clip_utf8_bytes(server, 128)));
            }
            input.insert("tool".into(), json!(clip_utf8_bytes(tool, 128)));
            if let Some(args) = item.get("arguments").filter(|v| !v.is_null()) {
                input.insert("arguments".into(), sanitize_external_value(args, 512));
            }
            Some((name, Value::Object(input)))
        }
        "webSearch" => {
            let mut input = serde_json::Map::new();
            if let Some(query) = item.get("query").filter(|v| !v.is_null()) {
                input.insert("query".into(), sanitize_external_value(query, 256));
            }
            Some(("codex.webSearch".into(), Value::Object(input)))
        }
        _ => None,
    }
}

impl ProjectAgentRunner {
    pub(super) fn project_codex_observation(
        &self,
        workspace: &str,
        content: &mut TurnContent,
        event: CodexObservation,
    ) {
        use peer_runtime::harness::turn::{CodexDriver, RuntimeDriver};
        if let Some(frame) = CodexDriver::translate(&event) {
            return self.project_driver_event(workspace, content, frame);
        }
        match event {
            CodexObservation::WorkOutputDelta { item_id, delta, .. } => {
                content.engine_progress = true;
                self.update_activity(workspace, |activity| {
                    if let Some(step) = activity.segments.iter_mut().find(|s| s["id"] == item_id) {
                        let previous = step["receivedChars"].as_u64().unwrap_or_default();
                        step["receivedChars"] =
                            json!(previous.saturating_add(delta.chars().count() as u64));
                    }
                });
            }
            CodexObservation::Item { completed, item } => {
                content.engine_progress = true;
                if item["type"] == "agentMessage" && completed {
                    if let Some(text) = item["text"].as_str() {
                        content.reply = clip_utf8_bytes(text, MAX_REPLY_BYTES).into();
                        content
                            .model_trace
                            .observe_output(OutputVisibility::Public, text);
                    }
                    content.streamed.clear();
                    return;
                }
                let Some(id) = item["id"].as_str() else {
                    return;
                };
                let Some((name, input)) = codex_item_tool_info(&item) else {
                    return;
                };
                if completed {
                    let status = item["status"].as_str().unwrap_or("completed");
                    let succeeded = matches!(status, "completed" | "success");
                    let mut result = json!({
                        "status": if succeeded { "success" } else { status },
                    });
                    if let Some(code) = item.get("exitCode").filter(|v| !v.is_null()) {
                        result["exitCode"] = code.clone();
                    }
                    if let Some(err) = item.get("error").filter(|v| !v.is_null()) {
                        result["error"] = sanitize_external_value(err, 512);
                    }
                    self.record_external_tool_finish(
                        workspace, content, id, &name, succeeded, result,
                    );
                } else {
                    self.record_external_tool_start(workspace, content, id, &name, input);
                }
            }
            _ => {}
        }
    }
}
pub(super) fn codex_failure(failure: Option<CodexTurnFailure>) -> ProjectError {
    let (code, message) = match failure {
        Some(CodexTurnFailure::Unauthorized) => (
            "codex_unauthorized",
            "Codex CLI 尚未登录或登录已过期，请在终端执行 codex login 后重试。 / Run codex login in your terminal, then retry.",
        ),
        Some(CodexTurnFailure::UsageLimit) => (
            "codex_usage_limit",
            "Codex CLI 用量已达上限。 / Codex CLI usage limit reached.",
        ),
        Some(CodexTurnFailure::RateLimit) => (
            "codex_rate_limit",
            "Codex CLI 请求过于频繁，请稍后重试。 / Codex CLI is rate limited. Try again shortly.",
        ),
        _ => (
            "codex_turn_failed",
            "Codex CLI 回合失败。 / Codex CLI reported a failed turn.",
        ),
    };
    ProjectError::new(code, message)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn external_activity_guard_closes_activity_on_early_drop_and_respects_disarm() {
        let home = tempfile::tempdir().unwrap();
        let ws = tempfile::tempdir().unwrap();
        let host = crate::NativeProjectHost::new(home.path(), "test", Some(1)).unwrap();
        let (entry, profile) = host.bind_workspace(ws.path(), Some("Guard Bot")).unwrap();
        let workspace_id = entry.workspace_id;
        let conversation_id = profile.agent_conversation_id.unwrap();
        let runner = host.runner();

        let seed = |turn_id: &str| {
            runner.init_activity(ProjectAgentActivity {
                runtime_context_usage: None,
                reported_usage: None,
                usage: None,
                workspace_id: workspace_id.clone(),
                conversation_id: conversation_id.clone(),
                turn_id: turn_id.into(),
                work_id: None,
                revision: 1,
                started_at: now_iso(),
                prior_work_trace: None,
                finished_at: None,
                reply_to: vec![],
                phase: "thinking".into(),
                reply_text: String::new(),
                segments: Vec::new(),
                model_spans: Vec::new(),
            });
        };

        // Early drop after cancellation -> phase "stopped" with finished_at set
        seed("turn-cancelled");
        let cancel = CancellationToken::new();
        {
            let _guard = ExternalActivityGuard::new(runner, &workspace_id, &cancel);
            cancel.cancel();
        }
        let stopped = runner.activity_for(&workspace_id).unwrap();
        assert_eq!(stopped.phase, "stopped");
        assert!(stopped.finished_at.is_some());

        // Early drop on error (not cancelled) -> phase "error" with finished_at set
        seed("turn-errored");
        let active_cancel = CancellationToken::new();
        {
            let _guard = ExternalActivityGuard::new(runner, &workspace_id, &active_cancel);
        }
        let errored = runner.activity_for(&workspace_id).unwrap();
        assert_eq!(errored.phase, "error");
        assert!(errored.finished_at.is_some());

        // Disarmed guard leaves settled phase untouched
        seed("turn-settled");
        {
            let mut guard = ExternalActivityGuard::new(runner, &workspace_id, &active_cancel);
            runner.set_activity_phase(&workspace_id, "done", Some("ok"), true);
            guard.disarm();
        }
        let done = runner.activity_for(&workspace_id).unwrap();
        assert_eq!(done.phase, "done");
        assert!(done.finished_at.is_some());
    }

    #[test]
    fn codex_telemetry_projects_tools_mcp_websearch_usage_and_non_halting_failure() {
        let home = tempfile::tempdir().unwrap();
        let ws = tempfile::tempdir().unwrap();
        let host = crate::NativeProjectHost::new(home.path(), "test", Some(1)).unwrap();
        let (entry, profile) = host.bind_workspace(ws.path(), Some("Codex Bot")).unwrap();
        let workspace_id = entry.workspace_id;
        let conversation_id = host.logical_main(&profile).unwrap();
        let runner = host.runner();

        let mut content = TurnContent::default();
        runner.begin_external_trace(&workspace_id, &mut content);
        runner.project_codex_observation(
            &workspace_id,
            &mut content,
            CodexObservation::ReasoningSummaryDelta {
                item_id: "sum-1".into(),
                summary_index: 0,
                delta: "Inspect workspace and check MCP tools.".into(),
            },
        );
        runner.project_codex_observation(
            &workspace_id,
            &mut content,
            CodexObservation::Item {
                completed: false,
                item: json!({"id": "cmd-1", "type": "commandExecution", "command": "git status"}),
            },
        );
        runner.project_codex_observation(
            &workspace_id,
            &mut content,
            CodexObservation::Item {
                completed: true,
                item: json!({"id": "cmd-1", "type": "commandExecution", "command": "git status", "status": "completed", "exitCode": 0}),
            },
        );
        runner.project_codex_observation(
            &workspace_id,
            &mut content,
            CodexObservation::Item {
                completed: false,
                item: json!({
                    "id": "mcp-1",
                    "type": "mcpToolCall",
                    "server": "peer_control",
                    "tool": "matter_list",
                    "arguments": {"status": "open"},
                }),
            },
        );
        runner.project_codex_observation(
            &workspace_id,
            &mut content,
            CodexObservation::Item {
                completed: true,
                item: json!({
                    "id": "mcp-1",
                    "type": "mcpToolCall",
                    "server": "peer_control",
                    "tool": "matter_list",
                    "status": "completed",
                }),
            },
        );
        runner.project_codex_observation(
            &workspace_id,
            &mut content,
            CodexObservation::Item {
                completed: false,
                item: json!({"id": "web-1", "type": "webSearch", "query": "rust tokio select"}),
            },
        );
        runner.project_codex_observation(
            &workspace_id,
            &mut content,
            CodexObservation::Item {
                completed: true,
                item: json!({"id": "web-1", "type": "webSearch", "query": "rust tokio select", "status": "completed"}),
            },
        );
        runner.project_codex_observation(
            &workspace_id,
            &mut content,
            CodexObservation::Usage(json!({"inputTokens": 420, "outputTokens": 85})),
        );
        runner.project_codex_observation(
            &workspace_id,
            &mut content,
            CodexObservation::Delta("All checks look clean.".into()),
        );
        content
            .model_trace
            .settle(content.model_trace.now_ms() + 50);

        let input = ProjectInput {
            input_id: "in-1".into(),
            runtime_override: None,
            locked_runtime: None,
            workspace_id: workspace_id.clone(),
            thread_target: crate::matter::ConversationThreadTarget::MainChat,
            memory_proposal_epoch: None,
            memory_source_origin: Default::default(),
            surface: "test".into(),
            text: "Check status".into(),
            anchor_refs: Vec::new(),
            quote_refs: Vec::new(),
            task_refs: Vec::new(),
            attachment_refs: Vec::new(),
            attachments: None,
            resource_feedback: None,
            created_at: now_iso(),
            memory_source_admission: None,
            answer_to: None,
            history_ref: None,
            history_snapshot_id: None,
            history_confirmed: None,
        };
        let opts = RunTurnOptions {
            workspace_id: &workspace_id,
            workspace_path: ws.path(),
            conversation_id: &conversation_id,
            kind: "user",
            user_inputs: std::slice::from_ref(&input),
            wake_events: &[],
            holds_lease: true,
            manual_trial: false,
            worker_model_selection: Value::Null,
        };
        let ctx = crate::runner::logical::LogicalTurn::fixture_for(
            &host,
            &workspace_id,
            "in-1",
            Some(RuntimeKind::Codex),
        );
        ctx.external_launch().unwrap();
        let prepared = ctx
            .clone()
            .scoped(|| runner.prepare_external_turn_input(&opts, None))
            .unwrap();
        let frozen = RuntimeFrozenIdentity {
            control_fingerprint: None,
            fast_mode: None,
            run_runtime_kind: RuntimeKind::Codex,
            runtime_instance_id: "local:codex".into(),
            manifest_id: Some("codex".into()),
            instance_config_fingerprint: None,
            model: Some("gpt-5.4".into()),
            effort: Some("high".into()),
            profile_revision: None,
            model_provider_id: None,
            account_scope: None,
            account_usage_revision: None,
            worktree_id: None,
            run_id: prepared.turn_id.clone(),
            turn_id: prepared.turn_id.clone(),
            attempt_id: prepared.turn_id.clone(),
        };
        let outcome = ctx
            .clone()
            .scoped(|| {
                runner.settle_external_turn(
                    &opts,
                    &frozen,
                    &prepared,
                    "reply-1",
                    &mut content,
                    Ok(()),
                )
            })
            .unwrap();
        assert!(matches!(outcome.end, TurnEndKind::ReplyCommitted { .. }));
        assert_eq!(outcome.tool_calls, 3);
        assert!(!outcome.halt_foreground);

        let turn_row = ctx.saved_fixture();
        assert!(
            turn_row["meta"]["diagnosticTiming"]["durationMs"]
                .as_u64()
                .unwrap_or(0)
                > 0
        );
        let spans = turn_row["meta"]["diagnosticTiming"]["modelSpans"]
            .as_array()
            .unwrap();
        assert!(!spans.is_empty());
        assert!(spans.iter().all(|span| span.get("text").is_none()));
        assert_eq!(spans[0]["timingSource"], "engine_events");
        assert_eq!(turn_row["meta"]["runtimeContextUsage"]["inputTokens"], 420);
        let tools = turn_row["rounds"][0]["toolCalls"].as_array().unwrap();
        assert_eq!(tools.len(), 3);
        assert_eq!(tools[0]["name"], "codex.commandExecution");
        assert_eq!(tools[0]["input"]["command"], "git status");
        assert!(tools[0]["startedAtMs"].as_i64().is_some());
        assert!(tools[0]["durationMs"].as_u64().is_some());
        assert_eq!(tools[1]["name"], "codex.mcp.peer_control.matter_list");
        assert_eq!(tools[2]["name"], "codex.webSearch");
        assert_eq!(tools[2]["input"]["query"], "rust tokio select");

        // Ordinary external failure must NOT halt subsequent foreground inputs
        let mut fail_input = input.clone();
        fail_input.input_id = "in-2".into();
        let fail_opts = RunTurnOptions {
            workspace_id: &workspace_id,
            workspace_path: ws.path(),
            conversation_id: &conversation_id,
            kind: "user",
            user_inputs: std::slice::from_ref(&fail_input),
            wake_events: &[],
            holds_lease: true,
            manual_trial: false,
            worker_model_selection: Value::Null,
        };
        let mut fail_content = TurnContent::default();
        let ctx = crate::runner::logical::LogicalTurn::fixture_for(
            &host,
            &workspace_id,
            "in-2",
            Some(RuntimeKind::Codex),
        );
        ctx.external_launch().unwrap();
        let fail_prepared = ctx
            .clone()
            .scoped(|| runner.prepare_external_turn_input(&fail_opts, None))
            .unwrap();
        let fail_frozen = RuntimeFrozenIdentity {
            run_id: fail_prepared.turn_id.clone(),
            turn_id: fail_prepared.turn_id.clone(),
            attempt_id: fail_prepared.turn_id.clone(),
            ..frozen.clone()
        };
        let failed = ctx
            .clone()
            .scoped(|| {
                runner.settle_external_turn(
                    &fail_opts,
                    &fail_frozen,
                    &fail_prepared,
                    "reply-fail",
                    &mut fail_content,
                    Err(ProjectError::code("codex_turn_failed")),
                )
            })
            .unwrap();
        ctx.end_external(peer_store::matter::v10::ExternalExit::Unconfirmed(None))
            .unwrap();
        assert!(matches!(failed.end, TurnEndKind::Failed { .. }));
        assert!(failed.failure_hold.is_none());
        assert!(
            !failed.halt_foreground,
            "ordinary non-hold external failure must not halt queued inputs"
        );

        // The unconfirmed exit fences this conversation. Test the independent
        // AuthRejected signal on a fresh Bot with no unresolved effects.
        let ws = tempfile::tempdir().unwrap();
        let (entry, profile) = host.bind_workspace(ws.path(), Some("Auth Bot")).unwrap();
        let workspace_id = entry.workspace_id;
        let conversation_id = host.logical_main(&profile).unwrap();
        let mut auth_input = input.clone();
        auth_input.input_id = "in-3".into();
        auth_input.workspace_id = workspace_id.clone();
        let auth_opts = RunTurnOptions {
            workspace_id: &workspace_id,
            workspace_path: ws.path(),
            conversation_id: &conversation_id,
            kind: "user",
            user_inputs: std::slice::from_ref(&auth_input),
            wake_events: &[],
            holds_lease: true,
            manual_trial: false,
            worker_model_selection: Value::Null,
        };
        let mut auth_content = TurnContent::default();
        let ctx = crate::runner::logical::LogicalTurn::fixture_for(
            &host,
            &workspace_id,
            "in-3",
            Some(RuntimeKind::Codex),
        );
        ctx.external_launch().unwrap();
        let auth_prepared = ctx
            .clone()
            .scoped(|| runner.prepare_external_turn_input(&auth_opts, None))
            .unwrap();
        let auth_frozen = RuntimeFrozenIdentity {
            run_id: auth_prepared.turn_id.clone(),
            turn_id: auth_prepared.turn_id.clone(),
            attempt_id: auth_prepared.turn_id.clone(),
            ..frozen
        };
        let auth_failed = ctx
            .clone()
            .scoped(|| {
                runner.settle_external_turn(
                    &auth_opts,
                    &auth_frozen,
                    &auth_prepared,
                    "reply-auth",
                    &mut auth_content,
                    Err(ProjectError::code("codex_unauthorized")),
                )
            })
            .unwrap();
        assert!(matches!(
            auth_failed.failure_hold,
            Some(FailureHoldSignal::AuthRejected)
        ));
        assert!(auth_failed.halt_foreground);
    }

    #[test]
    fn only_successful_external_turns_commit_bot_wake_ids() {
        for (phase, result) in [
            ("error", Err(ProjectError::code("codex_rate_limit"))),
            ("stopped", Err(ProjectError::code("CANCELLED"))),
            ("done", Ok(())),
        ] {
            let home = tempfile::tempdir().unwrap();
            let ws = tempfile::tempdir().unwrap();
            let host = crate::NativeProjectHost::new(home.path(), "test", Some(1)).unwrap();
            let (entry, profile) = host.bind_workspace(ws.path(), Some("Wake Bot")).unwrap();
            let conversation = host.logical_main(&profile).unwrap();
            let runner = host.runner();
            let events = [
                json!({"eventId":"wait-wake-w","botWaitId":"w","kind":"wait_expired"}),
                json!({"eventId":"notice","kind":"session_ended"}),
            ];
            let opts = RunTurnOptions {
                workspace_id: &entry.workspace_id,
                workspace_path: ws.path(),
                conversation_id: &conversation,
                kind: "wake",
                user_inputs: &[],
                wake_events: &events,
                holds_lease: true,
                manual_trial: false,
                worker_model_selection: Value::Null,
            };
            use peer_store::matter::v10 as db;
            host.ensure_lease(&entry.workspace_id).unwrap();
            let mut k = db::MatterKernelV10::open_live(home.path()).unwrap();
            let writer = k
                .workspace_writer_state(&entry.workspace_id)
                .unwrap()
                .unwrap();
            let fence = db::Fence {
                workspace: &entry.workspace_id,
                owner: host.host_id(),
                generation: writer.generation,
                now: chrono::Utc::now().timestamp_millis(),
            };
            let bot = profile.registration_id.as_deref().unwrap();
            let db::BackgroundClaim::New { attempt, turn } = k
                .claim_background(
                    fence,
                    bot,
                    &conversation,
                    0,
                    &["wait-wake-w".into(), "notice".into()],
                    &"a".repeat(64),
                    None,
                )
                .unwrap()
            else {
                panic!()
            };
            let ctx = crate::runner::logical::LogicalTurn::for_background(
                home.path(),
                fence,
                bot,
                &conversation,
                0,
                attempt,
                turn,
            )
            .unwrap();
            let prepared = ctx
                .clone()
                .scoped(|| runner.prepare_external_turn_input(&opts, Some(phase)))
                .unwrap();
            let frozen = serde_json::from_value(json!({
                "runRuntimeKind":RuntimeKind::Codex,"runtimeInstanceId":"local:codex",
                "runId":prepared.turn_id,"turnId":prepared.turn_id,"attemptId":prepared.turn_id
            }))
            .unwrap();
            let mut content = TurnContent {
                reply: "ready".into(),
                ..Default::default()
            };
            ctx.clone()
                .scoped(|| {
                    runner.settle_external_turn(
                        &opts,
                        &frozen,
                        &prepared,
                        "wake-reply",
                        &mut content,
                        result,
                    )
                })
                .unwrap();
            let turn = ctx.saved_fixture();
            assert_eq!(turn["meta"]["diagnosticTiming"]["outcome"], phase);
            if phase == "done" {
                assert_eq!(turn["meta"]["wakeEventIds"], json!(prepared.wake_event_ids));
            } else {
                assert!(turn["meta"].get("wakeEventIds").is_none());
            }
        }
    }

    #[test]
    fn prepare_external_turn_input_formats_wake_events_and_redacts_secrets() {
        let home = tempfile::tempdir().unwrap();
        let ws = tempfile::tempdir().unwrap();
        let host = crate::NativeProjectHost::new(home.path(), "test", Some(1)).unwrap();
        let (entry, profile) = host.bind_workspace(ws.path(), Some("Wake Bot")).unwrap();
        let workspace_id = entry.workspace_id;
        let conversation_id = profile.agent_conversation_id.unwrap();
        let runner = host.runner();

        let wake_events = vec![
            json!({
                "eventId": "ev-worker-1",
                "kind": "session_ended",
                "sessionId": "sess-worker-1",
                "payload": {
                    "summary": "Done with Authorization: Bearer sk-proj-supersecret1234567890abcdef"
                }
            }),
            json!({
                "eventId": "notice-2",
                "kind": "session_ended",
                "payload": {
                    "summary": "Review completed."
                }
            }),
        ];
        let opts = RunTurnOptions {
            workspace_id: &workspace_id,
            workspace_path: ws.path(),
            conversation_id: &conversation_id,
            kind: "wake",
            user_inputs: &[],
            wake_events: &wake_events,
            holds_lease: true,
            manual_trial: false,
            worker_model_selection: Value::Null,
        };
        let prepared = runner.prepare_external_turn_input(&opts, None).unwrap();
        assert!(prepared.is_wake);
        assert!(prepared.reply_to.is_empty());
        assert_eq!(prepared.wake_event_ids, vec!["ev-worker-1", "notice-2"]);
        assert!(prepared.input.text.contains("sess-worker-1"));
        assert!(
            !prepared
                .input
                .text
                .contains("sk-proj-supersecret1234567890abcdef"),
            "wake prompt must redact secrets: {}",
            prepared.input.text
        );
    }
}

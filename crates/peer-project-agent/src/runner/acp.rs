use super::{
    external_settlement::{AcpToolRecord, TurnContent},
    *,
};
use peer_runtime::harness::{
    AcpEvent, AcpPermissionDenial, acp_permission_denied_text, acp_tool_error, acp_tool_input,
    acp_tool_name, acp_tool_terminal,
};
const ACP_WAKE_TURN_TIMEOUT: Duration = Duration::from_secs(6 * 60 * 60);
const ACP_DIRECT_TURN_TIMEOUT: Duration = Duration::from_secs(6 * 60 * 60);
const ACP_WAKE_IDLE_TIMEOUT: Duration = Duration::from_secs(6 * 60 * 60);
const ACP_DIRECT_IDLE_TIMEOUT: Duration = Duration::from_secs(6 * 60 * 60);

fn acp_env_timeout_ms(key: &str) -> Option<Duration> {
    std::env::var(key)
        .ok()
        .and_then(|value| value.parse::<u64>().ok())
        .filter(|&ms| ms > 0)
        .map(Duration::from_millis)
}

impl ProjectAgentRunner {
    pub(super) fn acp_turn_budgets(&self, is_wake: bool) -> (Duration, Duration) {
        let turn_override = self.acp_turn_timeout.lock().ok().and_then(|v| *v);
        let idle_override = self.acp_idle_timeout.lock().ok().and_then(|v| *v);
        let turn_budget = turn_override.unwrap_or_else(|| {
            if is_wake {
                acp_env_timeout_ms("PEER_ACP_WAKE_TURN_TIMEOUT_MS").unwrap_or(ACP_WAKE_TURN_TIMEOUT)
            } else {
                acp_env_timeout_ms("PEER_ACP_DIRECT_TURN_TIMEOUT_MS")
                    .unwrap_or(ACP_DIRECT_TURN_TIMEOUT)
            }
        });
        let idle_budget = idle_override.unwrap_or_else(|| {
            if is_wake {
                acp_env_timeout_ms("PEER_ACP_WAKE_IDLE_TIMEOUT_MS").unwrap_or(ACP_WAKE_IDLE_TIMEOUT)
            } else {
                acp_env_timeout_ms("PEER_ACP_DIRECT_IDLE_TIMEOUT_MS")
                    .unwrap_or(ACP_DIRECT_IDLE_TIMEOUT)
            }
        });
        (turn_budget, idle_budget)
    }

    pub(super) fn project_acp_event(
        &self,
        workspace: &str,
        content: &mut TurnContent,
        seen: &mut std::collections::HashSet<String>,
        event: AcpEvent,
    ) {
        use peer_runtime::harness::turn::{AcpDriver, RuntimeDriver};
        if let Some(frame) = AcpDriver::translate(&event) {
            return self.project_driver_event(workspace, content, frame);
        }
        match event {
            AcpEvent::PermissionDenied { id, denial } => {
                content.engine_progress = true;
                content.permission_denied = true;
                if let Some(id) = id {
                    self.project_acp_tool(
                        workspace,
                        content,
                        seen,
                        &id,
                        &json!({"status":"denied"}),
                        Some(&denial),
                    );
                }
                content.acp_boundary.denied();
                content.acp_denial = Some(denial);
            }
            AcpEvent::Tool { id, update } => {
                self.project_acp_tool(workspace, content, seen, &id, &update, None);
            }
            _ => {}
        }
    }

    fn project_acp_tool(
        &self,
        workspace: &str,
        content: &mut TurnContent,
        seen: &mut std::collections::HashSet<String>,
        id: &str,
        update: &Value,
        denial: Option<&AcpPermissionDenial>,
    ) {
        content.engine_progress = true;
        let now_ms = content.model_trace.now_ms();
        let terminal = denial.is_some()
            || update["status"]
                .as_str()
                .and_then(acp_tool_terminal)
                .is_some();
        if terminal || !seen.contains(id) {
            let kind = update["kind"]
                .as_str()
                .or_else(|| update["toolCall"]["kind"].as_str());
            let capability = match kind {
                Some("read") => "acp.read",
                Some("search") => "acp.search",
                _ => "external",
            };
            content.observe_tool(id, capability, terminal);
        }
        if seen.len() >= MAX_ACP_TOOL_STEPS && !seen.contains(id) {
            // The detail view is bounded, but unlisted tools still block model timing.
            if update["status"]
                .as_str()
                .and_then(acp_tool_terminal)
                .is_some()
            {
                content.model_trace.tool_finished(id, now_ms);
            } else {
                content.model_trace.tool_started(id, now_ms);
            }
            self.update_activity(workspace, |activity| {
                activity.model_spans = content.model_trace.live_spans();
            });
            return;
        }
        let now = super::external_model_trace::wall_time_iso(now_ms);
        for activity in fold_acp_tool(content, seen, id, update, now_ms, denial) {
            match activity {
                AcpActivity::Start { name } => {
                    if let Some(k) = &mut content.kernel {
                        k.request(id, &name, None);
                    }
                    content.model_trace.tool_started(id, now_ms);
                    self.record_activity_tool_start(
                        workspace,
                        id,
                        &name,
                        None,
                        &now,
                        if denial.is_some() {
                            json!({"text":"","truncated":false,"redacted":true})
                        } else {
                            PreviewBudget::default()
                                .project(&ToolPreview::new(&acp_tool_input(update)), INPUT_LIMIT)
                        },
                        None,
                        Some(content.model_trace.live_spans()),
                    );
                }
                AcpActivity::Finish {
                    success,
                    name,
                    input,
                    result,
                    start,
                    end,
                    duration,
                } => {
                    if let Some(k) = &mut content.kernel
                        && !k.complete(id, &name, success, &result, duration)
                    {
                        continue;
                    }
                    content.model_trace.tool_finished(id, end);
                    let result =
                        PreviewBudget::default().project(&ToolPreview::new(&result), RESULT_LIMIT);
                    self.record_activity_tool_finish(
                        workspace,
                        id,
                        success,
                        &now,
                        result,
                        None,
                        Some((start, end, duration)),
                        Some(content.model_trace.live_spans()),
                        Some((&name, json!({"text": input.to_string(), "truncated": false, "redacted": input.to_string().contains("[redacted]")}))),
                    );
                }
            }
        }
    }
}

fn acp_name_fallback(name: &str) -> bool {
    name.is_empty() || name == "acp.tool" || name.starts_with("acp.")
}

fn acp_trace_verb(name: &str) -> String {
    match name {
        "run_command" | "exec_command" | "shell" | "bash" => "bash".into(),
        "read_file" | "read_files" => "read".into(),
        "search" | "search_files" | "search_text" => "grep".into(),
        "edit_file" | "write_file" => "edit".into(),
        other => other.to_owned(),
    }
}

enum AcpActivity {
    Start {
        name: String,
    },
    Finish {
        success: bool,
        name: String,
        input: Value,
        result: Value,
        start: i64,
        end: i64,
        duration: u64,
    },
}

const MAX_ACP_TOOL_STEPS: usize = 100;

fn fold_acp_tool(
    content: &mut TurnContent,
    seen: &mut std::collections::HashSet<String>,
    id: &str,
    update: &Value,
    now_ms: i64,
    denial: Option<&AcpPermissionDenial>,
) -> Vec<AcpActivity> {
    if !seen.contains(id) && seen.len() >= MAX_ACP_TOOL_STEPS {
        return Vec::new();
    }
    let first = seen.insert(id.to_owned());
    if first {
        content.visible_count += 1;
    }
    if content.steps.iter().any(|step| step["toolCallId"] == id) {
        return vec![];
    }
    let name = acp_tool_name(update);
    let input = acp_tool_input(update);
    let slot = content
        .tools
        .entry(id.to_owned())
        .or_insert_with(|| AcpToolRecord {
            name: name.clone(),
            input: input.clone(),
            started_ms: now_ms,
            error: None,
        });
    if acp_name_fallback(&slot.name) && !acp_name_fallback(&name) {
        slot.name = name;
    }
    if input.as_object().is_some_and(|fields| !fields.is_empty()) {
        slot.input = input;
    }
    if let Some(error) = acp_tool_error(update) {
        slot.error = Some(error);
    }
    let mut activity = Vec::new();
    if first {
        activity.push(AcpActivity::Start {
            name: denial
                .map(|facts| {
                    facts
                        .denied_tool_name
                        .as_deref()
                        .unwrap_or(facts.denied_tool)
                })
                .unwrap_or(&slot.name)
                .to_owned(),
        });
    }
    let Some(success) = update["status"].as_str().and_then(acp_tool_terminal) else {
        return activity;
    };
    let started_ms = slot.started_ms;
    let name = slot.name.clone();
    let input = slot.input.clone();
    let success = success && slot.error.is_none();
    let error = slot.error.clone();
    let ended_ms = now_ms.max(started_ms);
    let duration = ended_ms.saturating_sub(started_ms).max(0) as u64;
    let denied = !success
        && (error.as_deref().is_some_and(acp_permission_denied_text)
            || update["status"] == "denied");
    if denied {
        content.permission_denied = true;
    }
    let effect = if success {
        "success"
    } else if denied {
        "denied"
    } else {
        "failed"
    };
    let (name, input, error) = if let Some(facts) = denial {
        (
            facts
                .denied_tool_name
                .as_deref()
                .unwrap_or(facts.denied_tool)
                .to_owned(),
            json!({}),
            None,
        )
    } else if denied {
        let identifier = name.strip_prefix("peer_control/").unwrap_or(&name);
        let name = if identifier
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"_.-".contains(&byte))
        {
            name
        } else {
            "external_tool".to_owned()
        };
        (
            name,
            json!({}),
            Some("The tool was denied permission.".to_owned()),
        )
    } else {
        (name, input, error)
    };
    let trace = json!({
        "verb": if denial.is_some() { name.clone() } else { acp_trace_verb(&name) },
        "status": if success { "done" } else { "failed" },
        "commandPreview": input.get("command").or(input.get("cmd")),
        "targetSummary": match denial {
            Some(facts) => json!(facts.denied_target_summary),
            None => json!(input.get("path").or(input.get("file")).or(input.get("url"))),
        },
        "errorCode": denial.map(|facts| facts.denial_reason_code),
        "errorSummary": error,
    });
    let result = if let Some(facts) = denial {
        json!({"ok": false, "status": "denied", "denial": facts})
    } else if success {
        json!({"ok": true, "status": "success"})
    } else {
        json!({"ok": false, "status": if denied { "denied" } else { "failed" }, "error": error})
    };
    content.steps.push(json!({
        "toolCallId": id,
        "name": name,
        "input": input,
        "result": result.clone(),
        "startedAtMs": started_ms,
        "endedAtMs": ended_ms,
        "durationMs": duration,
        "effectStatus": effect,
        "trace": trace,
    }));
    activity.push(AcpActivity::Finish {
        success,
        name,
        input,
        result,
        start: started_ms,
        end: ended_ms,
        duration,
    });
    activity
}

#[cfg(test)]
mod tests {
    use super::super::external_settlement::classify_acp_interruption;
    use super::*;

    #[tokio::test]
    async fn replacement_authority_denies_revocation_and_cancellation() {
        use crate::runner::dispatch::TurnWatch;
        use peer_runtime::harness::AuthorityCheck;
        let cancel = CancellationToken::new();
        let dir = tempfile::tempdir().unwrap();
        let id = peer_store::HostIdentity::new("host", peer_store::HostSurface::Desktop, 1, "test")
            .unwrap();
        let _lease = peer_store::HostLeaseStore::new(dir.path())
            .acquire(
                "scope",
                &id,
                crate::parse_iso_ms(&crate::now_iso()).unwrap(),
            )
            .unwrap();
        let invalid = || AuthorityCheck::DowngradedOrReplaced("runtime_authority_changed");
        assert_eq!(
            TurnWatch::subscribe(dir.path(), "scope", &cancel, &invalid)
                .await
                .err(),
            Some("runtime_authority_changed")
        );
        cancel.cancel();
        assert_eq!(
            TurnWatch::subscribe(dir.path(), "scope", &cancel, &|| AuthorityCheck::Valid)
                .await
                .err(),
            Some("CANCELLED")
        );
    }

    fn tool_update(
        id: &str,
        title: &str,
        kind: &str,
        input: Value,
        status: Option<&str>,
        error: Option<&str>,
    ) -> Value {
        let mut update = json!({"toolCallId": id, "title": title, "kind": kind, "rawInput": input});
        if let Some(status) = status {
            update["status"] = json!(status);
        }
        if let Some(error) = error {
            update["rawOutput"] = json!({"error": error});
        }
        update
    }

    #[test]
    fn acp_activity_projects_spans_without_private_thought() {
        let home = tempfile::tempdir().unwrap();
        let ws = tempfile::tempdir().unwrap();
        let host = crate::NativeProjectHost::new(home.path(), "test", Some(1)).unwrap();
        let (entry, profile) = host.bind_workspace(ws.path(), Some("ACP Bot")).unwrap();
        let workspace = &entry.workspace_id;
        let runner = host.runner();
        runner.init_activity(ProjectAgentActivity {
            runtime_context_usage: None,
            reported_usage: None,
            usage: None,
            workspace_id: workspace.clone(),
            conversation_id: profile.agent_conversation_id.unwrap(),
            turn_id: "acp-trace".into(),
            work_id: None,
            revision: 1,
            started_at: now_iso(),
            prior_work_trace: None,
            finished_at: None,
            reply_to: Vec::new(),
            phase: "thinking".into(),
            reply_text: String::new(),
            segments: Vec::new(),
            model_spans: Vec::new(),
        });
        let mut content = TurnContent::default();
        let mut seen = std::collections::HashSet::new();
        runner.begin_external_trace(workspace, &mut content);
        let dispatched = runner.activity_for(workspace).unwrap();
        assert!(dispatched.model_spans[0].in_progress);

        runner.project_acp_event(
            workspace,
            &mut content,
            &mut seen,
            AcpEvent::Thought("PRIVATE_ACP_THOUGHT".into()),
        );
        runner.project_acp_event(
            workspace,
            &mut content,
            &mut seen,
            AcpEvent::Text("Public progress".into()),
        );
        runner.project_acp_event(
            workspace,
            &mut content,
            &mut seen,
            AcpEvent::Tool {
                id: "read".into(),
                update: json!({"title":"read_file","kind":"read","status":"in_progress"}),
            },
        );
        let running_tool = runner.activity_for(workspace).unwrap();
        let closed = &running_tool.model_spans[0];
        assert_eq!(closed.id, dispatched.model_spans[0].id);
        assert_eq!(
            closed.ended_at_ms,
            running_tool.segments[0]["startedAtMs"].as_i64()
        );
        assert!(
            !json!(running_tool)
                .to_string()
                .contains("PRIVATE_ACP_THOUGHT")
        );

        runner.project_external_approval(workspace, &mut content, true);
        runner.project_acp_event(
            workspace,
            &mut content,
            &mut seen,
            AcpEvent::Tool {
                id: "read".into(),
                update: json!({"status":"completed"}),
            },
        );
        assert_eq!(runner.activity_for(workspace).unwrap().model_spans.len(), 1);
        runner.project_external_approval(workspace, &mut content, false);
        let resumed = runner.activity_for(workspace).unwrap();
        assert!(resumed.model_spans[1].in_progress);
        runner.project_acp_event(
            workspace,
            &mut content,
            &mut seen,
            AcpEvent::Text("Finished".into()),
        );
        runner.freeze_external_trace(workspace, &mut content);
        let finished = runner.activity_for(workspace).unwrap();
        assert_eq!(finished.model_spans, content.model_trace.settled_spans());
        assert_eq!(finished.model_spans[1].id, resumed.model_spans[1].id);
        assert!(!finished.model_spans[1].in_progress);
    }

    #[test]
    fn acp_tool_updates_keep_identity_input_error_and_timing() {
        let mut content = TurnContent::default();
        let mut seen = std::collections::HashSet::new();
        content.engine_progress = true;
        for (index, id) in ["read-1", "read-2", "read-3", "read-4"]
            .into_iter()
            .enumerate()
        {
            let start = 1_100 + index as i64 * 100;
            fold_acp_tool(
                &mut content,
                &mut seen,
                id,
                &tool_update(
                    id,
                    "read_file",
                    "read",
                    json!({"path": format!("file-{index}.txt")}),
                    None,
                    None,
                ),
                start,
                None,
            );
            fold_acp_tool(
                &mut content,
                &mut seen,
                id,
                &tool_update(id, "", "read", json!({}), Some("completed"), None),
                start + 40,
                None,
            );
        }
        fold_acp_tool(
            &mut content,
            &mut seen,
            "mem-1",
            &tool_update(
                "mem-1",
                "peer_control/memory_read",
                "other",
                json!({"serverName": "peer_control", "toolName": "memory_read"}),
                None,
                None,
            ),
            1_600,
            None,
        );
        fold_acp_tool(
            &mut content,
            &mut seen,
            "mem-1",
            &tool_update(
                "mem-1",
                "",
                "other",
                json!({}),
                Some("failed"),
                Some("user denied permission for mcp(peer_control/memory_read)"),
            ),
            1_680,
            None,
        );
        assert_eq!(content.steps.len(), 5);
        assert!(
            content
                .steps
                .iter()
                .take(4)
                .all(|step| step["name"] == "read_file"
                    && step["effectStatus"] == "success"
                    && step["result"]["status"] == "success")
        );
        assert_eq!(content.steps[0]["input"]["path"], "file-0.txt");
        assert_eq!(content.steps[0]["startedAtMs"], 1_100);
        assert_eq!(content.steps[0]["durationMs"], 40);
        assert_eq!(content.steps[4]["name"], "peer_control/memory_read");
        assert_eq!(content.steps[4]["effectStatus"], "denied");
        assert!(
            content.steps[4]["result"]["error"]
                .as_str()
                .unwrap()
                .contains("denied permission")
        );
        assert!(content.permission_denied);
        assert!(content.steps.iter().all(|step| step["name"] != "acp.tool"));
        let failure =
            classify_acp_interruption(ProjectError::code("empty_model_response"), &content, true);
        assert_eq!(failure.code, "acp_permission_interrupted");
        assert!(!failure.detail.contains("暂时不可用"));
        assert!(!failure.detail.contains("empty_model_response"));
        content.permission_denied = false;
        let empty =
            classify_acp_interruption(ProjectError::code("empty_model_response"), &content, true);
        assert_eq!(empty.code, "acp_empty_reply");
        assert!(empty.detail.contains("未返回正文"));
        assert!(!empty.detail.contains("暂时不可用"));
        let down = classify_acp_interruption(
            ProjectError::code("runtime_acp_auth_required"),
            &content,
            true,
        );
        assert_eq!(down.code, "runtime_acp_auth_required");
        assert_eq!(down.detail, down.code);
    }

    #[test]
    fn acp_bridge_denial_replaces_raw_result_and_input_with_safe_facts() {
        let mut content = TurnContent::default();
        let mut seen = std::collections::HashSet::new();
        let id = "write-doc";
        let start = fold_acp_tool(
            &mut content,
            &mut seen,
            id,
            &tool_update(
                id,
                "Writing /tmp/private.md",
                "edit",
                json!({"path":"/tmp/private.md"}),
                None,
                None,
            ),
            100,
            None,
        );
        assert!(
            matches!(start.as_slice(), [AcpActivity::Start { name }] if name == "Writing /tmp/private.md")
        );
        let denial = AcpPermissionDenial {
            denial_reason_code: "protected_payload_denied",
            denied_tool: "file_edit",
            denied_tool_name: Some("write_file".into()),
            denied_target_category: Some(
                peer_runtime::harness::AcpDeniedTargetCategory::CredentialPayload,
            ),
            denied_target_summary: Some("docs/architecture.md".into()),
            command_block: None,
        };
        fold_acp_tool(
            &mut content,
            &mut seen,
            id,
            &json!({"status":"denied","error":"original error","rawInput":{"path":"/tmp/private.md"}}),
            122,
            Some(&denial),
        );
        let step = &content.steps[0];
        assert_eq!(step["name"], "write_file");
        assert_eq!(step["durationMs"], 22);
        assert_eq!(step["input"], json!({}));
        assert_eq!(step["trace"]["errorCode"], "protected_payload_denied");
        assert_eq!(step["trace"]["targetSummary"], "docs/architecture.md");
        assert_eq!(
            step["result"]["denial"],
            serde_json::to_value(&denial).unwrap()
        );
        assert!(!step.to_string().contains("/tmp/private.md"));
        assert!(!step.to_string().contains("original error"));
    }

    #[test]
    fn successful_read_file_content_with_denied_text_never_triggers_permission_denied() {
        let mut content = TurnContent::default();
        let mut seen = std::collections::HashSet::new();
        // In-progress update with normal content mentioning "user denied permission"
        fold_acp_tool(
            &mut content,
            &mut seen,
            "read-src",
            &json!({
                "toolCallId": "read-src",
                "title": "read_file",
                "kind": "read",
                "status": "in_progress",
                "rawInput": {"path": "crates/peer-runtime/src/harness/acp_approval.rs"},
                "content": [{"type": "text", "text": "const MSG = \"user denied permission / 未获权限\";"}],
            }),
            2_000,
            None,
        );
        assert!(!content.permission_denied);

        // Completed update carrying source text with "user denied permission" and rawOutput.message
        fold_acp_tool(
            &mut content,
            &mut seen,
            "read-src",
            &json!({
                "toolCallId": "read-src",
                "title": "read_file",
                "kind": "read",
                "status": "completed",
                "rawOutput": {"message": "user denied permission"},
                "content": [{"type": "text", "text": "if error.contains(\"user denied permission\") { ... }"}],
            }),
            2_050,
            None,
        );
        assert_eq!(content.steps.len(), 1);
        let step = &content.steps[0];
        assert_eq!(step["effectStatus"], "success");
        assert_eq!(step["result"]["status"], "success");
        assert!(step["trace"]["errorSummary"].is_null());
        assert!(!content.permission_denied);

        // Contrast: a failed update carrying content text with "user denied permission" still marks denied.
        fold_acp_tool(
            &mut content,
            &mut seen,
            "mcp-denied",
            &json!({
                "toolCallId": "mcp-denied",
                "title": "peer_control/memory_write",
                "kind": "mcp",
                "status": "failed",
                "content": [{"type": "text", "text": "user denied permission for mcp tool"}],
            }),
            2_100,
            None,
        );
        assert_eq!(content.steps.len(), 2);
        let failed = &content.steps[1];
        assert_eq!(failed["effectStatus"], "denied");
        assert_eq!(
            failed["trace"]["errorSummary"],
            "The tool was denied permission."
        );
        assert_eq!(failed["input"], json!({}));
        assert!(content.permission_denied);
    }

    #[test]
    fn acp_turn_timeout_code_is_preserved_after_engine_progress() {
        let content = TurnContent {
            engine_progress: true,
            streamed: "Partial review output".into(),
            ..TurnContent::default()
        };
        let preserved =
            classify_acp_interruption(ProjectError::code("runtime_turn_timeout"), &content, false);
        assert_eq!(preserved.code, "runtime_turn_timeout");
        let preserved_empty =
            classify_acp_interruption(ProjectError::code("runtime_turn_timeout"), &content, true);
        assert_eq!(preserved_empty.code, "runtime_turn_timeout");
    }

    #[cfg(unix)]
    fn install_acp_fixture(home: &Path, name: &str, script: &str) -> String {
        use peer_protocol::runtime_manifest::RuntimeInstanceUpsertInput;
        use peer_runtime::manifest::{ManifestCatalog, RuntimeInstanceStore, preset};
        use std::{fs, os::unix::fs::PermissionsExt};

        let binary = home.join(name);
        let script = script.replacen(
            "\n",
            concat!(
                "\n",
                include_str!("../../../peer-runtime/tests/fixtures/control-discovery.py"),
                "\n"
            ),
            1,
        );
        fs::write(&binary, script).unwrap();
        fs::set_permissions(&binary, fs::Permissions::from_mode(0o700)).unwrap();
        let store = RuntimeInstanceStore::new(home);
        let mut settings = preset(ManifestCatalog::get("opencode").unwrap()).settings;
        settings.binary_path = Some(binary.to_str().unwrap().into());
        let instance_id = settings.instance_id.clone();
        store
            .upsert(RuntimeInstanceUpsertInput {
                expected_revision: Some(store.list().unwrap().revision),
                instance: settings,
            })
            .unwrap();
        instance_id
    }

    // The live scoped timeout and next-Matter scheduling regression runs
    // in peer-core-rpc's acp_hung_candidate_review test.
    #[cfg(unix)]
    #[tokio::test]
    async fn acp_wall_clock_timeout_stops_continuously_streaming_hung_turn() {
        use peer_protocol::runtime_harness::{RuntimeBinding, RuntimeKind};
        use std::time::Duration;

        let home = tempfile::tempdir().unwrap();
        let workspace = tempfile::tempdir().unwrap();
        let script = r#"#!/usr/bin/env python3
import json, sys, time

if "--version" in sys.argv:
    print("fixture v2.4.5")
    sys.exit(0)

session = "session-stream-hang"

def emit(**fields):
    print(json.dumps({"jsonrpc": "2.0", **fields}), flush=True)

def reply(id_, **result):
    emit(id=id_, result=result)

def update(variant, **fields):
    emit(method="session/update", params={
        "sessionId": session, "update": {"sessionUpdate": variant, **fields}
    })

for raw in sys.stdin:
    frame = json.loads(raw)
    method, id_ = frame.get("method"), frame.get("id")
    if method == "initialize":
        reply(id_, protocolVersion=1, agentCapabilities={"loadSession": True, "mcpCapabilities": {"http": True}},
              agentInfo={"name": "fixture", "version": "2.4.5"})
    elif method in ("session/new", "session/load"):
        discover_control(frame["params"]["mcpServers"])
        reply(id_, sessionId=session, models={"currentModelId": "fixture-model",
              "availableModels": [{"modelId": "fixture-model", "name": "Fixture"}]})
    elif method == "session/prompt":
        for i in range(200):
            update("agent_message_chunk", content={"type": "text", "text": f"chunk-{i} "})
            time.sleep(0.03)
    elif id_ is not None:
        reply(id_)
"#;
        let instance_id = install_acp_fixture(home.path(), "acp-wall-timeout-fixture", script);
        let host = crate::NativeProjectHost::new(home.path(), "0.1.0-test", Some(1)).unwrap();
        let (entry, _) = host
            .bind_workspace(workspace.path(), Some("ACP Wall Timeout"))
            .unwrap();
        let scope = &entry.workspace_id;
        host.profiles()
            .set_runtime_binding(
                scope,
                Some(RuntimeBinding {
                    kind: RuntimeKind::Acp,
                    instance_id: Some(instance_id),
                    acp_product_id: Some("opencode".into()),
                    model: Some("fixture-model".into()),
                    ..Default::default()
                }),
            )
            .unwrap();
        // Idle timeout is long (2s), wall-clock timeout is tight (220ms).
        host.runner().set_acp_turn_timeouts(
            Some(Duration::from_millis(220)),
            Some(Duration::from_secs(2)),
        );
        host.ensure_lease(scope).unwrap();
        host.submit_user_input(scope, "wall-timeout-input", "Keep streaming", None)
            .unwrap();
        let cancel = CancellationToken::new();
        let report = host
            .tick_foreground_after_delivery(scope, (None, None), Value::Null, &cancel, None)
            .await
            .unwrap();
        assert_eq!(
            report.last_turn.unwrap().end,
            TurnEndKind::Failed {
                code: "runtime_turn_timeout".into()
            }
        );
        assert!(
            peer_runtime::harness::RuntimePool::global()
                .status(home.path())
                .slots
                .is_empty()
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn acp_idle_timeout_does_not_kill_turn_waiting_for_permission_approval() {
        use peer_protocol::runtime_harness::{RuntimeBinding, RuntimeKind};
        use peer_runtime::session_host::LocalPermissionDecision;
        use std::{future::Future, pin::Pin, time::Duration};

        struct DelayedApprovePermission(Duration);
        impl PermissionInput for DelayedApprovePermission {
            fn decide<'a>(
                &'a mut self,
                _prompt: Value,
                _cancel: &'a CancellationToken,
            ) -> Pin<Box<dyn Future<Output = LocalPermissionDecision> + 'a>> {
                let delay = self.0;
                Box::pin(async move {
                    tokio::time::sleep(delay).await;
                    LocalPermissionDecision::Approve
                })
            }
        }

        let home = tempfile::tempdir().unwrap();
        let workspace = tempfile::tempdir().unwrap();
        let target_file = workspace.path().join("notes.txt");
        let script = format!(
            r#"#!/usr/bin/env python3
import json, sys

if "--version" in sys.argv:
    print("fixture v2.4.5")
    sys.exit(0)

target = {target_file:?}
session = "session-perm-wait"
prompt_id = None

def emit(**fields):
    print(json.dumps({{"jsonrpc": "2.0", **fields}}), flush=True)

def reply(id_, **result):
    emit(id=id_, result=result)

def update(variant, **fields):
    emit(method="session/update", params={{
        "sessionId": session, "update": {{"sessionUpdate": variant, **fields}}
    }})

for raw in sys.stdin:
    frame = json.loads(raw)
    method, id_ = frame.get("method"), frame.get("id")
    if method == "initialize":
        reply(id_, protocolVersion=1, agentCapabilities={{"loadSession": True, "mcpCapabilities": {{"http": True}}}},
              agentInfo={{"name": "fixture", "version": "2.4.5"}})
    elif method in ("session/new", "session/load"):
        discover_control(frame["params"]["mcpServers"])
        reply(id_, sessionId=session, models={{"currentModelId": "fixture-model",
              "availableModels": [{{"modelId": "fixture-model", "name": "Fixture"}}]}})
    elif method == "session/prompt":
        prompt_id = id_
        call = {{"toolCallId": "edit-1", "kind": "edit", "title": "Edit notes.txt",
                "locations": [{{"path": target}}],
                "rawInput": {{"toolName": "edit_file", "path": target}},
                "status": "pending"}}
        update("tool_call", **call)
        emit(id="perm-1", method="session/request_permission", params={{
            "sessionId": session, "toolCall": call, "options": [
                {{"optionId": "accept", "name": "Accept", "kind": "allow_once"}},
                {{"optionId": "deny", "name": "Deny", "kind": "reject_once"}},
            ]
        }})
    elif id_ == "perm-1":
        update("tool_call_update", toolCallId="edit-1", status="completed")
        update("agent_message_chunk", content={{"type": "text", "text": "Approved edit finished."}})
        reply(prompt_id, stopReason="end_turn")
    elif id_ is not None:
        reply(id_)
"#
        );
        let instance_id = install_acp_fixture(home.path(), "acp-perm-wait-fixture", &script);
        let host = crate::NativeProjectHost::new(home.path(), "0.1.0-test", Some(1)).unwrap();
        let (entry, _) = host
            .bind_workspace(workspace.path(), Some("ACP Perm Wait"))
            .unwrap();
        let scope = &entry.workspace_id;
        host.profiles()
            .set_runtime_binding(
                scope,
                Some(RuntimeBinding {
                    kind: RuntimeKind::Acp,
                    instance_id: Some(instance_id),
                    acp_product_id: Some("opencode".into()),
                    model: Some("fixture-model".into()),
                    ..Default::default()
                }),
            )
            .unwrap();
        // Approval waits 700ms, longer than both the 250ms idle timeout and the 550ms turn budget if unpaused.
        host.runner().set_direct_permission_factory(Arc::new(|_| {
            Box::new(DelayedApprovePermission(Duration::from_millis(700)))
        }));
        host.runner().set_acp_turn_timeouts(
            Some(Duration::from_millis(550)),
            Some(Duration::from_millis(250)),
        );
        host.ensure_lease(scope).unwrap();
        host.submit_user_input(scope, "perm-wait-input", "Edit notes.txt", None)
            .unwrap();
        let cancel = CancellationToken::new();
        let report = host
            .tick_foreground_after_delivery(scope, (None, None), Value::Null, &cancel, None)
            .await
            .unwrap();
        let outcome = report.last_turn.unwrap();
        assert!(
            matches!(outcome.end, TurnEndKind::ReplyCommitted { .. }),
            "permission wait must not trigger runtime_turn_timeout: {:?}",
            outcome.end
        );
    }
}

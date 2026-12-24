use super::*;
use std::sync::Mutex as StdMutex;
use tempfile::tempdir;

fn pacing_cost() -> ForegroundCost {
    ForegroundCost {
        first_admission: None,
        steps: 0,
        hint_count: 0,
        next_step: 5,
        next_elapsed: Duration::from_secs(20),
        strong_step: 10,
        strong_elapsed: Duration::from_secs(60),
        repeat_steps: 8,
        repeat_elapsed: Duration::from_secs(60),
    }
}

#[test]
fn foreground_time_hint_uses_the_first_monotonic_admission_once() {
    let start = Instant::now();
    let mut cost = pacing_cost();
    assert!(cost.hint(start + Duration::from_secs(20)).is_none());
    cost.observe(Some(start), true);
    assert!(cost.hint(start + Duration::from_secs(19)).is_none());
    let hint = cost.hint(start + Duration::from_secs(20)).unwrap();
    assert_eq!(hint.steps, 1);
    assert!(!hint.strong);
    let text = hint.render();
    assert!(text.starts_with("[Runtime pacing notice]"));
    assert!(!text.contains("context-tail"));
    assert!(!text.contains("sha256"));
    assert!(cost.hint(start + Duration::from_secs(59)).is_none());
    let again = cost.hint(start + Duration::from_secs(60)).unwrap();
    assert!(again.strong);
    assert!(again.render().contains("matter_dispatch"));
}

#[test]
fn foreground_step_hint_repeats_on_the_ladder() {
    let start = Instant::now();
    let mut cost = pacing_cost();
    for _ in 0..4 {
        cost.observe(Some(start), true);
    }
    assert!(cost.hint(start).is_none());
    cost.observe(Some(start), true);
    let first = cost.hint(start).unwrap();
    assert_eq!(first.steps, 5);
    assert!(!first.strong);
    for _ in 0..4 {
        cost.observe(Some(start), true);
    }
    assert!(cost.hint(start).is_none());
    cost.observe(Some(start), true);
    let second = cost.hint(start).unwrap();
    assert_eq!(second.steps, 10);
    assert!(second.strong);
    for _ in 0..7 {
        cost.observe(Some(start), true);
    }
    assert!(cost.hint(start).is_none());
    cost.observe(Some(start), true);
    let third = cost.hint(start).unwrap();
    assert_eq!(third.steps, 18);
    assert!(third.strong);
    assert!(!third.render().contains('<') && !third.render().contains("sha256"));
}

#[test]
fn global_personalization_style_and_system_instructions_reach_project_bot() {
    let dir = tempdir().unwrap();
    let workspace = tempdir().unwrap();
    std::fs::write(
        dir.path().join("settings.json"),
        json!({
            "schemaVersion": 3,
            "systemInstructions": "先给结论，少用内部术语。",
            "shortcuts": { "toggleSidebar": "Cmd+\\" },
            "projectAgent": {
                "shell": "bots",
                "interactiveResults": true,
                "communicationStyle": "concise"
            }
        })
        .to_string(),
    )
    .unwrap();

    let global_style = read_global_communication_style(dir.path());
    assert_eq!(global_style, "concise");

    let (mut profile, _) = BotProfileStore::new(dir.path())
        .create(&crate::CreateBotProfile {
            workspace_id: "ws-style-inherit",
            display_name: "Demo",
            managed: false,
            agent_conversation_id: "conv-1",
            avatar_salt: "salt",
        })
        .unwrap();
    // Unset or "inherit" follows global default ("concise")
    assert_eq!(
        profile.effective_communication_style(&global_style),
        "concise"
    );
    profile.communication_style = Some("inherit".to_owned());
    assert_eq!(
        profile.effective_communication_style(&global_style),
        "concise"
    );
    // Explicit per-bot override wins over global default
    profile.communication_style = Some("technical".to_owned());
    assert_eq!(
        profile.effective_communication_style(&global_style),
        "technical"
    );

    // Desktop-only keys in settings.json must NOT prevent systemInstructions from loading
    let cancel = CancellationToken::new();
    let instructions =
        ProjectInstructions::observe_desktop_host(workspace.path(), dir.path(), None, &cancel)
            .expect("observe_desktop_host succeeds with desktop keys");
    let rendered = instructions
        .sections()
        .into_iter()
        .map(|s| s.to_string())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        rendered.contains("先给结论，少用内部术语。"),
        "systemInstructions must reach project bot instructions, got: {rendered}"
    );
}

#[test]
fn per_workspace_activity_and_listener_emit_status_transitions() {
    let dir = tempdir().unwrap();
    let sup = Arc::new(SessionSupervisor::new(dir.path(), None));
    let runner = ProjectAgentRunner::new(dir.path(), sup);
    let events: Arc<StdMutex<Vec<(String, String, u64)>>> = Arc::new(StdMutex::new(Vec::new()));
    let events_cb = Arc::clone(&events);
    runner.set_activity_listener(Some(Arc::new(move |act, status| {
        events_cb
            .lock()
            .unwrap()
            .push((act.workspace_id, status, act.revision));
    })));

    runner.init_activity(ProjectAgentActivity {
        runtime_context_usage: None,
        reported_usage: None,
        usage: None,
        workspace_id: "ws-a".into(),
        conversation_id: "conv-a".into(),
        turn_id: "turn-a".into(),
        work_id: Some("work-a".into()),
        revision: 1,
        started_at: "2026-11-22T00:00:00.000Z".into(),
        prior_work_trace: None,
        finished_at: None,
        reply_to: vec![],
        phase: "thinking".into(),
        reply_text: String::new(),
        segments: vec![],
        model_spans: vec![],
    });
    let serialized_a = serde_json::to_value(runner.activity_for("ws-a").unwrap()).unwrap();
    assert_eq!(serialized_a["segments"], json!([]));
    assert_eq!(serialized_a["workId"], json!("work-a"));

    runner.init_activity(ProjectAgentActivity {
        runtime_context_usage: None,
        reported_usage: None,
        usage: None,
        workspace_id: "ws-b".into(),
        conversation_id: "conv-b".into(),
        turn_id: "turn-b".into(),
        work_id: None,
        revision: 1,
        started_at: "2026-11-22T00:00:00.000Z".into(),
        prior_work_trace: None,
        finished_at: None,
        reply_to: vec![],
        phase: "waiting".into(),
        reply_text: String::new(),
        segments: vec![],
        model_spans: vec![],
    });
    runner.record_activity_tool_start(
        "ws-a",
        "tc-1",
        "read_file",
        None,
        "2026-11-22T00:00:01.000Z",
        PreviewBudget::default().project(&ToolPreview::new(&Value::Null), INPUT_LIMIT),
        None,
        None,
    );
    assert_eq!(
        runner.activity_for("ws-a").unwrap().segments,
        vec![json!({
            "kind": "tool",
            "id": "tc-1",
            "name": "read_file",
            "status": "running",
            "startedAt": "2026-11-22T00:00:01.000Z",
            "startedAtMs": 1_795_305_601_000_i64,
            "input": {"text": "", "redacted": false, "truncated": false},
        })]
    );
    runner.record_activity_tool_finish(
        "ws-a",
        "tc-1",
        true,
        "2026-11-22T00:00:02.000Z",
        PreviewBudget::default()
            .project(&ToolPreview::new(&json!("fixture content")), RESULT_LIMIT),
        None,
        None,
        None,
        None,
    );
    assert_eq!(
        runner.activity_for("ws-a").unwrap().segments,
        vec![json!({
            "kind": "tool",
            "id": "tc-1",
            "name": "read_file",
            "status": "done",
            "startedAt": "2026-11-22T00:00:01.000Z",
            "finishedAt": "2026-11-22T00:00:02.000Z",
            "startedAtMs": 1_795_305_601_000_i64,
            "endedAtMs": 1_795_305_602_000_i64,
            "durationMs": 1_000,
            "input": {"text": "", "redacted": false, "truncated": false},
            "result": {"text": "fixture content", "redacted": false, "truncated": false},
        })]
    );
    runner.set_activity_phase("ws-a", "responding", Some("hello"), false);
    runner.set_activity_phase("ws-a", "done", None, true);

    assert_eq!(runner.status_for("ws-a").as_deref(), Some("idle"));
    assert_eq!(
        runner.status_for("ws-b").as_deref(),
        Some("waiting_provider")
    );
    assert_eq!(runner.activity_for("ws-a").unwrap().reply_text, "hello");
    let log = events.lock().unwrap();
    assert_eq!(log.len(), 6);
    assert_eq!(log[2], ("ws-a".to_owned(), "thinking".to_owned(), 2));
    assert_eq!(log[3], ("ws-a".to_owned(), "thinking".to_owned(), 3));
    assert_eq!(log[4], ("ws-a".to_owned(), "thinking".to_owned(), 4));
    assert_eq!(log[5], ("ws-a".to_owned(), "idle".to_owned(), 5));
    drop(log);

    runner.dispose_activity("ws-a");
    assert!(runner.activity_for("ws-a").is_none());
    assert_eq!(runner.status_for("ws-a").as_deref(), Some("idle"));
    assert!(runner.activity_for("ws-b").is_some());
    runner.dispose_activity("ws-b");
    assert!(runner.activity_for("ws-b").is_none());
    assert_eq!(runner.status_for("ws-b").as_deref(), Some("idle"));
    let log = events.lock().unwrap();
    assert_eq!(log.len(), 8);
    assert_eq!(log[6], ("ws-a".to_owned(), "idle".to_owned(), 6));
    assert_eq!(log[7], ("ws-b".to_owned(), "idle".to_owned(), 2));
}

#[test]
fn dispose_activity_emits_disposed_snapshot_with_empty_payloads() {
    let dir = tempdir().unwrap();
    let sup = Arc::new(SessionSupervisor::new(dir.path(), None));
    let runner = ProjectAgentRunner::new(dir.path(), sup);
    let captured: Arc<StdMutex<Vec<(ProjectAgentActivity, String)>>> =
        Arc::new(StdMutex::new(Vec::new()));
    let cap_cb = Arc::clone(&captured);
    runner.set_activity_listener(Some(Arc::new(move |act, st| {
        cap_cb.lock().unwrap().push((act, st));
    })));
    runner.init_activity(ProjectAgentActivity {
        runtime_context_usage: None,
        reported_usage: None,
        usage: None,
        workspace_id: "ws-d".into(),
        conversation_id: "conv-d".into(),
        turn_id: "turn-d".into(),
        work_id: Some("work-d".into()),
        revision: 1,
        started_at: "2026-11-22T00:00:00.000Z".into(),
        prior_work_trace: None,
        finished_at: None,
        reply_to: vec![],
        phase: "responding".into(),
        reply_text: "draft".into(),
        segments: vec![
            json!({ "kind": "tool", "id": "tc-1", "name": "read_file", "status": "done" }),
        ],
        model_spans: vec![],
    });
    runner.dispose_activity("ws-d");
    assert!(runner.activity_for("ws-d").is_none());
    assert_eq!(runner.status_for("ws-d").as_deref(), Some("idle"));
    let items = captured.lock().unwrap();
    assert_eq!(items.len(), 2);
    assert_eq!(items[1].0.phase, "disposed");
    assert_eq!(items[1].0.reply_text, "");
    assert!(items[1].0.segments.is_empty());
    assert!(items[1].0.finished_at.is_some());
    assert_eq!(items[1].1, "idle");
}

#[test]
fn activity_for_conversation_returns_exact_session_when_multiple_conversations_are_active() {
    let dir = tempdir().unwrap();
    let sup = Arc::new(SessionSupervisor::new(dir.path(), None));
    let runner = ProjectAgentRunner::new(dir.path(), sup);

    let mk =
        |ws: &str, conv: &str, turn: &str, phase: &str, started_at: &str| ProjectAgentActivity {
            runtime_context_usage: None,
            reported_usage: None,
            usage: None,
            workspace_id: ws.into(),
            conversation_id: conv.into(),
            turn_id: turn.into(),
            work_id: None,
            revision: 1,
            started_at: started_at.into(),
            prior_work_trace: None,
            finished_at: None,
            reply_to: vec![],
            phase: phase.into(),
            reply_text: String::new(),
            segments: vec![],
            model_spans: vec![],
        };

    runner.init_activity(mk(
        "ws-multi",
        "matter-18",
        "turn-matter-18",
        "tool",
        "2026-12-13T10:00:00.000Z",
    ));
    runner.init_activity(mk(
        "ws-multi",
        "main-chat",
        "turn-main",
        "thinking",
        "2026-12-13T10:00:05.000Z",
    ));
    runner.init_activity(mk(
        "ws-multi",
        "matter-19",
        "turn-matter-19",
        "responding",
        "2026-12-13T10:00:08.000Z",
    ));

    // Latest workspace activity points to matter-19, while exact lookup finds each concurrent session.
    assert_eq!(
        runner.activity_for("ws-multi").unwrap().conversation_id,
        "matter-19"
    );
    let m18 = runner
        .activity_for_conversation("ws-multi", "matter-18")
        .unwrap();
    assert_eq!(m18.turn_id, "turn-matter-18");
    assert_eq!(m18.phase, "tool");
    let main = runner
        .activity_for_conversation("ws-multi", "main-chat")
        .unwrap();
    assert_eq!(main.turn_id, "turn-main");
    assert_eq!(main.phase, "thinking");
    let m19 = runner
        .activity_for_conversation("ws-multi", "matter-19")
        .unwrap();
    assert_eq!(m19.turn_id, "turn-matter-19");
    assert_eq!(m19.phase, "responding");

    assert!(
        runner
            .activity_for_conversation("ws-multi", "matter-missing")
            .is_none()
    );
    assert!(
        runner
            .activity_for_conversation("ws-other", "matter-18")
            .is_none()
    );
}

#[test]
fn format_tool_outcome_output_preserves_error_code_when_output_empty() {
    let failed = EffectOutcome::failed("path_not_found");
    assert_eq!(
        format_tool_outcome_output(&failed),
        json!({
            "ok": false,
            "status": "failed",
            "error": "path_not_found",
        })
    );

    let mut structured = EffectOutcome::failed("git_path_not_found");
    structured.output = json!({ "reason": "git_path_not_found" });
    assert_eq!(
        format_tool_outcome_output(&structured),
        json!({ "reason": "git_path_not_found" })
    );

    let mut partial_obj = EffectOutcome::failed("read_denied");
    partial_obj.output = json!({ "path": "secret" });
    assert_eq!(
        format_tool_outcome_output(&partial_obj),
        json!({ "path": "secret", "ok": false, "error": "read_denied" })
    );

    let ok = EffectOutcome {
        status: "success",
        output: json!({ "ok": true, "content": "hi" }),
        error: None,
        artifacts: vec![],
        ended: true,
        materialization: None,
        input_diagnostic: None,
        not_dispatched: false,
    };
    assert_eq!(
        format_tool_outcome_output(&ok),
        json!({ "ok": true, "content": "hi" })
    );
}

#[test]
fn load_bot_history_skips_pure_dsml_and_strips_leaked_blocks_from_mixed_replies() {
    let messages = vec![
        json!({ "id": "in-1", "role": "user", "kind": "user_input", "content": "hi" }),
        json!({
            "id": "reply-pure-dsml",
            "role": "assistant",
            "kind": "agent_reply",
            "content": "\n\n<｜DSML｜ calls>\n<｜DSML｜ invoke name=\"read_file\">\n<｜DSML｜ parameter name=\"path\" string=\"true\">foo.css</｜DSML｜ parameter>\n</｜DSML｜ invoke>\n</｜DSML｜ calls>"
        }),
        json!({ "id": "in-2", "role": "user", "kind": "user_input", "content": "next?" }),
        json!({
            "id": "reply-mixed",
            "role": "assistant",
            "kind": "agent_reply",
            "content": "Part one done.\n\n<｜DSML｜ calls>\n<｜DSML｜ invoke name=\"search_files\"></｜DSML｜ invoke>\n</｜DSML｜ calls>"
        }),
    ];
    let loaded = load_bot_history(Path::new("."), "ws-test", "conv", &messages);
    assert_eq!(loaded.live_messages.len(), 3);
    assert_eq!(loaded.live_messages[0]["content"], "hi");
    assert_eq!(loaded.live_messages[1]["content"], "next?");
    assert_eq!(loaded.live_messages[2]["content"], "Part one done.");
    assert_eq!(
        loaded.committed_message_ids,
        vec![
            Some("in-1".to_owned()),
            Some("in-2".to_owned()),
            Some("reply-mixed".to_owned())
        ]
    );
}

#[test]
fn load_bot_history_injects_host_facts_without_changing_visible_replies() {
    let secret = "sk-live-SHOULD-NOT-LEAK";
    let mut facts = crate::turn_action::TurnActionFacts::default();
    facts.observe(
            Path::new("."),
            "create_page",
            Some("success"),
            &json!({"ok": true, "record": {"id": "01d249b0-page", "title": "设置界面重设计 · 表面层 Demo", "format": "html_canvas", "revision": 1}, "content": secret}),
            &json!({"content": secret}),
        );
    facts.observe(
            Path::new("."),
            "update_page",
            Some("success"),
            &json!({"ok": true, "record": {"id": "01d249b0-page", "title": "设置界面重设计 · 表面层 Demo", "format": "html_canvas", "revision": 2}}),
            &json!({}),
        );
    facts.observe(
        Path::new("."),
        "write_file",
        Some("success"),
        &json!({"ok": true, "path": "settings-redesign-demo.html", "content": secret}),
        &json!({"content": secret}),
    );
    let visible = "设计稿已经放进文档库。";
    let mut created = json!({
        "id": "reply-page",
        "role": "assistant",
        "kind": "agent_reply",
        "content": visible,
    });
    crate::turn_action::stamp_reply(&mut created, &facts);
    let mut idle = json!({
        "id": "reply-idle",
        "role": "assistant",
        "kind": "agent_reply",
        "content": "我先看一下。",
    });
    crate::turn_action::stamp_reply(&mut idle, &crate::turn_action::TurnActionFacts::default());
    let messages = vec![
        json!({"id": "in-1", "role": "user", "kind": "user_input", "content": "页面在哪？"}),
        created,
        json!({"id": "in-2", "role": "user", "kind": "user_input", "content": "再确认一下"}),
        idle,
    ];
    let loaded = load_bot_history(Path::new("."), "ws-test", "conv", &messages);
    assert_eq!(messages[1]["content"], visible);
    assert!(
        !messages[1]["content"]
            .as_str()
            .unwrap()
            .contains("[Host fact:")
    );
    assert_eq!(
        messages[1]["meta"]["pageArtifacts"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert_eq!(messages[1]["meta"]["pageArtifacts"][0]["revision"], 2);
    assert_eq!(messages[1]["meta"]["pageArtifacts"][0]["action"], "updated");
    assert!(
        !serde_json::to_string(&messages[1])
            .unwrap()
            .contains(secret)
    );
    assert_eq!(loaded.live_messages[0]["content"], "页面在哪？");
    assert_eq!(
        loaded.live_messages[1]["content"],
        "设计稿已经放进文档库。\n[Host fact: updated page \"设置界面重设计 · 表面层 Demo\" (id=01d249b0-page, format=html_canvas, rev=2); wrote file settings-redesign-demo.html]"
    );
    assert!(
        !loaded.live_messages[1]["content"]
            .as_str()
            .unwrap()
            .contains(secret)
    );
    assert_eq!(loaded.live_messages[2]["content"], "再确认一下");
    assert_eq!(
        loaded.live_messages[3]["content"],
        "我先看一下。\n[Host fact: 0 tools executed in this turn]"
    );
}

#[test]
fn reposition_committed_user_input_moves_queued_inputs_past_late_assistant_reply() {
    let messages = vec![
        json!({ "id": "input-a", "role": "user", "kind": "user_input", "content": "long question" }),
        json!({ "id": "input-b1", "role": "user", "kind": "user_input", "content": "？" }),
        json!({ "id": "input-b2", "role": "user", "kind": "user_input", "content": "still there?" }),
        json!({ "id": "reply-a", "role": "assistant", "kind": "agent_reply", "content": "detailed answer to A" }),
    ];
    let mut loaded = load_bot_history(Path::new("."), "ws-test", "conv", &messages);
    assert!(reposition_committed_user_input_if_present(
        &mut loaded.live_messages,
        &mut loaded.committed_message_ids,
        "input-b1",
    ));
    assert!(reposition_committed_user_input_if_present(
        &mut loaded.live_messages,
        &mut loaded.committed_message_ids,
        "input-b2",
    ));
    assert!(!reposition_committed_user_input_if_present(
        &mut loaded.live_messages,
        &mut loaded.committed_message_ids,
        "input-missing",
    ));
    let roles: Vec<&str> = loaded
        .live_messages
        .iter()
        .map(|m| m["role"].as_str().unwrap())
        .collect();
    assert_eq!(roles, vec!["user", "assistant", "user", "user"]);
    assert_eq!(loaded.live_messages[2]["content"], "？");
    assert_eq!(loaded.live_messages[3]["content"], "still there?");
    assert_eq!(
        loaded.committed_message_ids,
        vec![
            Some("input-a".to_owned()),
            Some("reply-a".to_owned()),
            Some("input-b1".to_owned()),
            Some("input-b2".to_owned()),
        ]
    );
}

#[test]
fn flatten_history_for_prose_synthesis_removes_tool_messages_and_preserves_observations() {
    let messages = vec![
        json!({ "role": "user", "content": "Inspect CSS" }),
        json!({
            "role": "assistant",
            "content": Value::Null,
            "toolCalls": [{ "id": "tc-1", "name": "read_file", "arguments": "{\"path\":\"a.css\"}" }]
        }),
        json!({
            "role": "tool",
            "toolCallId": "tc-1",
            "name": "read_file",
            "content": "{\"ok\":true,\"text\":\"<｜DSML｜ calls> body\"}"
        }),
    ];
    let flattened = flatten_history_for_prose_synthesis(&messages);
    assert_eq!(flattened.len(), 2);
    assert!(
        flattened
            .iter()
            .all(|m| m["role"] == "user" || m["role"] == "assistant")
    );
    assert!(flattened.iter().all(|m| m.get("toolCalls").is_none()));
    let obs = flattened[1]["content"].as_str().unwrap();
    assert!(obs.contains("read_file"));
    assert!(!obs.contains("<｜DSML｜"));
}

#[test]
fn synthesis_retry_filters_tool_provenance_before_flattening() {
    let memory = MemorySendContext {
        bot_id: "fixture".into(),
        revocations: Some([0, 0]),
        workspace_path: Default::default(),
        turn_id: "turn".into(),
        explicit_refs: vec![],
        epoch: 1,
        initially_allowed: true,
        lease_epoch: None,
        safe_prompt: "Project instructions".into(),
        safe_dynamic: String::new(),
        dynamic: String::new(),
        matter: None,
        matter_context: String::new(),
        memory_refs: Vec::new(),
        memory_free_attempt: AtomicBool::new(true),
        memory_anchors_revoked: false,
        direct_projection: None,
        progress_reminder: None,
        foreground_hint: Mutex::new(None),
        memory_free_calls: HashSet::from(["file".into()]),
        dispatch_receipts: HashMap::new(),
    };
    let history = [
        json!({ "role": "user", "content": "Inspect the repository" }),
        json!({ "role": "assistant", "toolCalls": [
                { "id": "memory", "name": "memory_search", "arguments": "{}" },
                { "id": "file", "name": "read_file", "arguments": "{}" }
            ] }),
        json!({ "role": "tool", "toolCallId": "memory", "content": "memory canary" }),
        json!({ "role": "tool", "toolCallId": "file", "content": "verified file" }),
    ];
    let shape = ModelRequestShape::ProseSynthesisRetry;
    let admitted = json!(shape.messages(&history, None)).to_string();
    let fallback = json!(shape.messages(&history, Some(&memory))).to_string();
    assert!(admitted.contains("memory canary"));
    assert!(!fallback.contains("memory canary"));
    assert!(fallback.contains("verified file"));
    assert!(shape.instruction().contains("FINAL SYNTHESIS OVERRIDE"));
}

#[test]
fn old_activity_json_without_trace_metadata_still_deserializes() {
    let old = json!({
        "workspaceId":"w","conversationId":"c","turnId":"t","revision":1,
        "startedAt":"2026-12-04T00:00:00.000Z","phase":"done","replyText":"",
        "replyTo":[],"segments":[{"kind":"tool","id":"old","name":"read_file","status":"done"}],
    });
    let activity: ProjectAgentActivity = serde_json::from_value(old.clone()).unwrap();
    assert!(activity.model_spans.is_empty());
    assert_eq!(serde_json::to_value(activity).unwrap(), old);
}

#[test]
fn activity_tool_summary_extracts_safe_hints_and_filters_secrets() {
    assert_eq!(
        activity_tool_summary(
            "read_file",
            &json!({"path": "apps/desktop/src/provider-settings.css"})
        )
        .as_deref(),
        Some("apps/desktop/src/provider-settings.css")
    );
    assert_eq!(
        activity_tool_summary("search_files", &json!({"query": "llm-group"})).as_deref(),
        Some("llm-group")
    );
    assert_eq!(
        activity_tool_summary("post_reply", &json!({"text": "done"})),
        None
    );
    assert_eq!(
        activity_tool_summary("read_file", &json!({"path": "foo\nbar"})),
        None
    );
    assert_eq!(
        activity_tool_summary(
            "search_files",
            &json!({"query": "sk-proj-abcdefghijklmnopqrstuvwxyz123456"})
        ),
        None
    );
    assert_eq!(
        activity_tool_summary("git_query", &json!({"operation": "snapshot", "path": "."}))
            .as_deref(),
        Some("snapshot")
    );
    assert_eq!(
        activity_tool_summary(
            "git_query",
            &json!({"operation": "status", "path": "Peer-Agent"})
        )
        .as_deref(),
        Some("Peer-Agent")
    );
}

#[test]
fn compact_persisted_tool_result_preserves_small_and_shrinks_large_payloads() {
    let small = json!({ "ok": true, "sessions": [{ "id": "s1" }] });
    assert_eq!(compact_persisted_tool_result(&small), small);

    let huge_content = "A".repeat(25_000);
    let many_matches: Vec<Value> = (0..40)
        .map(|i| json!({ "path": format!("src/file_{i}.rs"), "line": i }))
        .collect();
    let big = json!({
        "kind": "file_read_result",
        "tool": "read_file",
        "status": "success",
        "path": "/very/long/path/preserved/without/truncation",
        "content": huge_content,
        "matches": many_matches,
    });
    let compacted = compact_persisted_tool_result(&big);
    assert_eq!(compacted["kind"], "file_read_result");
    assert_eq!(compacted["tool"], "read_file");
    assert_eq!(compacted["status"], "success");
    assert_eq!(
        compacted["path"],
        "/very/long/path/preserved/without/truncation"
    );
    let kept_content = compacted["content"].as_str().unwrap();
    assert!(kept_content.ends_with("…[truncated]"));
    assert!(kept_content.chars().count() < 2_050);
    assert_eq!(compacted["matches"].as_array().unwrap().len(), 25);
    assert_eq!(compacted["matchesTruncatedCount"], 40);
}

#[test]
fn agent_turn_trace_offload_hydrates_for_directory_and_retry_continuity() {
    let dir = tempdir().unwrap();
    let ws_id = "ws-trace";
    let turn_id = "turn-offload-1";
    let diagnostic = InputDiagnostic::from_recorded_error(&json!({
        "code":"invalid_command","reasonCode":"command_too_large","field":"command",
        "observedBytes":16385,"limitBytes":16384,
    }))
    .unwrap();
    let rejected = EffectOutcome::invalid_input(diagnostic);
    let mut rejected_preview = format_tool_outcome_output(&rejected);
    rejected_preview["error"]["message"] = json!("fixture-secret from original result");
    let rounds = vec![json!({
        "text": "Checking workspace layout",
        "toolCalls": [{
            "name": "list_files",
            "input": { "path": "." },
            "result": { "ok": true, "entries": ["README.md"] }
        }, {
            "name": "bash",
            "input": { "inputOmitted":true },
            "result": rejected_preview,
        }]
    })];
    let updates = vec![json!({ "text": "Checking workspace layout" })];
    let timing = json!({
        "startedAt": "2026-11-22T00:00:00.000Z",
        "finishedAt": "2026-11-22T00:00:01.000Z",
        "durationMs": 1000,
        "outcome": "stopped",
    });

    assert!(write_agent_turn_trace(
        dir.path(),
        ws_id,
        turn_id,
        &rounds,
        &updates,
        &timing,
        None,
    ));
    assert!(
        turn_trace_path(dir.path(), ws_id, turn_id)
            .unwrap()
            .is_file()
    );

    let mut stub = json!({
        "id": turn_id,
        "role": "assistant",
        "kind": "agent_turn",
        "turnId": turn_id,
        "traceRef": turn_id,
        "content": "",
        "createdAt": "2026-11-22T00:00:01.000Z",
    });
    assert!(stub.get("rounds").is_none());
    hydrate_agent_turn_record(dir.path(), ws_id, &mut stub);
    assert_eq!(stub["rounds"], json!(rounds));
    assert_eq!(stub["publicUpdates"], json!(updates));

    let messages = vec![json!({
        "id": turn_id,
        "role": "assistant",
        "kind": "agent_turn",
        "turnId": turn_id,
        "traceRef": turn_id,
        "userInputs": ["input-offload-1"],
        "replyTo": ["input-offload-1"],
        "content": "",
        "createdAt": "2026-11-22T00:00:01.000Z",
        "meta": {
            "diagnosticTiming": timing,
        }
    })];
    let anchors = vec!["input-offload-1".to_owned()];
    let continuity =
        read_retry_continuity_in(Some(dir.path()), Some(ws_id), &messages, &anchors, None)
            .expect("retry continuity hydrated from offloaded trace");
    assert_eq!(continuity["previousTurnId"], turn_id);
    assert_eq!(continuity["partialReply"], "Checking workspace layout");
    let tools = continuity["completedTools"].as_array().unwrap();
    assert_eq!(tools.len(), 2);
    assert_eq!(tools[0]["name"], "list_files");
    assert_eq!(tools[1]["ok"], false);
    let summary = tools[1]["summary"].as_str().unwrap();
    assert!(summary.contains("invalid_command") && summary.contains("16385 trimmed UTF-8 bytes"));
    assert!(summary.contains("16384 bytes") && summary.contains("batches"));
    assert!(summary.contains("command_too_large") && summary.contains("temporary script"));
    assert!(summary.chars().count() <= 200);
    assert!(!summary.contains("fixture-secret"));
}

#[test]
fn quiet_wake_empty_response_settles_except_uninspected_completions_and_user_turns() {
    let cancelled = [json!({"kind": "session_ended", "payload": {"status": "cancelled"}})];
    let completed = [json!({"kind": "report_available", "payload": {"status": "completed"}})];

    assert!(!should_settle_quiet_wake_empty_response(
        "user",
        "model_empty_response",
        false,
        1,
        &cancelled
    ));
    assert!(!should_settle_quiet_wake_empty_response(
        "wake",
        "model_provider_error",
        false,
        1,
        &cancelled
    ));
    assert!(should_settle_quiet_wake_empty_response(
        "wake",
        "model_empty_response",
        false,
        0,
        &cancelled
    ));
    assert!(should_settle_quiet_wake_empty_response(
        "wake",
        "model_empty_response",
        false,
        1,
        &completed
    ));
    assert!(!should_settle_quiet_wake_empty_response(
        "wake",
        "model_empty_response",
        false,
        0,
        &completed
    ));
}

#[test]
fn old_outbox_events_are_ineligible_for_background_admission() {
    for kind in ["matter_run_accepted", "matter_run_gate_settled"] {
        assert!(retired_outbox_input(&[
            json!({"kind":kind,"matterOutboxId":1})
        ]));
    }
}

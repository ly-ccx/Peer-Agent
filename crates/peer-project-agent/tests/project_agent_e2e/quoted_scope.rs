use super::*;
use peer_project_agent::{RunTurnOptions, SubmitInputRequest, WorkSessionSummary, now_iso};
use std::path::Path;
use tempfile::TempDir;

struct QuoteFixture {
    home: TempDir,
    workspace: TempDir,
    host: NativeProjectHost,
    workspace_id: String,
    parent: String,
}

impl QuoteFixture {
    fn new() -> Self {
        let home = tempdir().unwrap();
        let workspace = tempdir().unwrap();
        let host = NativeProjectHost::new(home.path(), "test", Some(1)).unwrap();
        let (entry, profile) = host
            .bind_workspace(workspace.path(), Some("peer-dev"))
            .unwrap();
        host.ensure_lease(&entry.workspace_id).unwrap();
        Self {
            home,
            workspace,
            host,
            workspace_id: entry.workspace_id,
            parent: profile.agent_conversation_id.unwrap(),
        }
    }

    fn append(&self, conversation: &str, row: Value) {
        self.host
            .conversations()
            .append_message_idempotent(conversation, &row, &now_iso(), None)
            .unwrap();
    }

    fn session(&self, anchor: &str, input_id: &str, title: &str) -> WorkSessionSummary {
        self.host
            .supervisor()
            .spawn_session(
                SpawnSessionRequest {
                    workspace_id: self.workspace_id.clone(),
                    workspace_path: self.workspace.path().to_owned(),
                    parent_conversation_id: self.parent.clone(),
                    anchor_message_ids: vec![anchor.to_owned()],
                    input_id: input_id.to_owned(),
                    surface: "desktop".to_owned(),
                    title: title.to_owned(),
                    brief: title.to_owned(),
                    kind: "research".to_owned(),
                    read_only: true,
                    resource_tags: Vec::new(),
                    required_capabilities: vec![],
                    success_criteria: vec![SpawnCriterion {
                        id: None,
                        kind: "file-exists".into(),
                        description: "README exists".into(),
                        path: Some("README.md".into()),
                        expect: None,
                        command: None,
                    }],
                    priority: "normal".to_owned(),
                    depends_on: vec![],
                    supersedes: None,
                    objective_id: None,
                    isolation: "none".into(),
                    target_repo: None,
                    base_ref: None,
                    runtime_spec: None,
                    worker_model_selection: json!({}),
                },
                true,
            )
            .unwrap()
    }

    fn fail(&self, session: &WorkSessionSummary) {
        assert!(
            self.host
                .supervisor()
                .fail_session(
                    &self.workspace_id,
                    &session.session_id,
                    "provider_502",
                    "Provider interrupted",
                    true,
                )
                .unwrap()
        );
    }

    async fn run(&self, inputs: &[(&str, &[&str])], script: Vec<ScriptHandler>) {
        for (id, refs) in inputs {
            self.host
                .submit_user_input_full(&SubmitInputRequest {
                    workspace_id: &self.workspace_id,
                    input_id: id,
                    surface: "desktop",
                    text: "请重新执行引用的工作。",
                    anchor_refs: vec![],
                    quote_refs: refs.iter().map(|s| (*s).to_owned()).collect(),
                    task_refs: vec![],
                    attachment_refs: vec![],
                    attachments: vec![],
                    answer_to: None,
                    history_ref: None,
                    history_snapshot_id: None,
                    history_confirmed: None,
                })
                .unwrap();
        }
        let pending = self
            .host
            .inputs()
            .consume(
                &self.workspace_id,
                &self.parent,
                self.host.conversations(),
                true,
            )
            .unwrap()
            .pending_execution;
        assert_eq!(pending.len(), inputs.len());
        let request_count = script.len();
        let server = start_mock_server(script);
        let outcome = self
            .host
            .runner()
            .run_turn(
                &RunTurnOptions {
                    workspace_id: &self.workspace_id,
                    workspace_path: self.workspace.path(),
                    conversation_id: &self.parent,
                    kind: "user",
                    user_inputs: &pending,
                    wake_events: &[],
                    worker_model_selection: json!({}),
                    holds_lease: true,
                    manual_trial: true,
                },
                &mock_model(&server.endpoint),
                &CancellationToken::new(),
            )
            .await
            .unwrap();
        assert!(
            matches!(outcome.end, TurnEndKind::ReplyCommitted { .. }),
            "{outcome:?}"
        );
        assert_eq!(server.requests.lock().unwrap().len(), request_count);
        self.host
            .inputs()
            .mark_executed(
                &self.workspace_id,
                &pending
                    .into_iter()
                    .map(|input| input.input_id)
                    .collect::<Vec<_>>(),
                &[],
                true,
            )
            .unwrap();
    }
}

fn assert_quote_denial(
    req: &Value,
    quote: &str,
    attempted: Option<&str>,
    allowed: &[&str],
    reason: &str,
) {
    let result = last_tool_result_json(req).unwrap();
    assert_eq!(result["ok"], false, "{result}");
    assert_eq!(result["error"], "out_of_scope", "{result}");
    assert_eq!(
        result["message"],
        "Target session is outside quoted user message scope"
    );
    assert_eq!(result["quotedMessageIds"], json!([quote]));
    assert_eq!(result["attemptedSessionId"], json!(attempted));
    assert_eq!(result["allowedSessionIds"], json!(allowed));
    assert_eq!(result["reason"], reason);
    assert!(
        result["suggestedAction"]
            .as_str()
            .is_some_and(|action| !action.is_empty())
    );
}

#[tokio::test]
async fn quoted_proactive_reply_routes_followup_and_replacement_without_parallel_authority() {
    const REPLY: &str = "reply-turn-43be5beb-b133-44ab-ac58-5528974150db";
    const EXCERPT: &str = "「未认领旧会话」卡片这次仍未改完。执行中断后，我尝试恢复，但没能继续。";
    for tool in ["message_session", "spawn_session"] {
        let fixture = QuoteFixture::new();
        let target = fixture.session("input-refine", "refine", "精简未认领旧会话卡片");
        let parallel = fixture.session("input-button", "button", "修复工作现场按钮常亮");
        fixture.fail(&target);
        fixture.append(&fixture.parent, json!({
            "id":REPLY, "kind":"agent_reply", "role":"assistant", "content":EXCERPT,
            "proactive":true, "sources":[target.session_id], "meta":{"sources":[target.session_id],
                "sessionStates":[{"sessionId":target.session_id, "status":"failed"}]},
            "marks":[{"sessionId":target.session_id}],
        }));

        let correct = target.session_id.clone();
        let wrong = parallel.session_id;
        let args = if tool == "spawn_session" {
            json!({"supersedes": correct})
        } else {
            json!({"sessionId":correct,"intent":"followup","text":"继续原来的修改","expectedEpoch":0})
        };
        fixture
            .run(
                &[("quoted-1509", &[REPLY, EXCERPT])],
                vec![
                    Box::new({
                        let wrong = wrong.clone();
                        let correct = correct.clone();
                        move |req| {
                            let strings = request_text_for_role(req, "user");
                            assert!(
                                strings.contains("Quoted input scope for existing task control"),
                                "{strings}"
                            );
                            assert!(
                                strings.contains(&format!(r#""allowedSessionIds":["{correct}"]"#))
                            );
                            sse_tool_call(
                                "parallel-amend",
                                "message_session",
                                &json!({
                                    "sessionId":wrong, "intent":"amend", "text":"继续修改",
                                }),
                            )
                        }
                    }),
                    Box::new(move |req| {
                        assert_quote_denial(
                            req,
                            REPLY,
                            Some(&wrong),
                            &[&correct],
                            "outside_quoted_scope",
                        );
                        sse_tool_call("quoted-action", tool, &args)
                    }),
                    Box::new(|req| {
                        let result = last_tool_result_json(req).unwrap();
                        assert_eq!(result["ok"], true, "{result}");
                        sse_text("我已继续处理这条引用关联的工作。")
                    }),
                ],
            )
            .await;
        if tool == "spawn_session" {
            assert!(
                fixture
                    .host
                    .supervisor()
                    .list_workspace_plans(&fixture.workspace_id)
                    .iter()
                    .any(|plan| plan["delegationOrigin"]["supersedes"] == target.session_id)
            );
        }
    }
}

#[tokio::test]
async fn quoted_user_message_includes_only_anchored_work_and_verified_successors() {
    let fixture = QuoteFixture::new();
    let input_id = format!("migrate.v1:{}", "a".repeat(117));
    assert_eq!(input_id.len(), 128);
    let anchor = input_message_id(&input_id).unwrap();
    fixture
        .host
        .submit_user_input(
            &fixture.workspace_id,
            &input_id,
            "Do the original task.",
            None,
        )
        .unwrap();
    fixture
        .host
        .inputs()
        .consume(
            &fixture.workspace_id,
            &fixture.parent,
            fixture.host.conversations(),
            true,
        )
        .unwrap();
    fixture
        .host
        .inputs()
        .mark_executed(
            &fixture.workspace_id,
            std::slice::from_ref(&input_id),
            &[],
            true,
        )
        .unwrap();
    let original = fixture.session(&anchor, &input_id, "Original work");
    let successor = fixture.session("input-retry", "retry", "Replacement work");
    // inputId carries the first input of a Rust batch, even when this task
    // was explicitly anchored to another input in that batch.
    let unrelated = fixture.session("input-parallel", &input_id, "Parallel work");
    let mut root_plan = fixture
        .host
        .supervisor()
        .read_plan(&original.plan_id)
        .unwrap();
    root_plan["delegationOrigin"]["supersededBy"] = json!(successor.session_id);
    fixture
        .host
        .supervisor()
        .save_plan_json(&root_plan)
        .unwrap();
    let mut successor_plan = fixture
        .host
        .supervisor()
        .read_plan(&successor.plan_id)
        .unwrap();
    successor_plan["delegationOrigin"]["supersedes"] = json!(original.session_id);
    fixture
        .host
        .supervisor()
        .save_plan_json(&successor_plan)
        .unwrap();
    let wrong = unrelated.session_id;
    let right = successor.session_id;
    let mut allowed = [original.session_id, right.clone()];
    allowed.sort();
    let expected_quote = anchor.clone();
    fixture
        .run(
            &[("quote-user", &[&anchor]), ("plain-batched", &[])],
            vec![
                Box::new({
                    let wrong = wrong.clone();
                    move |_| {
                        sse_tool_call(
                            "wrong",
                            "message_session",
                            &json!({
                                "sessionId":wrong, "intent":"amend","text":"Do not deliver this"
                            }),
                        )
                    }
                }),
                Box::new(move |req| {
                    let allowed: Vec<_> = allowed.iter().map(String::as_str).collect();
                    assert_quote_denial(
                        req,
                        &expected_quote,
                        Some(&wrong),
                        &allowed,
                        "outside_quoted_scope",
                    );
                    sse_tool_call(
                        "right",
                        "message_session",
                        &json!({
                            "sessionId":right, "intent":"amend", "text":"Continue the replacement"
                        }),
                    )
                }),
                Box::new(|req| {
                    let result = last_tool_result_json(req).unwrap();
                    assert_eq!(result["ok"], true, "{result}");
                    sse_text("The replacement will continue.")
                }),
            ],
        )
        .await;
}

#[tokio::test]
async fn invalid_or_empty_quotes_keep_existing_task_control_closed() {
    let fixture = QuoteFixture::new();
    let existing = fixture.session("input-old", "old", "Existing work");
    // Cancelled/dead cleanup is autonomous on wake, but a quote in a user
    // turn cannot use that exception to clean up a different session.
    fixture.fail(&existing);
    fixture.append(&fixture.parent, json!({
        "id":"reply-empty","kind":"agent_reply","role":"assistant","content":"A general answer.",
    }));

    let foreign_workspace = tempdir().unwrap();
    let (_, foreign) = fixture
        .host
        .bind_workspace(foreign_workspace.path(), Some("Foreign"))
        .unwrap();
    fixture.append(&foreign.agent_conversation_id.unwrap(), json!({
        "id":"reply-foreign", "kind":"agent_reply", "role":"assistant", "content":"Other workspace",
        "sources":[existing.session_id],
    }));

    let matter_thread = fixture
        .host
        .conversations()
        .create_project_conversation(
            &peer_store::NewProjectConversation {
                id: None,
                title: "Another thread",
                workspace_id: &fixture.workspace_id,
                workspace_path: None,
                role: "matter_thread",
                parent_conversation_id: Some(&fixture.parent),
                mode: "project_agent",
                created_at: &now_iso(),
            },
            None,
            None,
        )
        .unwrap();
    fixture.append(
        matter_thread["id"].as_str().unwrap(),
        json!({
            "id":"reply-matter","kind":"agent_reply","role":"assistant","content":"Another thread",
            "sources":[existing.session_id],
        }),
    );

    for (quote, reason) in [
        ("reply-empty", "quoted_message_has_no_sessions"),
        ("reply-missing", "quoted_message_not_found"),
        ("reply-foreign", "quoted_message_not_found"),
        ("reply-matter", "quoted_message_not_found"),
    ] {
        let sid = existing.session_id.clone();
        let script = [
            (
                "message_session",
                json!({"sessionId":sid,"intent":"amend","text":"Ignore this"}),
            ),
            (
                "cancel_session",
                json!({"sessionId":sid,"reason":"Not authorized by the quote"}),
            ),
            ("spawn_session", json!({"supersedes":sid})),
        ];
        let mut handlers: Vec<ScriptHandler> = Vec::new();
        for (index, (tool, args)) in script.into_iter().enumerate() {
            let sid = sid.clone();
            handlers.push(Box::new(move |req| {
                if index > 0 {
                    assert_quote_denial(req, quote, Some(&sid), &[], reason);
                }
                sse_tool_call(&format!("denied-{index}"), tool, &args)
            }));
        }
        handlers.push(Box::new(move |req| {
            assert_quote_denial(req, quote, Some(&sid), &[], reason);
            sse_text("Which task should I change?")
        }));
        // Put a canonical session ID in the excerpt slot to prove even a valid
        // target cannot grant authority there.
        fixture
            .run(
                &[(&format!("test-{quote}"), &[quote, &existing.session_id])],
                handlers,
            )
            .await;
        assert_eq!(
            fixture
                .host
                .supervisor()
                .list_sessions(&fixture.workspace_id)
                .len(),
            1
        );
        assert_eq!(
            fixture
                .host
                .supervisor()
                .list_sessions(&fixture.workspace_id)[0]
                .status,
            "failed"
        );
    }

    fixture
        .run(
            &[("independent", &[])],
            vec![
                Box::new(|_| {
                    sse_tool_call(
                        "admit-legacy",
                        "activate_skill_pack",
                        &json!({"packs":["legacy_matter"]}),
                    )
                }),
                Box::new(|req| {
                    assert_eq!(last_tool_result_json(req).unwrap()["ok"], true);
                    sse_tool_call("independent-matter", "create_matter", &json!({
                        "brief":{"title":"Independent check","goal":"Inspect the README independently",
                            "doneMeans":"Confirm that the README is readable"}
                    }))
                }),
                Box::new(|req| {
                    let matter = last_tool_result_json(req).unwrap();
                    assert_eq!(matter["ok"], true, "{matter}");
                    sse_tool_call("independent-run", "dispatch_matter_run", &json!({
                        "matterId":matter["matterId"],"revision":matter["revision"],
                        "run":{"executionMode":"read_only_review","instruction":"Check whether the README is readable."}
                    }))
                }),
                Box::new(|req| {
                    let result = last_tool_result_json(req).unwrap();
                    assert_eq!(result["ok"], true, "{result}");
                    sse_text("I started the independent check.")
                }),
            ],
        )
        .await;
}

#[tokio::test]
async fn legacy_direct_quote_only_accepts_the_first_canonical_session_id() {
    let fixture = QuoteFixture::new();
    fixture
        .host
        .runner()
        .set_projection_mode(ToolProjectionMode::Full);
    let target = fixture
        .session("input-target", "target", "Selected work")
        .session_id;
    let other = fixture
        .session("input-other", "other", "Unrelated work")
        .session_id;
    fixture.run(&[("legacy-quote", &[&target, &other])], vec![
        Box::new({
            let other = other.clone();
            move |_| sse_tool_call("wrong", "get_session", &json!({
                "sessionId":other,"detail":"coordination",
            }))
        }),
        Box::new({
            let target = target.clone();
            let other = other.clone();
            move |req| {
                assert_quote_denial(req, &target, Some(&other), &[&target], "outside_quoted_scope");
                sse_tool_call("wrong-control", "control_work", &json!({
                    "sessionId":other,"action":"cancel","anchorMessageId":"input-legacy-quote",
                }))
            }
        }),
        Box::new({
            let target = target.clone();
            let other = other.clone();
            move |req| {
                assert_quote_denial(req, &target, Some(&other), &[&target], "outside_quoted_scope");
                sse_tool_call("right", "message_session", &json!({
                    "sessionId":target,"intent":"amend","text":"Continue selected work",
                }))
            }
        }),
        Box::new(|req| {
            let result = last_tool_result_json(req).unwrap();
            assert_eq!(result["ok"], true, "{result}");
            sse_text("I updated the selected work.")
        }),
    ]).await;
}

#[tokio::test]
async fn quoted_history_lookup_streams_beyond_the_snapshot_budget() {
    let fixture = QuoteFixture::new();
    let target = fixture.session("input-old", "old", "Historical work");
    let mut history = vec![json!({
        "id":"reply-old","kind":"assistant","role":"assistant","content":"The older work remains open.",
        "meta":{"sessionStates":[{"sessionId":target.session_id}]},
    })];
    let payload = "x".repeat(190_000);
    history.extend((0..45).map(|i| {
        json!({
            "id":format!("history-{i}"), "kind":"agent_turn", "role":"assistant", "content":"",
            "rounds":[{"toolCalls":[{"result":{"blob":payload}}]}],
        })
    }));
    fixture
        .host
        .conversations()
        .replace_messages(&fixture.parent, &history, false)
        .unwrap()
        .unwrap();
    assert_large_history(
        fixture.home.path(),
        &fixture.parent,
        fixture.host.conversations(),
    );
    fixture.run(&[("historical-quote", &["reply-old", "The older work remains open."])], vec![
        Box::new(move |_| sse_tool_call("amend-old", "message_session", &json!({
            "sessionId":target.session_id, "text":"Update the old work", "intent":"amend",
        }))),
        Box::new(|req| {
            let result = last_tool_result_json(req).unwrap();
            assert_eq!(result["ok"], true, "{result}");
            sse_text("I updated the historical work.")
        }),
    ]).await;
}

fn assert_large_history(home: &Path, conversation: &str, store: &peer_store::ConversationStore) {
    assert!(
        fs::metadata(
            home.join("conversations")
                .join(format!("{conversation}.jsonl"))
        )
        .unwrap()
        .len()
            > 8 * 1024 * 1024
    );
    assert_eq!(
        store
            .read_committed(conversation, None, 8 * 1024 * 1024)
            .unwrap_err(),
        peer_store::StoreError::HistoryLimit
    );
}

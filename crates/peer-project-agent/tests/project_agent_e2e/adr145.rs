use super::*;
use peer_project_agent::{
    SubmitInputRequest,
    matter::{Brief, MatterService},
};
use peer_protocol::LocalAccessLevel;
use peer_store::PolicyStore;

// ADR 167 D4 rotates the isolation digest when the effective tool projection
// changes. Check both the rotation and the exact remaining ADR 145 system text.
pub(super) fn split_isolation_prefix(system: &str) -> (&str, &str) {
    let (marker, text) = system.split_once('\n').unwrap();
    let digest = marker
        .strip_prefix("[peer:v1:")
        .unwrap()
        .strip_suffix(']')
        .unwrap();
    assert_eq!(digest.len(), 64);
    assert!(
        digest
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
    );
    assert!(!text.trim().is_empty());
    (digest, text)
}

pub(super) fn assert_direct_tool_set(names: &[String]) {
    let mut expected = vec![
        "activate_skill_pack",
        "bash",
        "batch_search",
        "bot_roster_list",
        "bot_roster_upsert",
        "bot_roster_remove",
        "create_page",
        "create_routine",
        "delete_routine",
        "edit_file",
        "git_query",
        // This host has no daemon commit listener. Only public group reads
        // are eligible, including for a direct turn with full local access.
        "group_list",
        "group_read",
        "list_files",
        "list_pages",
        "list_routines",
        "bus_list_bots",
        "mail_send",
        "mail_inbox",
        "mail_reply",
        "project_search",
        "matter_ask",
        "matter_create",
        "matter_cancel",
        "matter_dispatch",
        "matter_handoff_run",
        "matter_post",
        "matter_read",
        "matter_resolve",
        "memory_propose",
        "memory_read_topic",
        "memory_search",
        "post_reply",
        "read_file",
        "read_page",
        "read_tool_result",
        "run_routine_now",
        "search_conversation",
        "search_files",
        "shell_stop",
        "toggle_routine",
        "update_page",
        "update_routine",
        "web_fetch",
        "web_search",
        "write_file",
        "wait_create",
        "wait_cancel",
        "wait_show",
        "wait_list",
        "worker_abandon",
        "worker_list",
        "worker_read",
        "worker_show",
        "worker_start",
        "worker_stop",
        "worktree_cleanup_preview",
        "worktree_cleanup_run",
        "worktree_list",
        "worktree_ports",
        "worktree_ps",
        "worktree_ref_add",
        "worktree_ref_rm",
        "worktree_show",
        "matter_spec_write",
        "worktree_handoff_resolve",
        "host_lease_request",
        "host_lease_release",
        "host_lease_status",
        "bus_broadcast",
    ];
    #[cfg(target_os = "macos")]
    if std::path::Path::new("/usr/bin/trash").is_file() {
        expected.push("move_to_trash");
    }
    let mut actual: Vec<_> = names.iter().map(String::as_str).collect();
    actual.sort_unstable();
    expected.sort_unstable();
    assert_eq!(actual, expected);
}

fn new_matter(host: &NativeProjectHost, home: &std::path::Path, workspace: &str) -> String {
    let brief: Brief = serde_json::from_value(json!({
        "title":"Direct tool parity",
        "goal":"Verify the real Matter entry point",
        "doneMeans":"The reply uses the scoped conversation",
    }))
    .unwrap();
    let created = MatterService::new(home)
        .create_user(workspace, "parity-matter", brief)
        .unwrap();
    let matter = created.receipt["matterId"].as_str().unwrap().to_owned();
    host.submit_matter_input(
        &SubmitInputRequest {
            workspace_id: workspace,
            input_id: "matter-parity-input",
            surface: "tui",
            text: "Check the current checkout.",
            anchor_refs: vec![],
            quote_refs: vec![],
            task_refs: vec![],
            attachment_refs: vec![],
            attachments: vec![],
            answer_to: None,
            history_ref: None,
            history_snapshot_id: None,
            history_confirmed: None,
        },
        &matter,
    )
    .unwrap();
    matter
}

#[tokio::test]
async fn adr145_main_and_matter_share_the_actual_fixed_tool_and_system_prefixes() {
    for level in [
        LocalAccessLevel::RestrictedLocal,
        LocalAccessLevel::AskBeforeLocal,
        LocalAccessLevel::SessionLocal,
        LocalAccessLevel::FullLocal,
    ] {
        let home = tempdir().unwrap();
        let workspace = tempdir().unwrap();
        seed_injected_model(home.path());
        let host = NativeProjectHost::new(home.path(), "test", None).unwrap();
        let (entry, _) = host
            .bind_workspace(workspace.path(), Some("Parity"))
            .unwrap();
        let workspace_id = &entry.workspace_id;
        PolicyStore::new(home.path())
            .initialize(level, &peer_project_agent::now_iso(), None)
            .unwrap();
        host.submit_user_input(
            workspace_id,
            "main-parity-input",
            "Check the current checkout.",
            None,
        )
        .unwrap();

        let mock = start_mock_server(vec![
            Box::new(|_| sse_text("Main chat checked.")),
            Box::new(|_| sse_text("Matter checked.")),
        ]);
        let model = mock_model(&mock.endpoint);
        let cancel = CancellationToken::new();

        let main = host
            .tick_foreground(workspace_id, &model, json!({}), &cancel)
            .await
            .unwrap();
        assert!(matches!(
            main.last_turn.unwrap().end,
            TurnEndKind::ReplyCommitted { .. }
        ));
        let matter = new_matter(&host, home.path(), workspace_id);
        let thread = host
            .tick_foreground(workspace_id, &model, json!({}), &cancel)
            .await
            .unwrap();
        assert!(matches!(
            thread.last_turn.unwrap().end,
            TurnEndKind::ReplyCommitted { .. }
        ));
        let logical = host
            .logical_main(&host.profiles().read(workspace_id).unwrap())
            .unwrap();
        let facts = private_records(home.path(), &logical);
        assert_eq!(
            facts.iter().filter(|r| r["kind"] == "agent_turn").count(),
            2
        );
        assert!(matches!(
            host.conversations().read_conversation_execution(&matter),
            Err(peer_store::StoreError::NotFound)
        ));
        assert!(matches!(
            host.conversations().read_conversation_execution(&logical),
            Err(peer_store::StoreError::NotFound)
        ));

        let requests = mock.requests.lock().unwrap();
        assert_eq!(requests.len(), 2, "{level:?}");
        let first = &requests[0];
        let second = &requests[1];
        let names = tool_names_from_request(first);
        let matter_names = tool_names_from_request(second);
        assert!(matter_names.iter().any(|n| n == "update_matter"));
        assert!(matter_names.iter().any(|n| n == "matter_start_run"));
        assert!(!names.iter().any(|n| n == "matter_start_run"));
        assert!(names.iter().any(|n| n == "matter_create"));
        for excluded in [
            "group_list",
            "group_read",
            "group_create",
            "group_send",
            "bot_roster_list",
            "bot_roster_upsert",
            "bot_roster_remove",
            "create_matter",
            "read_matter",
            "matter_create",
            "matter_dispatch",
            "dispatch_matter_run",
            "list_matters",
            "search_history",
        ] {
            assert!(!matter_names.iter().any(|n| n == excluded), "{excluded}");
        }
        for tool in [
            "read_file",
            "write_file",
            "bash",
            "matter_read",
            "matter_ask",
        ] {
            let find = |list: &[String]| {
                list.iter()
                    .position(|n| n == tool)
                    .unwrap_or_else(|| panic!("{tool} absent from {list:?}"))
            };
            assert_eq!(
                first["tools"][find(&names)],
                second["tools"][find(&matter_names)]
            );
        }
        assert!(
            second
                .to_string()
                .contains("Verify the real Matter entry point")
        );
        assert!(!second.to_string().contains("Main chat checked."));
        assert!(!second.to_string().contains("main-parity-input"));
        let stable = request_text_for_role(first, "system");
        let thread_system = request_text_for_role(second, "system");
        let syntax = "\n\nAvailable control syntax includes ";
        let (main_digest, stable_body) = split_isolation_prefix(&stable);
        let (matter_digest, thread_system) = split_isolation_prefix(&thread_system);
        assert_ne!(first["tools"], second["tools"]);
        assert_ne!(main_digest, matter_digest);
        let base = stable_body.split(syntax).next().unwrap();
        assert!(thread_system.starts_with(base));
        assert!(!thread_system.contains("peer matter create"));
        for name in [
            "read_file",
            "list_files",
            "search_files",
            "batch_search",
            "git_query",
            "read_tool_result",
            "write_file",
            "edit_file",
            "bash",
            "shell_stop",
            "web_fetch",
            "web_search",
            "matter_dispatch",
        ] {
            assert!(
                names.iter().any(|item| item == name),
                "{level:?} missing {name}"
            );
        }
        assert_direct_tool_set(&names);
        for name in ["update_plan", "request_parent_input", "notify_parent"] {
            assert!(
                !names.iter().any(|item| item == name),
                "invalid direct tool {name}"
            );
        }

        if level == LocalAccessLevel::AskBeforeLocal {
            for wire in [Wire::Chat, Wire::Responses, Wire::Anthropic, Wire::Gemini] {
                let encoder = NativeModel::new(
                    ModelConfig {
                        endpoint: mock.endpoint.clone(),
                        model: "baseline-fixture".into(),
                        provider: "fixture".into(),
                        wire,
                        generation: GenerationOptions::default(),
                    },
                    None,
                    Duration::from_secs(2),
                )
                .unwrap();
                let bytes = encoder
                    .tool_definition_bytes(first["tools"].as_array().unwrap())
                    .unwrap();
                println!(
                    "{wire:?}: {bytes} bytes, estimated {} tokens (ceil UTF-8 bytes / 3), stable system {} bytes",
                    bytes.div_ceil(3),
                    stable.len()
                );
                assert!(bytes < 96 * 1024);
            }
        }
    }
}

#[tokio::test]
async fn adr145_single_file_write_and_four_step_hint_use_real_direct_calls() {
    let home = tempdir().unwrap();
    let workspace = tempdir().unwrap();
    for file in ["criteria.txt", "reference.txt", "rollout.txt"] {
        fs::write(workspace.path().join(file), format!("Review {file}")).unwrap();
    }
    seed_injected_model(home.path());
    let host = NativeProjectHost::new(home.path(), "test", None).unwrap();
    let (entry, profile) = host
        .bind_workspace(workspace.path(), Some("Direct"))
        .unwrap();
    let workspace_id = &entry.workspace_id;
    let conversation = host.logical_main(&profile).unwrap();
    host.runner()
        .set_direct_permission_factory(Arc::new(|_| Box::new(AutoAllowPermission)));
    host.submit_user_input(
        workspace_id,
        "direct-write",
        "Write marker.txt and verify it.",
        None,
    )
    .unwrap();
    let mock = start_mock_server(vec![
        Box::new(|_| {
            sse_tool_call(
                "write",
                "write_file",
                &json!({"path":"marker.txt","content":"durable"}),
            )
        }),
        Box::new(|_| sse_tool_call("read-one", "read_file", &json!({"path":"marker.txt"}))),
        Box::new(|_| sse_tool_call("read-two", "read_file", &json!({"path":"criteria.txt"}))),
        Box::new(|_| sse_tool_call("read-three", "read_file", &json!({"path":"reference.txt"}))),
        Box::new(|_| sse_tool_call("read-four", "read_file", &json!({"path":"rollout.txt"}))),
        Box::new(|_| sse_text("The marker was written and verified.")),
    ]);
    let outcome = host
        .tick_foreground(
            workspace_id,
            &mock_model(&mock.endpoint),
            json!({}),
            &CancellationToken::new(),
        )
        .await
        .unwrap()
        .last_turn
        .unwrap();
    assert!(
        matches!(outcome.end, TurnEndKind::ReplyCommitted { .. }),
        "{outcome:?}"
    );
    assert_eq!(
        fs::read_to_string(workspace.path().join("marker.txt")).unwrap(),
        "durable"
    );
    assert!(host.supervisor().list_sessions(workspace_id).is_empty());
    let approval = peer_store::ApprovalStore::new(home.path())
        .list(Some(workspace_id), None)
        .unwrap()
        .pop()
        .unwrap();
    assert_eq!(approval["turnId"], outcome.turn_id);
    assert_eq!(approval["conversationId"], conversation);
    assert_eq!(approval["state"], "approved");
    assert!(approval["planId"].is_null() && approval["sessionId"].is_null());

    let requests = mock.requests.lock().unwrap();
    let stable = request_text_for_role(&requests[0], "system");
    for (i, request) in requests.iter().enumerate() {
        assert_eq!(request_text_for_role(request, "system"), stable);
        let user = request_text_for_role(request, "user");
        assert!(
            !user.contains("context-tail"),
            "request {i} still wraps the hint"
        );
        assert!(
            !user.contains("sha256"),
            "request {i} still carries a checksum shell"
        );
        assert_eq!(
            user.contains("[Runtime pacing notice]"),
            i == 5,
            "request {i}"
        );
    }
}

#[tokio::test]
async fn adr145_handoff_freezes_direct_writes_and_persists_checkout_facts() {
    let home = tempdir().unwrap();
    let workspace = tempdir().unwrap();
    fs::write(workspace.path().join("marker.txt"), "committed").unwrap();
    let git = |args: &[&str]| {
        let output = std::process::Command::new("git")
            .args(args)
            .current_dir(workspace.path())
            .env("GIT_TERMINAL_PROMPT", "0")
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout).unwrap().trim().to_owned()
    };
    git(&["init", "-b", "main"]);
    git(&["add", "marker.txt"]);
    git(&[
        "-c",
        "user.name=Peer Test",
        "-c",
        "user.email=peer@example.test",
        "-c",
        "commit.gpgsign=false",
        "commit",
        "-m",
        "baseline",
    ]);
    let head = git(&["rev-parse", "HEAD"]);

    seed_injected_model(home.path());
    let host = NativeProjectHost::new(home.path(), "test", None).unwrap();
    let (entry, profile) = host
        .bind_workspace(workspace.path(), Some("Handoff"))
        .unwrap();
    let workspace_id = &entry.workspace_id;
    let conversation = host.logical_main(&profile).unwrap();
    host.runner()
        .set_direct_permission_factory(Arc::new(|_| Box::new(AutoAllowPermission)));
    host.submit_user_input(
        workspace_id,
        "direct-handoff",
        "Edit this marker, then delegate the next changes in an isolated checkout.\nDo not create a Matter.",
        None,
    )
    .unwrap();
    let mock = start_mock_server(vec![
        Box::new(|_| sse_tool_call("inspect-marker", "read_file", &json!({"path":"marker.txt"}))),
        Box::new(|_| {
            sse_tool_call(
                "write",
                "write_file",
                &json!({"path":"marker.txt","content":"uncommitted","allow_overwrite":true}),
            )
        }),
        Box::new(|_| {
            sse_tool_call(
                "handoff",
                "spawn_session",
                &json!({
                    "title":"Implement remaining change",
                    "brief":"Create remaining.txt containing next. The first edit is settled.",
                    "kind":"code","readOnly":false,"isolation":"worktree","capabilityPreset":"code_edit",
                    "successCriteria":[{"kind":"file-exists","path":"remaining.txt","description":"remaining.txt exists"}],
                }),
            )
        }),
        Box::new(|req| {
            assert_eq!(last_tool_result_json(req).unwrap()["ok"], true);
            sse_tool_call(
                "late-write",
                "write_file",
                &json!({"path":"late.txt","content":"must remain absent"}),
            )
        }),
        Box::new(|req| {
            assert_eq!(
                last_tool_result_json(req).unwrap()["error"],
                "project_handoff_write_admission_closed"
            );
            sse_text("The marker is updated. The remaining work is queued in its own checkout.")
        }),
    ]);
    let outcome = host
        .tick_foreground(
            workspace_id,
            &mock_model(&mock.endpoint),
            json!({}),
            &CancellationToken::new(),
        )
        .await
        .unwrap();
    let promoted = outcome.promoted_session_ids;
    let outcome = outcome.last_turn.unwrap();
    assert!(
        matches!(outcome.end, TurnEndKind::ReplyCommitted { .. }),
        "{outcome:?}"
    );
    assert_eq!(
        fs::read_to_string(workspace.path().join("marker.txt")).unwrap(),
        "uncommitted"
    );
    assert!(!workspace.path().join("late.txt").exists());
    assert_eq!(outcome.spawned_session_ids.len(), 1);
    let plan = host
        .supervisor()
        .find_plan_by_session(workspace_id, &outcome.spawned_session_ids[0])
        .unwrap();
    let brief = "Create remaining.txt containing next. The first edit is settled.";
    assert_eq!(plan["goal"], brief);
    let session = &outcome.spawned_session_ids[0];
    let window = host
        .conversations()
        .read_public_conversation_window(session, None, None, true)
        .unwrap()
        .unwrap();
    assert_eq!(window["window"][0]["content"], brief);
    let projected =
        peer_project_agent::get_session_projected(home.path(), session, Some("report")).unwrap();
    assert_eq!(projected["report"]["taskBrief"], brief);
    assert!(projected["origin"].get("directHandoff").is_none());
    let rows = private_records(home.path(), &conversation);
    let receipt = rows
        .iter()
        .find(|row| row["directHandoff"].is_object())
        .unwrap();
    assert_eq!(receipt["directHandoff"]["git"]["head"], head);
    assert_eq!(
        receipt["directHandoff"]["git"]["paths"],
        json!(["marker.txt"])
    );
    assert!(receipt["directHandoff"]["settled"][0]["evidenceRef"].is_string());
    assert_eq!(
        plan["delegationOrigin"]["directHandoff"]["git"],
        receipt["directHandoff"]["git"]
    );
    assert_eq!(
        plan["delegationOrigin"]["directHandoff"]["settled"],
        receipt["directHandoff"]["settled"]
    );
    let parent = host
        .directory()
        .read_conversation(workspace_id, &ReadConversationOptions::default());
    assert!(!parent["messages"].as_array().unwrap().is_empty());
    assert!(!parent.to_string().contains("directHandoff"));

    // A fresh host loads the promoted Worker from disk before making its first
    // model request. The settled parent write must still be in system context.
    host.release_lease(workspace_id).unwrap();
    let resumed = NativeProjectHost::new(home.path(), "test", None).unwrap();
    resumed.ensure_lease(workspace_id).unwrap();
    assert_eq!(promoted.as_slice(), std::slice::from_ref(session));
    let model = start_mock_server(vec![Box::new(|_| {
        sse_text("Checked the handoff, remaining file is pending.")
    })]);
    let mut permission = AutoAllowPermission;
    let result = resumed
        .run_promoted_session(
            workspace_id,
            session,
            &mock_model(&model.endpoint),
            None,
            &mut permission,
            3,
            &CancellationToken::new(),
        )
        .await
        .unwrap();
    let requests = model.requests.lock().unwrap();
    assert_eq!(requests.len(), 1, "{}", result.status);
    let system = request_text_for_role(&requests[0], "system");
    assert!(system.contains("uses an isolated Git worktree"), "{system}");
    assert!(system.contains("Uncommitted changes in the direct checkout were not transferred"));
    assert!(system.contains(&head));
    assert!(system.contains("\"settled\":["));
    assert!(system.contains("tool-result://"));
    assert!(!request_text_for_role(&requests[0], "user").contains("\"settled\":"));
}

#[tokio::test]
async fn adr145_mounted_skill_runs_with_shared_effect_evidence_and_records_encoder_capacity() {
    let home = tempdir().unwrap();
    let workspace = tempdir().unwrap();
    let skill = home.path().join("skills/fixture-skill");
    fs::create_dir_all(&skill).unwrap();
    fs::write(skill.join("SKILL.md"), "---\nname: Fixture Skill\ndescription: Read the fixture guide\n---\nThe mounted guide is available.\n").unwrap();
    seed_injected_model(home.path());
    let host = NativeProjectHost::new(home.path(), "test", None).unwrap();
    let (entry, _) = host
        .bind_workspace(workspace.path(), Some("Mounted"))
        .unwrap();
    host.submit_user_input(
        &entry.workspace_id,
        "mounted-fixture",
        "Read the mounted guide.",
        None,
    )
    .unwrap();
    let mock = start_mock_server(vec![
        Box::new(|req| {
            assert!(tool_names_from_request(req).contains(&"skill__fixture-skill".to_owned()));
            sse_tool_call("read-skill", "skill__fixture-skill", &json!({}))
        }),
        Box::new(|req| {
            assert!(latest_autonomy_tool_result(req).contains("The mounted guide is available."));
            sse_text("I read the guide.")
        }),
    ]);
    let report = host
        .tick_foreground(
            &entry.workspace_id,
            &mock_model(&mock.endpoint),
            json!({}),
            &CancellationToken::new(),
        )
        .await
        .unwrap();
    assert!(matches!(
        report.last_turn.unwrap().end,
        TurnEndKind::ReplyCommitted { .. }
    ));
    let requests = mock.requests.lock().unwrap();
    let definitions = requests[0]["tools"].as_array().unwrap();
    let mounted: Vec<_> = definitions
        .iter()
        .filter(|definition| definition["function"]["name"] == "skill__fixture-skill")
        .cloned()
        .collect();
    for wire in [Wire::Chat, Wire::Responses, Wire::Anthropic, Wire::Gemini] {
        let encoder = NativeModel::new(
            ModelConfig {
                endpoint: mock.endpoint.clone(),
                model: "baseline-fixture".into(),
                provider: "fixture".into(),
                wire,
                generation: GenerationOptions::default(),
            },
            None,
            Duration::from_secs(2),
        )
        .unwrap();
        let bytes = encoder.tool_definition_bytes(definitions).unwrap();
        let mounted_bytes = encoder.tool_definition_bytes(&mounted).unwrap();
        println!(
            "{wire:?} one mounted skill: {bytes} total tool bytes / {} estimated input tokens, {mounted_bytes} mounted tool bytes",
            bytes.div_ceil(3)
        );
        assert!(mounted_bytes < 24 * 1024);
    }
}

#[tokio::test]
async fn adr145_long_mcp_inventory_projects_an_omitted_alias_on_demand() {
    let home = tempdir().unwrap();
    let checkout = tempdir().unwrap();
    let tools: Vec<_> = [("alpha", 12), ("beta", 12), ("gamma", 12), ("overlong", 34)].into_iter().map(|(name, fields)| {
        let properties: serde_json::Map<_,_> = (0..fields).map(|index| (format!("field_{index}"),
            json!({"type":"string","description":format!("{name}-{index} {}", "P".repeat(900))}))).collect();
        json!({"name":name,"description":format!("Tool {name}"),
            "inputSchema":{"type":"object","properties":properties}})
    }).collect();
    fs::write(
        home.path().join("mcp-registry.json"),
        json!({
            "version": 1,
            "servers": [{"id":"long","name":"Long MCP fixture","enabled":true,
                "transport":"stdio","command":"/usr/bin/true","args":[],"tools":tools}]
        })
        .to_string(),
    )
    .unwrap();
    seed_injected_model(home.path());
    let host = NativeProjectHost::new(home.path(), "test", None).unwrap();
    let (entry, _) = host
        .bind_workspace(checkout.path(), Some("Mounted capacity"))
        .unwrap();
    host.submit_user_input(
        &entry.workspace_id,
        "capacity-input",
        "Find the gamma mounted tool.",
        None,
    )
    .unwrap();
    let mock = start_mock_server(vec![
        Box::new(|request| {
            let names = tool_names_from_request(request);
            assert!(
                names.contains(&"activate_mounted_tools".to_owned()),
                "{names:?}"
            );
            assert!(names.contains(&"mcp__long__alpha".to_owned()), "{names:?}");
            assert!(!names.contains(&"mcp__long__gamma".to_owned()), "{names:?}");
            sse_tool_call(
                "mount-gamma",
                "activate_mounted_tools",
                &json!({"query":"gamma","aliases":["mcp__long__gamma"]}),
            )
        }),
        Box::new(|request| {
            let names = tool_names_from_request(request);
            assert!(names.contains(&"mcp__long__gamma".to_owned()), "{names:?}");
            assert!(latest_autonomy_tool_result(request).contains("mcp__long__gamma"));
            let definitions = request["tools"].as_array().unwrap();
            let gamma = definitions
                .iter()
                .find(|row| row["function"]["name"] == "mcp__long__gamma")
                .unwrap();
            assert_eq!(
                gamma["function"]["parameters"]["properties"]
                    .as_object()
                    .unwrap()
                    .len(),
                12
            );
            let mounted_bytes = definitions
                .iter()
                .filter(|row| {
                    row["function"]["name"]
                        .as_str()
                        .unwrap_or("")
                        .starts_with("mcp__")
                })
                .collect::<Vec<_>>();
            assert!(serde_json::to_vec(&mounted_bytes).unwrap().len() <= 24 * 1024);
            sse_tool_call(
                "mount-overlong",
                "activate_mounted_tools",
                &json!({"aliases":["mcp__long__overlong"]}),
            )
        }),
        Box::new(|request| {
            assert!(!tool_names_from_request(request).contains(&"mcp__long__overlong".to_owned()));
            assert!(
                latest_autonomy_tool_result(request).contains("project_tool_definition_capacity")
            );
            sse_text("Gamma is available.")
        }),
    ]);
    let report = host
        .tick_foreground(
            &entry.workspace_id,
            &mock_model(&mock.endpoint),
            json!({}),
            &CancellationToken::new(),
        )
        .await
        .unwrap();
    assert!(matches!(
        report.last_turn.unwrap().end,
        TurnEndKind::ReplyCommitted { .. }
    ));
    let requests = mock.requests.lock().unwrap();
    let original = request_text_for_role(&requests[0], "system");
    let activated = request_text_for_role(&requests[1], "system");
    let (original_digest, original_body) = split_isolation_prefix(&original);
    let (activated_digest, activated_body) = split_isolation_prefix(&activated);
    assert_ne!(requests[0]["tools"], requests[1]["tools"]);
    assert_ne!(original_digest, activated_digest);
    assert_eq!(original_body, activated_body);
    assert_eq!(requests[1]["tools"], requests[2]["tools"]);
    assert_eq!(activated, request_text_for_role(&requests[2], "system"));
}

#[tokio::test]
async fn bound_start_run_checks_revision_and_replays_only_the_original_receipt() {
    let home = tempdir().unwrap();
    let workspace = tempdir().unwrap();
    seed_injected_model(home.path());
    let host = NativeProjectHost::new(home.path(), "test", None).unwrap();
    let (entry, _) = host
        .bind_workspace(workspace.path(), Some("First Worker"))
        .unwrap();
    let w = &entry.workspace_id;
    PolicyStore::new(home.path())
        .initialize(
            LocalAccessLevel::FullLocal,
            &peer_project_agent::now_iso(),
            None,
        )
        .unwrap();
    host.ensure_lease(w).unwrap();
    let id = new_matter(&host, home.path(), w);
    let service = MatterService::new(home.path());
    let read = || service.get(w, &id, &Default::default()).unwrap();
    let revision = read()["matter"]["revision"].as_u64().unwrap();
    let request = json!({"matterId":id,"expectedRevision":revision,"operationId":"initial-run","run":{"instruction":"Inspect the project","isolation":"none","executionMode":"read_only_research","deliveryContract":"research_report"}});
    let mut invalid = request.clone();
    invalid["expectedRevision"] = json!(revision + 1);
    let mut another = request.clone();
    another["operationId"] = json!("another-run");
    let mut script: Vec<ScriptHandler> = vec![];
    for (call, args) in [
        ("bad-version", invalid),
        ("initial", request.clone()),
        ("duplicate", request),
        ("another", another),
    ] {
        script.push(Box::new(move |_| {
            sse_tool_call(call, "matter_start_run", &args)
        }));
    }
    script.push(Box::new(|_| sse_text("Reviewed.")));
    let mock = start_mock_server(script);
    host.tick_foreground(
        w,
        &mock_model(&mock.endpoint),
        json!({}),
        &CancellationToken::new(),
    )
    .await
    .unwrap();
    let requests = mock.requests.lock().unwrap();
    let results: Vec<_> = requests.iter().skip(1).map(last_tool_result_json).collect();
    assert_eq!(results.len(), 4, "{results:?}");
    assert_eq!(read()["runs"].as_array().unwrap().len(), 1, "{results:?}");
    let first = results[1].as_ref().unwrap();
    assert!(first["run"].is_object(), "{results:?}");
    assert_eq!(results[1], results[2]);
    for i in [0, 3] {
        assert!(
            results[i].as_ref().is_none_or(|v| v["run"].is_null()),
            "{results:?}"
        );
    }
}

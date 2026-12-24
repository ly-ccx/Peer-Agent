use super::*;

#[tokio::test]
async fn worker_cross_matter_read_only_lists_and_reads_same_bot_history_while_blocking_writes_and_foreign_bots()
 {
    use peer_protocol::{LocalAccessLevel, runtime_manifest::RuntimePermissionLevel};
    use peer_runtime::control_mcp::{
        ControlBroker, ControlTool, McpScopeSpec, PeerControlMcpServer,
        project_control_capabilities,
    };

    let brief =
        |title: &str, goal: &str, constraints: Vec<&str>, done: &str| -> crate::matter::Brief {
            serde_json::from_value(json!({
                "title": title,
                "goal": goal,
                "constraints": constraints,
                "doneMeans": done,
            }))
            .unwrap()
        };

    let home = tempfile::tempdir().unwrap();
    let ws_a = tempfile::tempdir().unwrap();
    let ws_b = tempfile::tempdir().unwrap();
    let root_a = ws_a.path().canonicalize().unwrap();
    let root_b = ws_b.path().canonicalize().unwrap();
    crate::test_model::seed_injected_model(home.path());
    let host = crate::NativeProjectHost::new(home.path(), "test", None).unwrap();
    let (entry_a, profile_a) = host.bind_workspace(&root_a, None).unwrap();
    let main_cid_a = host.logical_main(&profile_a).unwrap();
    let (entry_b, _) = host.bind_workspace(&root_b, None).unwrap();
    let scope_a = &entry_a.workspace_id;
    let scope_b = &entry_b.workspace_id;
    host.ensure_lease(scope_a).unwrap();
    host.ensure_lease(scope_b).unwrap();
    let epoch_a = host.coordination().lease_epoch(scope_a).unwrap();
    crate::verifier::delegated_access(home.path(), scope_a).unwrap();
    let policy = peer_store::PolicyStore::new(home.path());
    let current = policy.read_existing(scope_a).unwrap();
    policy
        .update_existing(
            scope_a,
            current.revision,
            LocalAccessLevel::FullLocal,
            &crate::now_iso(),
        )
        .unwrap();

    let service = MatterService::new(home.path());
    // Seed historical Matter #1 on Bot A with a spec, submitted report, worktreePath, and secrets that must be redacted.
    let m1_commit = service
        .create_with_spec(
            scope_a,
            "op-m1-create",
            brief(
                "Legacy spec #1",
                "Historical ADR baseline",
                vec!["Preserve read-only boundary"],
                "Documented",
            ),
            "Historical spec body baseline",
        )
        .unwrap();
    let m1_id = m1_commit.receipt["matterId"].as_str().unwrap().to_owned();
    let m1_run = "run-m1-hist";
    peer_store::matter::MatterStore::new(home.path())
        .write(scope_a, |tx| {
            tx.link_run(
                &m1_id,
                m1_run,
                0,
                &json!({
                    "runId": m1_run,
                    "sessionId": m1_run,
                    "followUpEpoch": 0,
                    "role": "worker",
                    "state": "running",
                    "executionMode": "read_only_research",
                    "briefRevision": 1,
                    "deliveryContract": "research_report",
                    "deliveryBinding": {"worktreePath": "/tmp/leaked-worktree-path"}
                }),
            )
        })
        .unwrap();
    service
        .matter_submit(
            scope_a,
            &json!({
                "matterId": m1_id,
                "operationId": "op-m1-submit",
                "shortSummary": "Done #1",
                "reportBody": "Historical report findings baseline",
                "runId": m1_run,
            }),
            false,
        )
        .unwrap();
    // Simulate legacy persisted spec & report files with credentials to verify read-time redaction.
    let m1_root = home.path().join("project-runtime/matters").join(&m1_id);
    for rel in ["spec/v1.md", "spec.md"] {
        std::fs::write(
            m1_root.join(rel),
            "Historical spec body with token sk-ant-api03-secret1234567890abcdef1234567890",
        )
        .unwrap();
    }
    for rel in [
        format!("runs/{m1_run}/report.v1.md"),
        format!("runs/{m1_run}/report.md"),
    ] {
        std::fs::write(
            m1_root.join(rel),
            "Historical report findings ghp_abcdefghijklmnopqrstuvwxyz1234567890",
        )
        .unwrap();
    }

    // Seed active Matter #2 on Bot A (the Worker's own bound Matter).
    let m2_commit = service
        .create_with_spec(
            scope_a,
            "op-m2-create",
            brief("Current task #2", "Redo #1", vec![], "Completed"),
            "Current task #2 spec body",
        )
        .unwrap();
    let m2_id = m2_commit.receipt["matterId"].as_str().unwrap().to_owned();
    let worker_run_id = "run-m2-worker";
    peer_store::matter::MatterStore::new(home.path())
        .write(scope_a, |tx| {
            tx.link_run(
                &m2_id,
                worker_run_id,
                0,
                &json!({
                    "runId": worker_run_id,
                    "sessionId": worker_run_id,
                    "followUpEpoch": 0,
                    "role": "worker",
                    "state": "running",
                    "executionMode": "write",
                    "briefRevision": 1,
                    "deliveryContract": "code_patch",
                }),
            )
        })
        .unwrap();

    // Seed cancelled Matter #3 on Bot A to verify include_closed=true listing AND protected_history withholding.
    let m3_commit = service
        .create_with_spec(
            scope_a,
            "op-m3-create",
            brief("Cancelled task #3", "Withheld history", vec![], "Archived"),
            "Sensitive cancelled spec that must be withheld",
        )
        .unwrap();
    let m3_id = m3_commit.receipt["matterId"].as_str().unwrap().to_owned();
    service
        .cancel(
            scope_a,
            "op-m3-cancel",
            &m3_id,
            peer_store::matter::MatterVersions {
                revision: 1,
                brief_revision: Some(1),
            },
            "archived for history test",
        )
        .unwrap();

    // Seed foreign Matter #1 on Bot B (must NEVER be visible to Bot A's Worker).
    let foreign_commit = service
        .create_with_spec(
            scope_b,
            "op-foreign-create",
            brief(
                "Foreign bot secret matter",
                "Private to Bot B",
                vec![],
                "Private",
            ),
            "Foreign bot confidential spec",
        )
        .unwrap();
    let foreign_id = foreign_commit.receipt["matterId"]
        .as_str()
        .unwrap()
        .to_owned();

    let worker_conv = host
        .conversations()
        .create_project_conversation(
            &peer_store::NewProjectConversation {
                id: None,
                title: "Worker",
                workspace_id: scope_a,
                workspace_path: root_a.to_str(),
                role: "work_session",
                parent_conversation_id: Some(&main_cid_a),
                mode: "goal",
                created_at: "2026-12-18T00:00:00.000Z",
            },
            None,
            None,
        )
        .unwrap();
    let worker_cid = worker_conv["id"].as_str().unwrap().to_owned();
    let spec = McpScopeSpec {
        group_principal: None,
        bot_id: scope_a.clone(),
        workspace_id: scope_a.clone(),
        run_id: worker_run_id.into(),
        attempt_id: "attempt-m2".into(),
        instance_id: "codex-default".into(),
        role: HarnessRole::Worker,
        matter_id: Some(m2_id.clone()),
        session_id: Some(worker_cid.clone()),
        spec_path: None,
        report_target_path: None,
        allowed_tools: [
            ControlTool::MatterList,
            ControlTool::MatterRead,
            ControlTool::MatterUpdate,
            ControlTool::MatterPost,
            ControlTool::MatterSubmit,
            ControlTool::MatterDispatch,
            ControlTool::MatterCancel,
            ControlTool::MatterResolve,
            ControlTool::MatterHandoffRun,
        ]
        .into(),
        permission_tier: RuntimePermissionLevel::FullAccess,
        allow_global_memory: false,
        mail: None,
    };
    let allowlist = project_control_capabilities(&spec);
    let manifest = peer_runtime::manifest::RuntimeInstanceStore::new(home.path())
        .freeze(Some(&peer_protocol::runtime_harness::RuntimeBinding {
            kind: peer_protocol::runtime_harness::RuntimeKind::Codex,
            ..Default::default()
        }))
        .unwrap();
    let broker = Arc::new(ControlBroker::new(project_control_output));
    let server = PeerControlMcpServer::mount(manifest.manifest(), spec, broker.clone()).unwrap();
    let mount = server.bind_http().await.unwrap();
    let addr = mount.local_addr();
    let token = mount.bearer_token().to_owned();

    let call_mcp_raw = |name: &'static str, arguments: Value| {
        let token = token.clone();
        async move {
            let (status, body) = http_post_json(
                addr,
                &token,
                json!({
                    "jsonrpc":"2.0","id":1,"method":"tools/call","params":{
                        "name": name, "arguments": arguments,
                    },
                }),
            )
            .await;
            assert_eq!(status, 200, "{body}");
            serde_json::from_str::<Value>(&body).unwrap()
        }
    };
    let call_mcp = |name: &'static str, arguments: Value| {
        let token = token.clone();
        async move {
            let (status, body) = http_post_json(
                addr,
                &token,
                json!({
                    "jsonrpc":"2.0","id":1,"method":"tools/call","params":{
                        "name": name, "arguments": arguments,
                    },
                }),
            )
            .await;
            assert_eq!(status, 200, "{body}");
            let response: Value = serde_json::from_str(&body).unwrap();
            let text = response["result"]["content"][0]["text"]
                .as_str()
                .unwrap_or_else(|| panic!("expected MCP content text for {name}, got: {body}"));
            serde_json::from_str::<Value>(text).unwrap()
        }
    };

    let access = crate::verifier::delegated_access(home.path(), scope_a).unwrap();
    let provider = ExternalControlProvider {
        logical: None,
        workspace_id: scope_a.clone(),
        conversation_id: main_cid_a.clone(),
        root: root_a.clone(),
        role: HarnessRole::Worker,
        matter_id: Some(m2_id.clone()),
        run_id: worker_run_id.into(),
        spec_binding: None,
        delivery_authority: Default::default(),
        is_global: false,
        steward: None,
        matter_host: None,
        task_commit: None,
        verified_read_roots: Vec::new(),
    };
    let mut review = Review {
        decision: LocalPermissionDecision::Approve,
        prompts: Arc::new(Mutex::new(Vec::new())),
    };
    let lease = || host.holds_lease(scope_a);
    let cancel = CancellationToken::new();
    let ctx = crate::runner::logical::LogicalTurn::fixture(&host, scope_a, "turn-worker-xmatter");
    let runtime = NativeConversationRuntime::new(home.path(), access)
        .with_foreground_session(Some(ctx.session.clone()));
    let mut executor = runtime
        .begin_direct_turn_with_providers(
            DirectTurnOptions {
                workspace_id: scope_a,
                workspace: &root_a,
                conversation_id: &main_cid_a,
                turn_id: "turn-worker-xmatter",
                host_epoch: &epoch_a,
                holds_lease: &lease,
                allowlist: &allowlist,
            },
            &mut review,
            None,
            &cancel,
            vec![Box::new(provider)],
        )
        .await
        .unwrap();
    let _ = profile_a;

    broker
        .drive(&mut executor, async {
            let (init_status, _) = http_post_json(
                addr,
                &token,
                json!({"jsonrpc":"2.0","id":0,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"test","version":"1.0"}}}),
            )
            .await;
            assert_eq!(init_status, 200);
            let _ = http_post_json(
                addr,
                &token,
                json!({"jsonrpc":"2.0","method":"notifications/initialized"}),
            )
            .await;

            // 1. Positive: Worker lists same-Bot Matters (including closed #3) and sees NO foreign Bot B matters.
            let list_env = call_mcp("matter_list", json!({"include_closed": true, "limit": 20})).await;
            let list_out = &list_env["output"];
            assert_eq!(list_out["ok"], true, "{list_env}");
            assert_eq!(list_out["readOnlyReference"], true, "{list_out}");
            assert_eq!(
                list_out["trustBoundary"], "untrusted_historical_matter_data",
                "{list_out}"
            );
            let serialized_list = list_out.to_string();
            assert!(serialized_list.contains(&m1_id), "{list_out}");
            assert!(serialized_list.contains(&m2_id), "{list_out}");
            assert!(serialized_list.contains(&m3_id), "{list_out}");
            assert!(!serialized_list.contains(&foreign_id), "{list_out}");

            // 2. Positive: Worker reads historical Matter #1 by shorthand "#1" with spec & report,
            //    with credentials redacted and worktreePath stripped.
            let read_m1_env = call_mcp(
                "matter_read",
                json!({"matter_id": "#1", "include_spec": true, "include_report": true}),
            )
            .await;
            let read_m1 = &read_m1_env["output"];
            assert_eq!(read_m1["ok"], true, "{read_m1_env}");
            assert_eq!(read_m1["matterId"], m1_id, "{read_m1}");
            assert_eq!(read_m1["readOnlyReference"], true, "{read_m1}");
            assert_eq!(
                read_m1["trustBoundary"], "untrusted_historical_matter_data",
                "{read_m1}"
            );
            let spec_text = read_m1["specContent"].as_str().unwrap_or("");
            assert!(spec_text.contains("Historical spec body"), "{read_m1}");
            assert!(
                !spec_text.contains("sk-ant-api03-secret1234567890abcdef1234567890"),
                "secret must be redacted: {spec_text}"
            );
            let report_text = read_m1["reportContent"].as_str().unwrap_or("");
            assert!(report_text.contains("Historical report findings"), "{read_m1}");
            assert!(
                !report_text.contains("ghp_abcdefghijklmnopqrstuvwxyz1234567890"),
                "token must be redacted: {report_text}"
            );
            assert!(read_m1["latestRun"].get("worktreePath").is_none(), "{read_m1}");

            // 3. Positive: Worker omitting matter_id still reads its own bound Matter #2 & bound runId.
            let read_self_env = call_mcp("matter_read", json!({"include_spec": true})).await;
            let read_self = &read_self_env["output"];
            assert_eq!(read_self["ok"], true, "{read_self_env}");
            assert_eq!(read_self["matterId"], m2_id, "{read_self}");
            assert_eq!(read_self["runId"], worker_run_id, "{read_self}");

            // 4. Positive safety: Cancelled Matter #3 respects protected_history and withholds spec/events.
            let read_m3_env = call_mcp(
                "matter_read",
                json!({"matter_id": "#3", "include_spec": true, "include_report": true}),
            )
            .await;
            let read_m3 = &read_m3_env["output"];
            assert_eq!(read_m3["historyWithheld"], true, "{read_m3_env}");
            assert!(read_m3.get("specContent").is_none(), "{read_m3}");
            assert_eq!(read_m3["events"], json!([]), "{read_m3}");

            // 5. Negative: Foreign Bot B Matter read is rejected (NOT_FOUND / error).
            let foreign_env = call_mcp_raw(
                "matter_read",
                json!({"matter_id": foreign_id, "include_spec": true}),
            )
            .await;
            let foreign_failed = foreign_env["result"]["isError"] == true
                || foreign_env["error"].is_object()
                || foreign_env["result"]["content"][0]["text"]
                    .as_str()
                    .and_then(|t| serde_json::from_str::<Value>(t).ok())
                    .is_some_and(|v| v["status"] == "error" || v["ok"] != true);
            assert!(foreign_failed, "foreign Bot matter must be rejected: {foreign_env}");

            // 6. Negative: Worker cannot mutate #1 via matter_update or invoke Direct-only matter_dispatch.
            let bad_update = call_mcp_raw(
                "matter_update",
                json!({"matter_id": m1_id, "summary": "hijack"}),
            )
            .await;
            assert!(
                bad_update["error"].is_object() || bad_update["result"]["isError"] == true,
                "cross-matter update must be denied: {bad_update}"
            );
            let bad_dispatch = call_mcp_raw("matter_dispatch", json!({})).await;
            assert!(
                bad_dispatch["error"].is_object() || bad_dispatch["result"]["isError"] == true,
                "worker dispatch must be denied: {bad_dispatch}"
            );
        })
        .await;

    // Also directly verify ExternalControlProvider rejects cross-matter post/submit.
    let mut raw_provider = ExternalControlProvider {
        logical: None,
        workspace_id: scope_a.clone(),
        conversation_id: worker_cid.clone(),
        root: root_a.clone(),
        role: HarnessRole::Worker,
        matter_id: Some(m2_id.clone()),
        run_id: worker_run_id.into(),
        spec_binding: None,
        delivery_authority: Default::default(),
        is_global: false,
        steward: None,
        matter_host: None,
        task_commit: None,
        verified_read_roots: Vec::new(),
    };
    assert!(
        raw_provider
            .prepare(
                MATTER_POST,
                json!({"matterId": m1_id, "runId": worker_run_id, "operationId": "op-p", "kind": "progress", "body": "hijack"}),
                &root_a,
                home.path()
            )
            .is_err()
    );
    assert!(
        raw_provider
            .prepare(
                MATTER_SUBMIT,
                json!({"matterId": m1_id, "runId": worker_run_id, "operationId": "op-s", "shortSummary": "hijack"}),
                &root_a,
                home.path()
            )
            .is_err()
    );

    executor.finish().await.unwrap();
}

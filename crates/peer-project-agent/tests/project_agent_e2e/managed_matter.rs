use super::*;
use peer_project_agent::matter::{LiveDispatch, MatterService};

#[tokio::test]
async fn managed_worker_reads_bound_spec_and_edits_its_workspace() {
    let temp = tempdir().unwrap();
    let home = temp.path().canonicalize().unwrap().join(".peer-agent");
    let managed = home.join("projects/managed");
    fs::create_dir_all(&home).unwrap();
    seed_injected_model(&home);
    let host = NativeProjectHost::new(&home, "test", Some(1)).unwrap();
    let bot = host.create_managed_bot(Some(&managed), "技术调研").unwrap();
    let sibling = host.create_managed_bot(Some(&managed), "other").unwrap();
    assert_eq!(bot["profile"]["managed"], true, "{bot}");
    assert_eq!(bot["profile"]["displayName"], "技术调研", "{bot}");
    let scope = bot["workspaceId"].as_str().unwrap();
    let workspace = Path::new(bot["path"].as_str().unwrap());
    assert_eq!(
        workspace.file_name().and_then(|n| n.to_str()),
        Some(format!("bot-{}", &scope[..8]).as_str())
    );
    let sibling_workspace = Path::new(sibling["path"].as_str().unwrap());
    let sibling_folder = sibling_workspace
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap();
    let other = sibling_workspace.join("secret.txt");
    fs::write(&other, "private").unwrap();
    host.ensure_lease(scope).unwrap();
    let service = MatterService::new(&home);
    let turn = LiveDispatch {
        scope,
        workspace,
        conversation_id: &host
            .logical_main(&host.profiles().read(scope).unwrap())
            .unwrap(),
        anchors: &["input-test".into()],
        holds_lease: true,
    };
    let args = json!({
        "operationId":"managed-worker", "title":"Managed worker", "goal":"Edit the note",
        "instruction":"Read spec.md and edit the note", "doneMeans":["Note updated"],
        "specBody":"managed authoritative content", "isolation":"none", "deliveryContract":"conditional_fix"
    });
    let dispatch = service
        .dispatch_supervised(host.supervisor(), &turn, &args)
        .unwrap();
    let session = dispatch["sessionId"].as_str().unwrap();
    let matter = dispatch["matterId"].as_str().unwrap();
    let spec = home
        .join("project-runtime/matters")
        .join(matter)
        .join("spec.md");
    assert!(spec.is_file());
    host.supervisor().promote_queued(scope, true).unwrap();
    let mut script: Vec<ScriptHandler> = vec![];
    for (i, (tool, args)) in [
        ("read_file", json!({"path":"spec.md"})),
        ("read_file", json!({"path":spec})),
        (
            "write_file",
            json!({"path":"task-123456789.txt","content":"before"}),
        ),
        (
            "edit_file",
            json!({"path":"task-123456789.txt","old_string":"before","new_string":"after"}),
        ),
        ("read_file", json!({"path":"task-123456789.txt"})),
        ("list_files", json!({"path":"."})),
        ("search_files", json!({"path":".","query":"after"})),
    ]
    .into_iter()
    .enumerate()
    {
        script.push(Box::new(move |_| {
            sse_tool_call(&format!("managed-{i}"), tool, &args)
        }));
    }
    script.push(Box::new(|_| sse_text(r#"Note updated.
{"scope":"managed note","method":"edit_file","evidence":"task-123456789.txt","counterexamples":"none","uncovered":"none"}"#)));
    let server = start_mock_server(script);
    let outcome = host
        .run_promoted_session(
            scope,
            session,
            &mock_model(&server.endpoint),
            None,
            &mut AutoAllowPermission,
            Some(12),
            &CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(
        outcome.status, "completed",
        "{} {:?}",
        outcome.stop, outcome.failure_detail
    );
    let plan = host
        .supervisor()
        .find_plan_by_session(scope, session)
        .unwrap();
    let worker = plan["delegationOrigin"]["workerConversationId"]
        .as_str()
        .unwrap();
    let history = host.conversations().read_execution_history(worker).unwrap();
    let results: Vec<_> = history
        .history
        .messages
        .iter()
        .flat_map(|row| row["segments"].as_array().into_iter().flatten())
        .filter(|segment| segment["type"] == "tool-call")
        .map(|segment| &segment["result"])
        .collect();
    assert_eq!(results.len(), 7, "{results:?}");
    for (i, result) in results.iter().enumerate() {
        assert_eq!(result["status"], "success", "{result}");
        assert!(result["evidence"].is_object());
        if i < 2 {
            assert!(
                result["output"]["content"]
                    .as_str()
                    .unwrap()
                    .contains("managed authoritative content")
            );
        }
    }
    assert_eq!(
        fs::read_to_string(workspace.join("task-123456789.txt")).unwrap(),
        "after"
    );
    let mut registry = ProviderRegistry::default();
    let projection = registry.project().unwrap();
    fs::write(workspace.join(".env"), "private").unwrap();
    for path in [
        other,
        home.join("projects/registry.json"),
        home.join("global-bot-bootstrap.json"),
        home.join("projects").join(scope).join("profile.json"),
        home.join("settings.json"),
        home.join("llm-providers.json"),
        home.join("credentials.vault.json"),
        home.join("project-runtime/matters.sqlite"),
        home.join("project-runtime/matters/other/spec.md"),
        format!("../{sibling_folder}/secret.txt").into(),
        ".env".into(),
    ] {
        let result = registry.prepare(
            &projection,
            "read_file",
            json!({"path":path}),
            workspace,
            &home,
        );
        assert_eq!(
            result.err().unwrap().0,
            "protected_tool_target_denied",
            "{path:?}"
        );
    }
}

#[tokio::test]
async fn matter_worker_projects_bot_tools_and_enforces_read_only_diagnostics() {
    for (read_only, required, child) in [
        (true, json!([]), false),
        (true, json!(["local.shell.exec"]), true),
        (false, json!([]), false),
        (false, json!(["local.file.write"]), false),
    ] {
        check_worker_projection(read_only, required, child).await;
    }
}

async fn check_worker_projection(read_only: bool, required: Value, child: bool) {
    use base64::Engine;
    let temp = tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let home = root.join("home");
    let origin = root.join("project");
    let workspace = if child {
        origin.join("src")
    } else {
        origin.clone()
    };
    fs::create_dir_all(&workspace).unwrap();
    fs::create_dir_all(home.join("skills/demo")).unwrap();
    fs::write(
        home.join("skills/demo/SKILL.md"),
        "---\nname: demo\ndescription: inspect\n---\nBody\n",
    )
    .unwrap();
    fs::write(home.join("mcp-registry.json"),json!({"version":1,"servers":[{
        "id":"docs","displayName":"Docs","enabled":true,"transport":"streamable_http","url":"https://example.com/mcp","auth":{"mode":"none"},
        "policy":{"trusted":true,"visibleByDefault":true,"requirePermission":true},
        "tools":[{"name":"inspect","description":"Read","riskLevel":"L1_local_read"},{"name":"publish","description":"Write","riskLevel":"L3_external_write"}]
    }]}).to_string()).unwrap();
    let png = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=";
    fs::write(
        workspace.join("shot.png"),
        base64::engine::general_purpose::STANDARD
            .decode(png)
            .unwrap(),
    )
    .unwrap();
    fs::write(workspace.join("lib.rs"), "// project source").unwrap();
    git_cmd(&workspace, &["init", "-b", "main"]);
    git_cmd(&workspace, &["add", "."]);
    git_cmd(
        &workspace,
        &[
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.com",
            "commit",
            "-m",
            "base",
        ],
    );
    seed_injected_model(&home);
    let host = NativeProjectHost::new(&home, "test", Some(1)).unwrap();
    if child {
        git_cmd(&origin, &["clone", "-q", "src", "other"]);
    }
    let (entry, profile) = host.bind_workspace(&origin, Some("Research")).unwrap();
    let scope = &entry.workspace_id;
    host.ensure_lease(scope).unwrap();
    let store = peer_store::PolicyStore::new(&home);
    store
        .initialize(
            peer_protocol::LocalAccessLevel::FullLocal,
            &peer_project_agent::now_iso(),
            None,
        )
        .unwrap();
    assert_eq!(
        store.read_existing(scope).unwrap().access_level,
        peer_protocol::LocalAccessLevel::FullLocal
    );
    let service = MatterService::new(&home);
    let turn = LiveDispatch {
        scope,
        workspace: &origin,
        conversation_id: &host.logical_main(&profile).unwrap(),
        anchors: &["worker-test".into()],
        holds_lease: true,
    };
    let mode = if read_only { "read_only" } else { "worktree" };
    let mut args = json!({"operationId":"worker-test","title":"Inspect","goal":"Inspect project","doneMeans":["Report"],"specBody":"authoritative content","workspaceMode":mode,"requiredCapabilities":required});
    if child {
        args["targetRepo"] = json!("../unbound");
        assert!(
            service
                .dispatch_supervised(host.supervisor(), &turn, &args)
                .is_err()
        );
        args["targetRepo"] = json!("src");
    }
    if !read_only {
        args["isolation"] = json!("worktree");
    }
    if read_only {
        let mut invalid = args.clone();
        invalid["requiredCapabilities"] = json!(["local.file.edit"]);
        assert!(
            service
                .dispatch_supervised(host.supervisor(), &turn, &invalid)
                .is_err()
        );
    }
    let dispatch = service
        .dispatch_supervised(host.supervisor(), &turn, &args)
        .unwrap();
    let session = dispatch["sessionId"].as_str().unwrap();
    let spec = home
        .join("project-runtime/matters")
        .join(dispatch["matterId"].as_str().unwrap())
        .join("spec.md");
    host.supervisor().promote_queued(scope, true).unwrap();
    let plan = host
        .supervisor()
        .find_plan_by_session(scope, session)
        .unwrap();
    assert_eq!(plan["delegationOrigin"]["requiredCapabilities"], required);
    if read_only {
        assert_eq!(plan["targetWorkspacePath"], json!(workspace));
    } else {
        assert_eq!(plan["deliveryBinding"]["executionIsolation"], "worktree");
    }
    let mut script: Vec<ScriptHandler> = vec![];
    if read_only {
        let image = if child {
            let path = spec.with_file_name("managed.png");
            fs::copy(workspace.join("shot.png"), &path).unwrap();
            path
        } else {
            "shot.png".into()
        };
        for (i, (tool, args)) in [
            ("read_file", json!({"path":"spec.md"})),
            ("read_file", json!({"path":spec})),
            ("read_file", json!({"path":"lib.rs"})),
            ("bash", json!({"command":"git status --short | head"})),
            ("bash", json!({"command":"touch probe.txt"})),
            ("bash", json!({"command":"echo x>probe.txt"})),
            ("read_image", json!({"path":image})),
        ]
        .into_iter()
        .enumerate()
        {
            script.push(Box::new(move |_| {
                sse_tool_call(&format!("probe-{i}"), tool, &args)
            }));
        }
    }
    script.push(Box::new(|_| sse_text("Inspected the repository.")));
    let server = start_mock_server(script);
    let outcome = host
        .run_promoted_session(
            scope,
            session,
            &mock_model(&server.endpoint),
            None,
            &mut NoShellApproval,
            Some(12),
            &CancellationToken::new(),
        )
        .await
        .unwrap();
    let requests = server.requests.lock().unwrap();
    assert!(
        !requests.is_empty(),
        "{} {:?}",
        outcome.stop,
        outcome.failure_detail
    );
    let names: Vec<_> = requests[0]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|t| t["function"]["name"].as_str())
        .collect();
    for name in [
        "read_file",
        "list_files",
        "search_files",
        "batch_search",
        "read_image",
        "git_query",
        "web_search",
        "web_fetch",
        "bash",
        "shell_stop",
        "read_tool_result",
        "skill__demo",
        "mcp__docs__inspect",
    ] {
        assert!(names.contains(&name), "{name} missing in {names:?}");
    }
    assert!(!names.contains(&"list_dir") && !names.contains(&"run_command"));
    for name in ["write_file", "edit_file", "mcp__docs__publish"] {
        assert_eq!(names.contains(&name), !read_only, "{name} {names:?}");
    }
    assert_eq!(
        names.contains(&"browser_session"),
        !read_only && peer_runtime::providers::browser::BrowserProvider::available()
    );
    assert!(!names.iter().any(|s| s.starts_with("memory_")
        || matches!(*s, "spawn_session" | "matter_dispatch" | "matter_submit")));
    if !read_only {
        return;
    }
    assert_eq!(
        outcome.status, "completed",
        "{} {:?}",
        outcome.stop, outcome.failure_detail
    );
    assert!(!workspace.join("probe.txt").exists());
    let plan = host
        .supervisor()
        .find_plan_by_session(scope, session)
        .unwrap();
    let report = service
        .matter_read(
            scope,
            &json!({"matterId":dispatch["matterId"],"includeReport":true}),
        )
        .unwrap();
    assert!(
        report["reportContent"]
            .as_str()
            .is_some_and(|s| s.contains("Inspected the repository.")),
        "{report}"
    );
    let worker = plan["delegationOrigin"]["workerConversationId"]
        .as_str()
        .unwrap();
    let history = host.conversations().read_execution_history(worker).unwrap();
    let results: Vec<_> = history
        .history
        .messages
        .iter()
        .flat_map(|row| row["segments"].as_array().into_iter().flatten())
        .filter(|s| s["type"] == "tool-call")
        .map(|s| &s["result"])
        .collect();
    assert_eq!(results.len(), 7, "{results:?}");
    for (i, result) in results.iter().enumerate() {
        assert!(result["evidence"].is_object(), "{result}");
        if matches!(i, 4 | 5) {
            assert_eq!(result["status"], "denied", "{result}");
            assert!(
                result.to_string().contains("read_only_shell_denied"),
                "{result}"
            );
        } else {
            assert_eq!(result["status"], "success", "{result}");
        }
        if i < 3 {
            assert!(
                result["output"]["content"]
                    .as_str()
                    .unwrap()
                    .contains(if i == 2 {
                        "project source"
                    } else {
                        "authoritative content"
                    })
            );
        }
    }
    assert!(requests.last().unwrap().to_string().contains(png));
    assert!(!format!("{results:?}").contains(png));
}

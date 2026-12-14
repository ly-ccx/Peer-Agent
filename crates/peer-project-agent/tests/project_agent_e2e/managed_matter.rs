use super::*;
use peer_project_agent::matter::{LiveDispatch, MatterService};

#[tokio::test]
async fn managed_worker_reads_bound_spec_and_edits_its_workspace() {
    let temp = tempdir().unwrap();
    let home = temp.path().canonicalize().unwrap().join(".peer-agent");
    let managed = home.join("projects/managed");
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
        conversation_id: bot["profile"]["agentConversationId"].as_str().unwrap(),
        anchors: &["input-test".into()],
        holds_lease: true,
    };
    let args = json!({
        "operationId":"managed-worker", "title":"Managed worker", "goal":"Edit the note",
        "instruction":"Read spec.md and edit the note", "doneMeans":["Note updated"],
        "specBody":"managed authoritative content", "isolation":"none"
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
    script.push(Box::new(|_| sse_text("Note updated.")));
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
    assert_eq!(outcome.status, "completed", "{:?}", outcome.failure_detail);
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

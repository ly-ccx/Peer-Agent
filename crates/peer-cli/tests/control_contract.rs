//! Agent context must be a pure projection, independent of credentials and hosts.
use peer_protocol::orchestration::{CONTROL, agent_context};
use serde_json::Value;
use std::{collections::BTreeSet, process::Command};

#[test]
fn offline_contract_and_public_roots_are_bidirectional() {
    let root = tempfile::tempdir().unwrap();
    let mut context = agent_context(peer_cli::VERSION);
    for argv in [["--json", "agent-context"], ["agent-context", "--json"]] {
        let result = Command::new(env!("CARGO_BIN_EXE_peer-native"))
            .env_clear()
            .current_dir(root.path())
            .args(argv)
            .output()
            .unwrap();
        assert!(result.status.success() && result.stderr.is_empty());
        assert_eq!(result.stdout.iter().filter(|b| **b == b'\n').count(), 1);
        assert_eq!(result.stdout.last(), Some(&b'\n'));
        assert!(!result.stdout.contains(&27));
        let wire: Value = serde_json::from_slice(&result.stdout).unwrap();
        assert_eq!(wire["data"], context);
        assert!(root.path().read_dir().unwrap().next().is_none());
    }
    assert_eq!(
        context
            .as_object_mut()
            .unwrap()
            .remove("binaryVersion")
            .unwrap(),
        peer_cli::VERSION.trim()
    );
    let golden: Value = serde_json::from_str(include_str!(
        "../../../packages/protocol/contracts/native-cli/agent-context.json"
    ))
    .unwrap();
    assert_eq!(context, golden);
    assert!(
        CONTROL
            .iter()
            .all(|d| d.availability == peer_protocol::orchestration::Availability::Available)
    );
    let roots: BTreeSet<_> = include_str!("../src/root-help.txt")
        .lines()
        .filter_map(|line| line.strip_prefix("  peer ")?.split_whitespace().next())
        .filter(|s| !s.starts_with('-') && *s != "Open")
        .chain(["help", "version"])
        .collect();
    let mut declared = BTreeSet::new();
    let mut routes = BTreeSet::new();
    for command in context["commands"].as_array().unwrap() {
        if let Some(root) = command["path"][0].as_str().filter(|s| !s.starts_with('-')) {
            declared.insert(root);
        }
        assert!(routes.insert((command["path"].to_string(), command["rpc"].to_string())));
        let mut flags = BTreeSet::new();
        for f in command["flags"].as_array().unwrap() {
            assert!(flags.insert(f["name"].as_str().unwrap()));
        }
    }
    assert_eq!(declared, roots);
    let actual: BTreeSet<_> = CONTROL.iter().map(|d| d.path.join(" ")).collect();
    let mut expected = BTreeSet::new();
    for (family, actions) in [
        (
            "matter",
            "list show create update ask answer cite-reply resolve cancel handoff spec-write",
        ),
        ("worker", "list show read start stop abandon"),
        (
            "worktree",
            "list show ps ports ref-add ref-rm handoff-resolve",
        ),
        ("worktree cleanup", "preview run"),
        ("wait", "list show create watch-pr watch-run cancel"),
        ("bus", "list-bots broadcast"),
        ("host lease", "request release status"),
        ("mail", "send inbox reply"),
    ] {
        for action in actions.split_whitespace() {
            expected.insert(format!("{family} {action}"));
        }
    }
    expected.extend(["search".to_owned(), "agent-context".to_owned()]);
    assert_eq!(actual, expected);
}

#[tokio::test]
async fn managed_cli_never_falls_back_to_owner_on_denial_or_revocation() {
    use peer_protocol::runtime_manifest::RuntimePermissionLevel;
    use peer_runtime::{
        control_mcp::{ControlBroker, ControlTool, McpScopeSpec, PeerControlMcpServer},
        harness::HarnessRole,
        manifest::ManifestCatalog,
    };
    use std::sync::Arc;
    let root = tempfile::tempdir().unwrap();
    let server = PeerControlMcpServer::mount(
        ManifestCatalog::get("codex").unwrap(),
        McpScopeSpec {
            group_principal: None,
            bot_id: "bot".into(),
            workspace_id: "workspace".into(),
            run_id: "run".into(),
            attempt_id: "attempt".into(),
            instance_id: "codex-default".into(),
            role: HarnessRole::Worker,
            matter_id: None,
            session_id: Some("conv".into()),
            spec_path: None,
            report_target_path: None,
            allowed_tools: [ControlTool::WorkspaceRead].into_iter().collect(),
            permission_tier: RuntimePermissionLevel::Readonly,
            allow_global_memory: false,
            mail: None,
        },
        Arc::new(ControlBroker::new(|_, v| v)),
    )
    .unwrap();
    let mount = server.bind_http().await.unwrap();
    for (step, args) in [
        &["search", "test", "--json"][..],
        &["bots", "--json", "--standalone"],
        &["search", "test", "--json"],
        &["mail", "inbox", "--json"],
    ]
    .into_iter()
    .enumerate()
    {
        if step == 2 {
            assert!(server.revoke_scope("run", "attempt"));
        }
        let result = tokio::process::Command::new(env!("CARGO_BIN_EXE_peer-native"))
            .env_clear()
            .current_dir(root.path())
            .env("PEER_AGENT_HOME", root.path())
            .env("PEER_CONTROL_MCP_ENDPOINT", mount.endpoint())
            .env("PEER_CONTROL_MCP_TOKEN", mount.bearer_token())
            .args(args)
            .output()
            .await
            .unwrap();
        assert_eq!(result.status.code(), Some(4), "{args:?}");
        let wire: Value = serde_json::from_slice(&result.stdout).unwrap();
        assert_eq!(wire["code"], "PERMISSION_DENIED");
        assert_eq!(result.stderr, result.stdout);
        assert!(!wire.to_string().contains(mount.bearer_token()));
        assert!(root.path().read_dir().unwrap().next().is_none());
    }
}

#[test]
fn managed_approval_hook_keeps_its_private_fail_closed_protocol() {
    let root = tempfile::tempdir().unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_peer-native"))
        .args(["core", "--claude-pre-tool-use"])
        .env_clear()
        .env("PEER_RUNTIME_CONTAINMENT_ID", "test")
        .current_dir(root.path())
        .output()
        .unwrap();
    let reply: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(reply["hookSpecificOutput"]["permissionDecision"], "deny");
    assert!(root.path().read_dir().unwrap().next().is_none());
}

#[test]
fn managed_session_cannot_answer_as_owner() {
    use std::io::Write;
    use std::process::Stdio;
    let root = tempfile::tempdir().unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_peer-native"))
        .env_clear()
        .env("PEER_RUNTIME_CONTAINMENT_ID", "managed")
        .env("PEER_AGENT_HOME", root.path())
        .current_dir(root.path())
        .args([
            "--json",
            "matter",
            "answer",
            "M",
            "--gate",
            "gate:G",
            "--expected-version",
            "1",
            "--expected-matter-version",
            "2",
            "--input",
            "-",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(br#"{"answers":[{"questionId":"q","optionId":"a"}]}"#)
        .unwrap();
    let result = child.wait_with_output().unwrap();
    let wire: Value = serde_json::from_slice(&result.stdout).unwrap();
    assert_eq!(wire["code"], "PERMISSION_DENIED", "{wire}");
    assert_eq!(result.status.code(), Some(4));
    assert!(root.path().read_dir().unwrap().next().is_none());
}

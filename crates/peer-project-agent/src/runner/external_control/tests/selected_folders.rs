use super::*;
use crate::attachments::folders;
use std::fs;

#[tokio::test]
async fn selected_folders_external_direct_uses_the_same_permission_and_tool_port() {
    let home = tempfile::tempdir().unwrap();
    let repo = tempfile::tempdir().unwrap();
    let other = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    let pick = outside.path().join("actorcore_motions");
    fs::create_dir_all(pick.join("run")).unwrap();
    fs::write(pick.join("run/slice.txt"), "requested slice").unwrap();
    fs::write(pick.join("unrelated.txt"), "unrelated contents").unwrap();
    crate::test_model::seed_injected_model(home.path());
    let host = crate::NativeProjectHost::new(home.path(), "test", None).unwrap();
    let (ws, profile) = host.bind_workspace(repo.path(), Some("Work")).unwrap();
    let (other_ws, _) = host.bind_workspace(other.path(), Some("Other")).unwrap();
    let ws = ws.workspace_id;
    host.ensure_lease(&ws).unwrap();
    let epoch = host.coordination().lease_epoch(&ws).unwrap();
    let main = host.logical_main(&profile).unwrap();
    let root = repo.path().canonicalize().unwrap();
    let record = folders::select(home.path(), &ws, &pick, "folder-01").unwrap();
    assert!(folders::resolve(home.path(), &other_ws.workspace_id, &record).is_err());
    assert!(folders::select(home.path(), &ws, home.path(), "protected").is_err());
    let mut forged = record.clone();
    forged["localPath"] = json!(other.path());
    assert!(folders::resolve(home.path(), &ws, &forged).is_err());
    let selection = folders::resolve(home.path(), &ws, &record).unwrap();
    let prefix = selection.label();
    let provider = ExternalControlProvider {
        logical: None,
        workspace_id: ws.clone(),
        conversation_id: main.clone(),
        root: root.clone(),
        role: HarnessRole::Direct,
        matter_id: None,
        run_id: "selected-folder".into(),
        spec_binding: None,
        delivery_authority: Default::default(),
        is_global: false,
        steward: None,
        matter_host: None,
        task_commit: None,
        verified_read_roots: vec![],
    };
    let prompts = std::sync::Arc::new(Mutex::new(Vec::new()));
    let mut approval = Review {
        decision: LocalPermissionDecision::Approve,
        prompts: prompts.clone(),
    };
    let lease = || host.holds_lease(&ws);
    let cancel = CancellationToken::new();
    let ctx = crate::runner::logical::LogicalTurn::fixture(&host, &ws, "selected-read");
    let runtime = NativeConversationRuntime::new(
        home.path(),
        crate::verifier::delegated_access(home.path(), &ws).unwrap(),
    )
    .with_foreground_session(Some(ctx.session.clone()))
    .with_selected_folders(vec![selection]);
    let allowlist = [WORKSPACE, WORKSPACE_LIST, WORKSPACE_SEARCH].map(str::to_owned);
    let mut turn = runtime
        .begin_direct_turn_with_providers(
            DirectTurnOptions {
                workspace_id: &ws,
                workspace: &root,
                conversation_id: &main,
                turn_id: "selected-read",
                host_epoch: &epoch,
                holds_lease: &lease,
                allowlist: &allowlist,
            },
            &mut approval,
            None,
            &cancel,
            vec![Box::new(provider)],
        )
        .await
        .unwrap();
    for (name, args, want) in [
        ("list", json!({"path":prefix}), "run"),
        (
            "read",
            json!({"path":format!("{prefix}/run/slice.txt")}),
            "requested slice",
        ),
        (
            "search",
            json!({"path":prefix,"query":"requested"}),
            "slice.txt",
        ),
    ] {
        let step = turn
            .execute_with_id(
                format!("folder-{name}"),
                ModelToolCall {
                    name: format!("peer_control_workspace_{name}"),
                    arguments: args,
                    native_chat: None,
                },
            )
            .await
            .unwrap();
        assert_eq!(step.result["status"], "success", "{name} {:?}", step.result);
        let result = step.result["output"].to_string();
        assert!(result.contains(want), "{name} {result}");
        assert!(!result.contains("unrelated contents") && !result.contains(pick.to_str().unwrap()));
    }
    // A different origin on the same executor cannot reuse the old label.
    turn.restrict_remote();
    let remote = turn
        .execute_with_id(
            "after-restriction".into(),
            ModelToolCall {
                name: "peer_control_workspace_read".into(),
                arguments: json!({"path":format!("{prefix}/run/slice.txt")}),
                native_chat: None,
            },
        )
        .await;
    if let Ok(step) = remote {
        assert_ne!(step.result["status"], "success");
        assert!(!step.result.to_string().contains("requested slice"));
    }
    turn.finish().await.unwrap();
    ctx.close_fixture();
}

//! A lead can reconcile its own retained task from both the user and wake
//! entry points. No task number in user text, no approval granted by the UI.
use super::*;
use peer_store::matter::v10 as db;

fn register_run(f: &R44Fixture) {
    let ws = &f.workspace_id;
    let owner = f.host.host_id();
    let mut kernel = db::MatterKernelV10::open_live(&f.data_home).unwrap();
    let bot = f.host.profiles().read(ws).unwrap().registration_id.unwrap();
    let logical = kernel.register_bot(ws, &bot).unwrap();
    let now = chrono::Utc::now().timestamp_millis();
    let previous = kernel.workspace_writer_state(ws).unwrap().unwrap();
    let state = kernel
        .acquire_or_renew_workspace_lease(ws, owner, Some(previous.generation), now, 60_000)
        .unwrap();
    let fence = db::Fence {
        workspace: ws,
        owner,
        generation: state.generation,
        now,
    };
    kernel.initialize_run(
        db::Operation {fence, key: "launch"},
        &logical,
        db::Run {matter:"m-review",run:"r-review",epoch:0,version:1},
        "session-review",
        &json!({"deliveryContract":"code_patch","executionMode":"write","isolation":"worktree"}),
        60_000,
    ).unwrap();
    db::MaintenanceWriter::open_live(&f.data_home)
        .unwrap()
        .update_run_resource("r-review", 0, "live", "review", &bound_plan(f))
        .unwrap();
}

fn bound_plan(f: &R44Fixture) -> Value {
    let mut plan = f.plan_for_68();
    plan["deliveryBinding"]["repoCommonDir"] = json!(f.main_repo.join(".git"));
    plan
}

#[tokio::test]
async fn lead_user_and_wake_share_verified_task_reads_without_granting_writes() {
    let f = R44Fixture::new();
    let ws = &f.workspace_id;
    let access = f.set_bot_access(LocalAccessLevel::FullLocal);
    let profile = f.host.profiles().read(ws).unwrap();
    let mut input: crate::ProjectInput = serde_json::from_value(json!({
        "inputId":"a","workspaceId":ws,"surface":"desktop","text":"可以","createdAt":"2026-12-29T00:00:00Z"
    })).unwrap();
    let roots =
        async |kind, inputs: &[crate::ProjectInput], lease, profile: &crate::BotProfile, level| {
            f.host
                .runner()
                .lead_read_roots(
                    &crate::RunTurnOptions {
                        workspace_id: ws,
                        workspace_path: &f.main_repo,
                        conversation_id: &f.bot_parent,
                        kind,
                        user_inputs: inputs,
                        wake_events: &[],
                        worker_model_selection: Value::Null,
                        holds_lease: lease,
                        manual_trial: false,
                    },
                    Some(profile),
                    None,
                    None,
                    level,
                )
                .await
        };
    let full = LocalAccessLevel::FullLocal;
    assert!(roots("wake", &[], true, &profile, full).await.is_empty());
    register_run(&f);
    let read_roots = roots("user", std::slice::from_ref(&input), true, &profile, full).await;
    assert_eq!(read_roots, vec![f.managed_wt.clone()]);
    assert_eq!(roots("wake", &[], true, &profile, full).await, read_roots);
    // The v10 logical input for a settled Worker is replayed as kind=user.
    input.surface = "autonomous_wake".to_owned();
    input.text.clear();
    assert_eq!(
        roots("user", std::slice::from_ref(&input), true, &profile, full).await,
        read_roots
    );
    for tier in [
        LocalAccessLevel::AskBeforeLocal,
        LocalAccessLevel::SessionLocal,
        LocalAccessLevel::RestrictedLocal,
    ] {
        assert!(roots("user", &[], true, &profile, tier).await.is_empty());
    }
    assert!(roots("wake", &[], false, &profile, full).await.is_empty());
    assert!(roots("group", &[], true, &profile, full).await.is_empty());
    input.surface = "remote".to_owned();
    assert!(
        roots("user", &[input], true, &profile, full)
            .await
            .is_empty()
    );
    let mut managed = profile.clone();
    managed.managed = true;
    assert!(roots("user", &[], true, &managed, full).await.is_empty());
    let mut other = profile.clone();
    other.registration_id = Some("other-bot".to_owned());
    assert!(roots("wake", &[], true, &other, full).await.is_empty());
    let mut unregistered = profile.clone();
    unregistered.registration_id = None;
    assert!(
        roots("user", &[], true, &unregistered, full)
            .await
            .is_empty()
    );
    let resolve = |home: &Path, scope: &str, workspace: &Path| {
        crate::worktree::resolve_lead_worktrees(
            home,
            scope,
            profile.registration_id.as_deref().unwrap(),
            workspace,
        )
    };
    assert!(resolve(&f.data_home, "foreign-bot", &f.main_repo).is_empty());
    assert!(resolve(&f.data_home, ws, &f.sibling_wt).is_empty());
    assert_eq!(
        resolve(&f.data_home, ws, f.main_repo.parent().unwrap()),
        read_roots
    );

    let epoch = f.lease_epoch();
    let cancel = CancellationToken::new();
    let mut deny = DenyEscalate;
    let allowlist = [
        "local.file.read",
        "local.git.query",
        "local.file.edit",
        "local.peer_control.git_query",
        "local.peer_control.workspace_read",
    ]
    .map(str::to_owned);
    let mut provider = f.external_control_provider(read_roots.clone(), "r-review");
    provider.role = HarnessRole::Direct;
    provider.matter_id = None;
    provider.conversation_id = f.bot_parent.clone();
    let foreground = crate::runner::logical::LogicalTurn::fixture_for(
        &f.host,
        ws,
        "review",
        Some(RuntimeKind::Acp),
    );
    let runtime = NativeConversationRuntime::new(&f.data_home, access)
        .with_foreground_session(Some(foreground.session_handle()))
        .with_direct_read_roots(read_roots);
    let mut tools = runtime
        .begin_direct_turn_with_providers(
            DirectTurnOptions {
                workspace_id: ws,
                workspace: &f.main_repo,
                conversation_id: &f.bot_parent,
                turn_id: "review",
                host_epoch: &epoch,
                holds_lease: &|| true,
                allowlist: &allowlist,
            },
            &mut deny,
            None,
            &cancel,
            vec![Box::new(provider)],
        )
        .await
        .unwrap();
    let file = f.managed_wt.join("untracked_68_patch.txt");
    fs::write(f.managed_wt.join("staged.txt"), "staged").unwrap();
    git_cmd(&f.managed_wt, &["add", "staged.txt"]);
    fs::write(
        f.managed_wt.join("crates/demo/src/patch_lookup.rs"),
        "fn changed() {}",
    )
    .unwrap();
    for (alias, args) in [
        ("read_file", json!({"path":file})),
        ("peer_control_workspace_read", json!({"path":file})),
        (
            "git_query",
            json!({"path":f.managed_wt,"operation":"status"}),
        ),
        (
            "peer_control_git_query",
            json!({"path":f.managed_wt,"operation":"diff","stat_only":true}),
        ),
    ] {
        let result = tools
            .execute_with_id(format!("review-{alias}"), call_tool(alias, args))
            .await
            .unwrap_or_else(|err| panic!("{alias}: {err:?}"));
        assert_eq!(
            result.result["status"], "success",
            "{alias}: {:?}",
            result.result
        );
        assert!(!result.evidence_ref.is_empty());
        if alias == "peer_control_git_query" {
            let out = &result.result["output"];
            assert!(out["baseRev"].is_null() && out["targetRev"].is_null());
            assert_eq!(out["statOnly"], true);
            let stat = out["content"].as_str().unwrap();
            assert!(
                stat.contains("patch_lookup.rs")
                    && !stat.contains("staged.txt")
                    && !stat.contains("untracked_68_patch.txt"),
                "{stat}"
            );
        }
        if alias.contains("read") {
            assert!(
                result
                    .result
                    .to_string()
                    .contains("MANAGED_68_UNTRACKED_OK")
            );
        }
    }
    let attempt = tools
        .execute_with_id(
            "outside-edit".into(),
            call_tool(
                "edit_file",
                json!({
                    "path":file, "old_string":"MANAGED_68_UNTRACKED_OK", "new_string":"changed",
                }),
            ),
        )
        .await
        .unwrap();
    assert_ne!(attempt.result["status"], "success", "{:?}", attempt.result);
    assert_eq!(
        fs::read_to_string(&file).unwrap(),
        "MANAGED_68_UNTRACKED_OK\n"
    );
    drop(tools);

    let pointer = f.managed_wt.join(".git");
    let original = fs::read(&pointer).unwrap();
    fs::copy(f.sibling_wt.join(".git"), &pointer).unwrap();
    assert!(resolve(&f.data_home, ws, &f.main_repo).is_empty());
    fs::write(&pointer, original).unwrap();
    assert_eq!(
        resolve(&f.data_home, ws, &f.main_repo),
        [f.managed_wt.clone()]
    );
    let mut maintenance = db::MaintenanceWriter::open_live(&f.data_home).unwrap();
    let mut stale = bound_plan(&f);
    stale["deliveryBinding"]["repoCommonDir"] = json!(f.sibling_wt.join(".git"));
    maintenance
        .update_run_resource("r-review", 1, "live", "stale", &stale)
        .unwrap();
    assert!(resolve(&f.data_home, ws, &f.main_repo).is_empty());
    maintenance
        .update_run_resource("r-review", 2, "cleaned", "removed", &bound_plan(&f))
        .unwrap();
    assert!(resolve(&f.data_home, ws, &f.main_repo).is_empty());
}

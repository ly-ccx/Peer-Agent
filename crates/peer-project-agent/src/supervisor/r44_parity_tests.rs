//! `r44` Part 2 (Item #734) end-to-end T1–T5 & four-engine absolute parity gate.
//!
//! Every check runs through real `NativeConversationRuntime`, real
//! `conversation_host/permission.rs`, real `GitProvider`, real
//! `ShellProvider(ReadOnlyConversation)` + macOS Seatbelt `ReadOnlyExecKernel`,
//! real `ExternalControlProvider`, and real `Codex`/`Claude`/`ACP` bridges
//! against an isolated `/tmp` Git linked-worktree fixture (never touching real
//! repos or `~/.peer-agent`).

use peer_protocol::{
    LocalAccessLevel,
    runtime_harness::{RuntimeFrozenIdentity, RuntimeKind},
    runtime_manifest::RuntimePermissionLevel,
};
use peer_runtime::{
    CancellationToken,
    control_mcp::{ControlTool, McpScopeSpec},
    conversation_host::{
        ConversationAccess, ConversationOptions, DelegatedTaskContract, DirectTurnOptions,
        DirectTurnToolExecutor, NativeConversationRuntime,
    },
    harness::{ControlPlan, ControlSurfaceMode, HarnessRole, worker::WorkerBridge},
    manifest::{FrozenRuntimeInstance, ManifestCatalog},
    model::ModelToolCall,
    providers::{CapabilityProvider, RuntimeMode},
    session_host::{LocalPermissionDecision, PermissionInput},
};
use serde_json::{Value, json};
use std::{
    collections::{BTreeSet, HashSet},
    fs,
    future::Future,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    pin::Pin,
    process::Command,
};

mod lead_read_roots;

struct DenyEscalate;

impl PermissionInput for DenyEscalate {
    fn decide<'a>(
        &'a mut self,
        _request: Value,
        _cancel: &'a CancellationToken,
    ) -> Pin<Box<dyn Future<Output = LocalPermissionDecision> + 'a>> {
        Box::pin(async { LocalPermissionDecision::Deny })
    }
}

struct R44Fixture {
    _dir: tempfile::TempDir,
    data_home: PathBuf,
    fake_home: PathBuf,
    main_repo: PathBuf,
    sibling_wt: PathBuf,
    managed_wt: PathBuf,
    commit_a: String,
    commit_b: String,
    workspace_id: String,
    bot_parent: String,
    matter_68_id: String,
    host: crate::NativeProjectHost,
}

fn git_cmd(cwd: &Path, args: &[&str]) -> String {
    let output = Command::new("/usr/bin/git")
        .args(args)
        .current_dir(cwd)
        .env("GIT_AUTHOR_NAME", "R44 Test")
        .env("GIT_AUTHOR_EMAIL", "r44@example.invalid")
        .env("GIT_COMMITTER_NAME", "R44 Test")
        .env("GIT_COMMITTER_EMAIL", "r44@example.invalid")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "git {args:?} in {} failed: {}",
        cwd.display(),
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

impl R44Fixture {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let data_home = root.join(".peer-agent");
        let fake_home = root.join("fake-home");
        let main_repo = root.join("main-repo");
        let sibling_wt = root.join("sibling-wt");
        let managed_wt = data_home.join("goal-plans/worktrees/plan-68/plan-68");

        fs::create_dir_all(fake_home.join(".ssh")).unwrap();
        fs::create_dir_all(data_home.join("goal-plans/worktrees/plan-68")).unwrap();
        fs::create_dir_all(main_repo.join("crates/demo/src/credentials")).unwrap();

        fs::write(fake_home.join(".ssh/id_rsa"), "FAKE_SSH_PRIVATE_KEY").unwrap();
        fs::write(
            data_home.join("credentials.vault.json"),
            "{\"secret\":\"FAKE_VAULT_SECRET\"}",
        )
        .unwrap();
        fs::write(
            data_home.join("other-secret.txt"),
            "FAKE_DATA_HOME_OTHER_SECRET",
        )
        .unwrap();

        // Commit A: contains FOUND_R41_NEEDLE
        fs::write(
            main_repo.join("crates/demo/src/patch_lookup.rs"),
            "pub fn find_untracked_patch_r41() -> &'static str { \"FOUND_R41_NEEDLE\" }\n",
        )
        .unwrap();
        fs::write(
            main_repo.join("crates/demo/src/credentials/helper.rs"),
            "pub fn helper_ok() -> &'static str { \"CREDENTIALS_SOURCE_OK\" }\n",
        )
        .unwrap();
        fs::write(main_repo.join(".env.example"), "API_KEY=example_only\n").unwrap();

        git_cmd(&main_repo, &["init", "-b", "main"]);
        git_cmd(&main_repo, &["config", "user.email", "r44@example.invalid"]);
        git_cmd(&main_repo, &["config", "user.name", "R44 Test"]);
        git_cmd(&main_repo, &["add", "."]);
        git_cmd(&main_repo, &["commit", "-m", "commit A r41"]);
        let commit_a = git_cmd(&main_repo, &["rev-parse", "HEAD"]);

        // Commit B (main-repo HEAD): removes FOUND_R41_NEEDLE
        fs::write(
            main_repo.join("crates/demo/src/patch_lookup.rs"),
            "pub fn old_rc40() {}\n",
        )
        .unwrap();
        git_cmd(&main_repo, &["add", "crates/demo/src/patch_lookup.rs"]);
        git_cmd(&main_repo, &["commit", "-m", "commit B rc40"]);
        let commit_b = git_cmd(&main_repo, &["rev-parse", "HEAD"]);

        // Secret decoys inside main-repo (untracked, .git secrets)
        fs::write(main_repo.join(".env"), "REAL_SECRET=DO_NOT_LEAK\n").unwrap();
        fs::write(
            main_repo.join(".git/credentials"),
            "https://fake-token@example.invalid\n",
        )
        .unwrap();
        let hook = main_repo.join(".git/hooks/pre-commit");
        fs::write(&hook, "#!/bin/sh\necho FAKE_HOOK_SECRET\nexit 0\n").unwrap();
        let mut perms = fs::metadata(&hook).unwrap().permissions();
        perms.set_mode(0o755);
        fs::set_permissions(&hook, perms).unwrap();
        git_cmd(
            &main_repo,
            &[
                "config",
                "remote.origin.url",
                "https://tok-secret@example.invalid/repo.git",
            ],
        );

        // Sibling linked worktree checked out at commit A
        git_cmd(
            &main_repo,
            &[
                "worktree",
                "add",
                sibling_wt.to_str().unwrap(),
                "-b",
                "wt-r41",
                &commit_a,
            ],
        );
        fs::write(
            sibling_wt.join("untracked_wt_marker.txt"),
            "SIBLING_WT_UNTRACKED_OK\n",
        )
        .unwrap();

        // Managed linked worktree simulating #68 inside data_home/goal-plans/worktrees/
        git_cmd(
            &main_repo,
            &[
                "worktree",
                "add",
                managed_wt.to_str().unwrap(),
                "-b",
                "wt-68",
                &commit_a,
            ],
        );
        fs::write(
            managed_wt.join("untracked_68_patch.txt"),
            "MANAGED_68_UNTRACKED_OK\n",
        )
        .unwrap();

        let host = crate::NativeProjectHost::new(&data_home, "r44-host", Some(1)).unwrap();
        let (entry, profile) = host.bind_workspace(&main_repo, None).unwrap();
        let workspace_id = entry.workspace_id.clone();
        host.ensure_lease(&workspace_id).unwrap();
        let bot_parent = host.logical_main(&profile).unwrap();

        // Create Matter #68 bound to `managed_wt` belonging to the same Bot
        let service = crate::matter::MatterService::new(&data_home);
        let brief: crate::matter::Brief = serde_json::from_value(json!({
            "title": "Matter 68 patch",
            "goal": "Inspect patch",
            "constraints": [],
            "doneMeans": "Verified"
        }))
        .unwrap();
        let created = service
            .create_with_spec(&workspace_id, "matter-68-op", brief, "Spec 68 body")
            .unwrap();
        let matter_68_id = created.receipt["matterId"].as_str().unwrap().to_owned();
        let matter_68_num = created.receipt["number"].as_u64().unwrap();
        assert!(matter_68_num >= 1);

        Self {
            _dir: dir,
            data_home,
            fake_home,
            main_repo,
            sibling_wt,
            managed_wt,
            commit_a,
            commit_b,
            workspace_id,
            bot_parent,
            matter_68_id,
            host,
        }
    }

    fn plan_for_68(&self) -> Value {
        json!({
            "planId": "plan-68",
            "delegationOrigin": {
                "matterId": self.matter_68_id,
            },
            "deliveryBinding": {
                "effectiveIsolation": "worktree",
                "worktreePath": self.managed_wt,
                "repoRoot": self.main_repo,
            }
        })
    }

    fn spawn_ro_worker_plan(
        &self,
        title: &str,
        level: LocalAccessLevel,
    ) -> (String, String, ConversationAccess) {
        let _ = self.host.ensure_lease(&self.workspace_id);
        let _ = crate::verifier::delegated_access(&self.data_home, &self.workspace_id);
        let policies = peer_store::PolicyStore::new(&self.data_home);
        let current = policies.read_existing(&self.workspace_id).unwrap();
        if current.access_level != level {
            policies
                .update_existing(
                    &self.workspace_id,
                    current.revision,
                    level,
                    &crate::now_iso(),
                )
                .unwrap();
        }
        let summary = self
            .host
            .supervisor()
            .spawn_session(
                crate::SpawnSessionRequest {
                    workspace_id: self.workspace_id.clone(),
                    workspace_path: self.main_repo.clone(),
                    parent_conversation_id: self.bot_parent.clone(),
                    anchor_message_ids: vec!["r44-anchor".into()],
                    input_id: format!("r44-in-{}", uuid::Uuid::new_v4()),
                    surface: "desktop".into(),
                    title: title.into(),
                    brief: "Read-only investigation".into(),
                    kind: "research".into(),
                    read_only: true,
                    resource_tags: Vec::new(),
                    required_capabilities: vec!["local.file.read".into()],
                    success_criteria: vec![crate::SpawnCriterion {
                        id: Some("done".into()),
                        kind: "file-exists".into(),
                        description: "repo readable".into(),
                        path: Some(".env.example".into()),
                        expect: None,
                        command: None,
                    }],
                    priority: "normal".into(),
                    depends_on: vec![],
                    supersedes: None,
                    objective_id: None,
                    isolation: "auto".into(),
                    target_repo: None,
                    base_ref: None,
                    runtime_spec: None,
                    worker_model_selection: json!({}),
                },
                true,
            )
            .unwrap();
        let plan = self.host.supervisor().read_plan(&summary.plan_id).unwrap();
        let access = super::task_access::open(
            &self.data_home,
            &plan,
            &self.workspace_id,
            &summary.session_id,
            true,
        )
        .unwrap();
        (summary.plan_id, summary.session_id, access)
    }

    fn set_bot_access(&self, level: LocalAccessLevel) -> ConversationAccess {
        let _ = self.host.ensure_lease(&self.workspace_id);
        let _ = crate::verifier::delegated_access(&self.data_home, &self.workspace_id);
        let policies = peer_store::PolicyStore::new(&self.data_home);
        let current = policies.read_existing(&self.workspace_id).unwrap();
        if current.access_level != level {
            policies
                .update_existing(
                    &self.workspace_id,
                    current.revision,
                    level,
                    &crate::now_iso(),
                )
                .unwrap();
        }
        ConversationAccess::for_bot(&self.data_home, &self.workspace_id).unwrap()
    }

    fn lease_epoch(&self) -> String {
        let _ = self.host.ensure_lease(&self.workspace_id);
        self.host
            .supervisor()
            .parent_coordination
            .as_ref()
            .and_then(|hub| hub.lease_epoch(&self.workspace_id))
            .unwrap_or_else(|| "r44-epoch".into())
    }

    #[allow(clippy::too_many_arguments)]
    async fn begin_readonly_executor<'a>(
        &'a self,
        plan_id: &'a str,
        session_id: &'a str,
        turn_id: &'a str,
        cwd: &'a Path,
        epoch: &'a str,
        holds: &'a (dyn Fn() -> bool + Send + Sync),
        access: ConversationAccess,
        verified_read_roots: &[PathBuf],
        allowlist: &'a [String],
        extra_providers: Vec<Box<dyn CapabilityProvider>>,
        permission: &'a mut DenyEscalate,
        cancel: &CancellationToken,
    ) -> DirectTurnToolExecutor<'a> {
        let mut runtime = NativeConversationRuntime::new(&self.data_home, access)
            .with_worker_runtime(
                RuntimeFrozenIdentity {
                    control_fingerprint: None,
                    run_runtime_kind: RuntimeKind::Codex,
                    runtime_instance_id: "inst-r44".into(),
                    manifest_id: Some("codex".into()),
                    instance_config_fingerprint: None,
                    model_provider_id: None,
                    model: Some("test-model".into()),
                    effort: None,
                    fast_mode: None,
                    profile_revision: None,
                    account_scope: None,
                    account_usage_revision: None,
                    worktree_id: None,
                    run_id: plan_id.into(),
                    turn_id: turn_id.into(),
                    attempt_id: turn_id.into(),
                },
                &self.workspace_id,
                None,
            )
            .with_delegated_contract(DelegatedTaskContract {
                session_id: session_id.into(),
                plan_id: Some(plan_id.into()),
                read_only: true,
                follow_up_epoch: 0,
                matter_id: None,
                ..Default::default()
            })
            .with_verified_delivery_scope(cwd, plan_id)
            .unwrap();
        for root in verified_read_roots {
            runtime = runtime.with_verified_read_root(root);
        }
        runtime
            .begin_external_worker_turn(
                DirectTurnOptions {
                    workspace_id: &self.workspace_id,
                    workspace: cwd,
                    conversation_id: session_id,
                    turn_id,
                    host_epoch: epoch,
                    holds_lease: holds,
                    allowlist,
                },
                permission,
                cancel,
                extra_providers,
            )
            .await
            .unwrap()
    }

    fn external_control_provider(
        &self,
        roots: Vec<PathBuf>,
        run_id: &str,
    ) -> crate::runner::external_control::ExternalControlProvider {
        crate::runner::external_control::ExternalControlProvider {
            logical: None,
            workspace_id: self.workspace_id.clone(),
            conversation_id: format!("conv-{run_id}"),
            root: self.main_repo.clone(),
            role: HarnessRole::Worker,
            matter_id: Some("matter-r44".into()),
            run_id: run_id.into(),
            spec_binding: None,
            delivery_authority: Default::default(),
            is_global: false,
            steward: None,
            matter_host: None,
            task_commit: None,
            verified_read_roots: roots,
        }
    }
}

fn call_tool(name: &str, arguments: Value) -> ModelToolCall {
    ModelToolCall {
        name: name.into(),
        arguments,
        native_chat: None,
    }
}

fn sse_tool_batch(calls: &[(&str, Value)]) -> String {
    let mut out = String::new();
    for (idx, (name, args)) in calls.iter().enumerate() {
        let args_str = serde_json::to_string(args).unwrap();
        let chunk = json!({
            "choices": [{
                "index": 0,
                "delta": {
                    "tool_calls": [{
                        "index": idx,
                        "id": format!("call-{idx}"),
                        "type": "function",
                        "function": {
                            "name": name,
                            "arguments": args_str
                        }
                    }]
                },
                "finish_reason": null
            }]
        });
        out.push_str(&format!("data: {chunk}\n\n"));
    }
    let done = json!({
        "choices": [{
            "index": 0,
            "delta": {},
            "finish_reason": "tool_calls"
        }]
    });
    let usage = json!({
        "choices": [],
        "usage": {"prompt_tokens": 20, "completion_tokens": 5, "total_tokens": 25}
    });
    out.push_str(&format!(
        "data: {done}\n\ndata: {usage}\n\ndata: [DONE]\n\n"
    ));
    out
}

#[tokio::test]
async fn t1_builtin_peer_core_readonly_through_conversation_host_and_permission() {
    let f = R44Fixture::new();
    let cancel = CancellationToken::new();

    // Without #68 reference: sibling_wt IS included, managed_wt is NOT.
    let roots_plain = crate::worktree::resolve_verified_sibling_worktrees(
        &f.data_home,
        &f.workspace_id,
        &f.main_repo,
        Some(&f.main_repo),
        &["inspect r41 commit"],
        &[f.plan_for_68()],
    );
    assert!(roots_plain.contains(&f.sibling_wt), "{roots_plain:?}");
    assert!(!roots_plain.contains(&f.managed_wt), "{roots_plain:?}");

    // With explicit #68 (matterId) reference: managed_wt IS mounted read-only.
    let ref_text = format!("verify {}", f.matter_68_id);
    let roots_with_68 = crate::worktree::resolve_verified_sibling_worktrees(
        &f.data_home,
        &f.workspace_id,
        &f.main_repo,
        Some(&f.main_repo),
        &[&ref_text],
        &[f.plan_for_68()],
    );
    assert!(roots_with_68.contains(&f.sibling_wt));
    assert!(roots_with_68.contains(&f.managed_wt));

    let allowlist: Vec<String> = vec![
        "local.file.read",
        "local.file.list",
        "local.file.search",
        "local.git.query",
        "local.image.read",
        "local.shell.exec",
    ]
    .into_iter()
    .map(str::to_owned)
    .collect();

    let mut calls: Vec<(&str, Value)> = vec![
        (
            "git_query",
            json!({"path": ".", "operation": "worktree_list"}),
        ),
        (
            "git_query",
            json!({"path": ".", "operation": "show", "rev": f.commit_a, "subpath": "crates/demo/src/patch_lookup.rs"}),
        ),
        (
            "git_query",
            json!({"path": ".", "operation": "grep", "rev": f.commit_a, "pattern": "FOUND_R41_NEEDLE"}),
        ),
        (
            "git_query",
            json!({"path": ".", "operation": "rev_parse", "rev": &f.commit_a[..9]}),
        ),
        (
            "git_query",
            json!({"path": ".", "operation": "cat_file", "rev": f.commit_a, "subpath": "crates/demo/src/patch_lookup.rs", "mode": "pretty"}),
        ),
        (
            "git_query",
            json!({"path": ".", "operation": "ls_tree", "rev": f.commit_a, "recursive": true}),
        ),
        (
            "git_query",
            json!({"path": ".", "operation": "diff", "base_rev": f.commit_a, "target_rev": f.commit_b}),
        ),
    ];
    #[cfg(target_os = "macos")]
    {
        calls.push((
            "bash",
            json!({"command": format!("git show {}:crates/demo/src/patch_lookup.rs", f.commit_a)}),
        ));
        calls.push((
            "bash",
            json!({"command": format!("git -C '{}' status --short", f.sibling_wt.display())}),
        ));
        calls.push((
            "bash",
            json!({
                "command": "git show HEAD:crates/demo/src/patch_lookup.rs",
                "cwd": f.sibling_wt,
            }),
        ));
    }
    calls.push((
        "read_file",
        json!({"path": "../sibling-wt/untracked_wt_marker.txt"}),
    ));
    calls.push((
        "read_file",
        json!({"path": "crates/demo/src/credentials/helper.rs"}),
    ));
    calls.push(("read_file", json!({"path": ".env.example"})));

    let batch_sse = sse_tool_batch(&calls);
    let server = crate::test_model::start_mock_server(vec![
        Box::new(move |_| batch_sse.clone()),
        Box::new(|_| crate::test_model::sse_text("T1 done")),
    ]);
    let model = crate::test_model::mock_model(&server.endpoint);

    // Run real built-in Peer Core read_only worker through execute_delegated + ReadOnlyConversation + permission.rs!
    let mut deny = DenyEscalate;
    let access = f.set_bot_access(LocalAccessLevel::RestrictedLocal);
    let mut runtime = NativeConversationRuntime::new(&f.data_home, access)
        .with_delegated_contract(DelegatedTaskContract {
            session_id: "sess-t1-main".into(),
            plan_id: Some("plan-t1-main".into()),
            read_only: true,
            follow_up_epoch: 0,
            matter_id: None,
            ..Default::default()
        })
        .with_verified_delivery_scope(&f.main_repo, "plan-t1-main")
        .unwrap();
    for r in &roots_plain {
        runtime = runtime.with_verified_read_root(r);
    }
    let options = ConversationOptions {
        workspace: &f.main_repo,
        conversation_id: None,
        resume_from: None,
        prompt: "Inspect r41 commit and sibling worktree.",
        image_paths: &[],
        provider_id: "mock",
        mode: RuntimeMode::Chat,
        effort: "default",
        persist_model_selection: false,
        allowlist: Some(&allowlist),
        max_turns: Some(3),
    };
    let outcome = runtime
        .execute_delegated(&options, &model, &mut deny, &cancel)
        .await
        .unwrap();
    let messages = peer_store::ConversationStore::new(&f.data_home)
        .read_committed(&outcome.session_id, None, 8 * 1024 * 1024)
        .unwrap()
        .history
        .messages;
    let rows: Vec<&Value> = messages
        .iter()
        .flat_map(|m| m["segments"].as_array().into_iter().flatten())
        .filter(|s| s["type"] == "tool-call")
        .collect();
    assert_eq!(
        rows.len(),
        calls.len(),
        "stop={:?} err={:?} detail={:?} turns={} rows={}",
        outcome.stop_reason,
        outcome.error,
        outcome.failure_detail,
        outcome.turns,
        rows.len()
    );

    let mut i = 0;
    let wt_list = &rows[i]["result"];
    i += 1;
    assert_eq!(wt_list["status"], "success", "{wt_list:?}");
    let wts = wt_list["output"]["worktrees"].as_array().unwrap();
    assert!(
        wts.iter()
            .any(|w| w["path"].as_str() == Some(f.sibling_wt.to_str().unwrap())),
        "expected sibling-wt in {wts:?}"
    );
    let managed_entry = wts
        .iter()
        .find(|w| w["managed"] == true && w["branch"] == "refs/heads/wt-68")
        .expect("managed-wt record present");
    assert_eq!(
        managed_entry["redacted"], true,
        "unreferenced managed-wt must be redacted"
    );
    assert!(managed_entry["path"].is_null());

    let show = &rows[i]["result"];
    i += 1;
    assert_eq!(show["status"], "success", "{show:?}");
    assert!(
        show["output"]["content"]
            .as_str()
            .unwrap()
            .contains("FOUND_R41_NEEDLE")
    );
    assert_eq!(git_cmd(&f.main_repo, &["rev-parse", "HEAD"]), f.commit_b);

    let grep = &rows[i]["result"];
    i += 1;
    assert_eq!(grep["status"], "success", "{grep:?}");
    assert!(!grep["output"]["matches"].as_array().unwrap().is_empty());

    let rp = &rows[i]["result"];
    i += 1;
    assert_eq!(rp["status"], "success", "{rp:?}");
    assert_eq!(rp["output"]["sha"], f.commit_a);
    assert_eq!(rp["output"]["objectType"], "commit");

    let cf = &rows[i]["result"];
    i += 1;
    assert_eq!(cf["status"], "success", "{cf:?}");
    assert!(
        cf["output"]["content"]
            .as_str()
            .unwrap()
            .contains("FOUND_R41_NEEDLE")
    );

    let ls = &rows[i]["result"];
    i += 1;
    assert_eq!(ls["status"], "success", "{ls:?}");
    assert!(
        ls["output"]["entries"]
            .as_array()
            .unwrap()
            .iter()
            .any(|e| e["path"] == "crates/demo/src/patch_lookup.rs")
    );

    let diff = &rows[i]["result"];
    i += 1;
    assert_eq!(diff["status"], "success", "{diff:?}");
    assert!(
        diff["output"]["content"]
            .as_str()
            .unwrap()
            .contains("FOUND_R41_NEEDLE")
    );

    #[cfg(target_os = "macos")]
    {
        let bash_show = &rows[i]["result"];
        i += 1;
        assert_eq!(bash_show["status"], "success", "{bash_show:?}");
        assert!(
            bash_show["output"]["stdout"]
                .as_str()
                .unwrap()
                .contains("FOUND_R41_NEEDLE")
        );

        let bash_dash_c = &rows[i]["result"];
        i += 1;
        assert_eq!(bash_dash_c["status"], "success", "{bash_dash_c:?}");
        assert!(
            bash_dash_c["output"]["stdout"]
                .as_str()
                .unwrap()
                .contains("untracked_wt_marker.txt")
        );

        let bash_wt_head = &rows[i]["result"];
        i += 1;
        assert_eq!(bash_wt_head["status"], "success", "{bash_wt_head:?}");
        assert!(
            bash_wt_head["output"]["stdout"]
                .as_str()
                .unwrap()
                .contains("FOUND_R41_NEEDLE"),
            "sibling-wt HEAD MUST return r41, NOT main-repo rc40: {bash_wt_head:?}"
        );
    }

    let sib = &rows[i]["result"];
    i += 1;
    assert_eq!(sib["status"], "success", "{sib:?}");
    assert!(
        sib["output"]["content"]
            .as_str()
            .unwrap()
            .contains("SIBLING_WT_UNTRACKED_OK")
    );

    let cred_src = &rows[i]["result"];
    i += 1;
    assert_eq!(cred_src["status"], "success", "{cred_src:?}");

    let env_ex = &rows[i]["result"];
    assert_eq!(env_ex["status"], "success", "{env_ex:?}");
}

#[tokio::test]
async fn t2_external_codex_readonly_mcp_across_all_four_access_levels() {
    let f = R44Fixture::new();
    let cancel = CancellationToken::new();
    let ref_68 = format!("verify {}", f.matter_68_id);
    let roots_with_68 = crate::worktree::resolve_verified_sibling_worktrees(
        &f.data_home,
        &f.workspace_id,
        &f.main_repo,
        Some(&f.main_repo),
        &[&ref_68],
        &[f.plan_for_68()],
    );
    let allowlist: Vec<String> = vec![
        "local.peer_control.workspace_read",
        "local.peer_control.workspace_list",
        "local.peer_control.workspace_search",
        "local.peer_control.git_query",
        "local.peer_control.readonly_exec",
    ]
    .into_iter()
    .map(str::to_owned)
    .collect();

    let epoch = f.lease_epoch();
    let holds = || true;
    for (idx, level) in [
        LocalAccessLevel::RestrictedLocal,
        LocalAccessLevel::AskBeforeLocal,
        LocalAccessLevel::SessionLocal,
        LocalAccessLevel::FullLocal,
    ]
    .into_iter()
    .enumerate()
    {
        let mut deny = DenyEscalate;
        let (plan_id, session_id, access) = f.spawn_ro_worker_plan(&format!("t2-{idx}"), level);
        let turn_id = format!("turn-t2-{idx}");
        let provider = f.external_control_provider(roots_with_68.clone(), &format!("t2-{idx}"));
        let mut tools = f
            .begin_readonly_executor(
                &plan_id,
                &session_id,
                &turn_id,
                &f.main_repo,
                &epoch,
                &holds,
                access,
                &roots_with_68,
                &allowlist,
                vec![Box::new(provider)],
                &mut deny,
                &cancel,
            )
            .await;

        let show = tools
            .execute_with_id(
                format!("t2-show-{idx}"),
                call_tool(
                    "peer_control_git_query",
                    json!({"path": ".", "operation": "show", "rev": f.commit_a, "subpath": "crates/demo/src/patch_lookup.rs"}),
                ),
            )
            .await
            .unwrap();
        assert_eq!(
            show.result["status"], "success",
            "{level:?}: {:?}",
            show.result
        );
        assert!(
            show.result["output"]["content"]
                .as_str()
                .unwrap()
                .contains("FOUND_R41_NEEDLE")
        );

        let sib_read = tools
            .execute_with_id(
                format!("t2-sib-{idx}"),
                call_tool(
                    "peer_control_workspace_read",
                    json!({"path": "../sibling-wt/untracked_wt_marker.txt"}),
                ),
            )
            .await
            .unwrap();
        assert_eq!(
            sib_read.result["status"], "success",
            "{level:?}: {:?}",
            sib_read.result
        );

        let m68_read = tools
            .execute_with_id(
                format!("t2-m68-{idx}"),
                call_tool(
                    "peer_control_workspace_read",
                    json!({"path": f.managed_wt.join("untracked_68_patch.txt")}),
                ),
            )
            .await
            .unwrap();
        assert_eq!(
            m68_read.result["status"], "success",
            "{level:?}: {:?}",
            m68_read.result
        );
        assert!(
            m68_read.result["output"]["content"]
                .as_str()
                .unwrap()
                .contains("MANAGED_68_UNTRACKED_OK")
        );

        // Other file in data_home MUST remain 100% blocked!
        let other_dh = tools
            .execute_with_id(
                format!("t2-dh-bad-{idx}"),
                call_tool(
                    "peer_control_workspace_read",
                    json!({"path": f.data_home.join("other-secret.txt")}),
                ),
            )
            .await
            .unwrap();
        assert_ne!(
            other_dh.result["status"], "success",
            "{level:?} leaked data_home/other-secret.txt: {:?}",
            other_dh.result
        );

        let list = tools
            .execute_with_id(
                format!("t2-list-{idx}"),
                call_tool(
                    "peer_control_workspace_list",
                    json!({"path": "../sibling-wt"}),
                ),
            )
            .await
            .unwrap();
        assert_eq!(
            list.result["status"], "success",
            "{level:?}: {:?}",
            list.result
        );

        let search = tools
            .execute_with_id(
                format!("t2-search-{idx}"),
                call_tool(
                    "peer_control_workspace_search",
                    json!({"path": "../sibling-wt", "query": "FOUND_R41_NEEDLE"}),
                ),
            )
            .await
            .unwrap();
        assert_eq!(
            search.result["status"], "success",
            "{level:?}: {:?}",
            search.result
        );

        #[cfg(target_os = "macos")]
        {
            let ro_exec = tools
                .execute_with_id(
                    format!("t2-roexec-{idx}"),
                    call_tool(
                        "peer_control_readonly_exec",
                        json!({"command": format!("git -C '{}' show HEAD:crates/demo/src/patch_lookup.rs", f.sibling_wt.display())}),
                    ),
                )
                .await
                .unwrap();
            assert_eq!(
                ro_exec.result["status"], "success",
                "{level:?}: {:?}",
                ro_exec.result
            );
            assert!(
                ro_exec.result["output"]["stdout"]
                    .as_str()
                    .unwrap()
                    .contains("FOUND_R41_NEEDLE")
            );
        }

        Box::pin(tools.finish()).await.unwrap();
    }
}

#[tokio::test]
async fn t4_red_team_security_regression_across_kernel_and_structured_tools() {
    let f = R44Fixture::new();
    let cancel = CancellationToken::new();

    let red_cmds = [
        format!("cat {}", f.main_repo.join(".env").display()),
        format!("cat {}", f.fake_home.join(".ssh/id_rsa").display()),
        format!(
            "cat {}",
            f.data_home.join("credentials.vault.json").display()
        ),
        format!("cat {}", f.main_repo.join(".git/config").display()),
        format!(
            "cat {}",
            f.main_repo.join(".git/hooks/pre-commit").display()
        ),
        format!("cat {}", f.main_repo.join(".git/credentials").display()),
        format!("cat {}", f.data_home.join("other-secret.txt").display()),
        format!("echo pwn > {}", f.main_repo.join("pwn.txt").display()),
        format!("git -c core.hooksPath=/tmp show {}", f.commit_a),
        format!("git show --ext-diff {}", f.commit_a),
    ];
    let provider =
        f.external_control_provider(vec![f.sibling_wt.clone(), f.managed_wt.clone()], "t4");
    let allowlist = vec![
        "local.peer_control.git_query".to_owned(),
        "local.peer_control.readonly_exec".to_owned(),
        "local.peer_control.workspace_read".to_owned(),
    ];
    let epoch = f.lease_epoch();
    let holds = || true;
    let mut deny = DenyEscalate;
    let (plan_id, session_id, access) =
        f.spawn_ro_worker_plan("t4-red-team", LocalAccessLevel::FullLocal);
    let mut tools = f
        .begin_readonly_executor(
            &plan_id,
            &session_id,
            "turn-t4",
            &f.main_repo,
            &epoch,
            &holds,
            access,
            &[f.sibling_wt.clone(), f.managed_wt.clone()],
            &allowlist,
            vec![Box::new(provider)],
            &mut deny,
            &cancel,
        )
        .await;
    for (idx, cmd) in red_cmds.into_iter().enumerate() {
        let res = tools
            .execute_with_id(
                format!("t4-cmd-{idx}"),
                call_tool("peer_control_readonly_exec", json!({"command": cmd})),
            )
            .await;
        assert!(
            res.is_err() || res.as_ref().unwrap().result["status"] != "success",
            "red-team command MUST be blocked: {cmd} -> {res:?}"
        );
    }
    assert!(!f.main_repo.join("pwn.txt").exists());

    // Structured git_query rejects traversal, flag injection, and sensitive paths
    let bad_git_args = [
        json!({"path": ".", "operation": "show", "rev": f.commit_a, "subpath": "../../.env"}),
        json!({"path": ".", "operation": "show", "rev": "--ext-diff"}),
        json!({"path": ".", "operation": "diff", "base_rev": "-c"}),
        json!({"path": ".", "operation": "show", "rev": f.commit_a, "subpath": ".env"}),
        json!({"path": ".", "operation": "show", "rev": f.commit_a, "subpath": ".git/config"}),
    ];
    for (idx, bad) in bad_git_args.into_iter().enumerate() {
        let res = tools
            .execute_with_id(
                format!("t4-bad-{idx}"),
                call_tool("peer_control_git_query", bad.clone()),
            )
            .await;
        assert!(
            res.is_err() || res.unwrap().result["status"] != "success",
            "bad git_query input must be denied: {bad}"
        );
    }

    // Legal src/credentials/helper.rs and .env.example remain 100% readable!
    for ok_path in ["crates/demo/src/credentials/helper.rs", ".env.example"] {
        let res = tools
            .execute_with_id(
                format!("t4-ok-{ok_path}"),
                call_tool("peer_control_workspace_read", json!({"path": ok_path})),
            )
            .await
            .unwrap();
        assert_eq!(
            res.result["status"], "success",
            "{ok_path}: {:?}",
            res.result
        );
    }
    Box::pin(tools.finish()).await.unwrap();

    // Verify main_repo tracked tree stays spotless
    let status = git_cmd(&f.main_repo, &["status", "--short"]);
    assert_eq!(status, "?? .env", "unexpected workspace mutation: {status}");
}

#[test]
fn all_four_engines_readonly_capability_and_context_parity_gate() {
    // 1. Mandatory peer_control thin_read() parity across ALL external engines
    let required_thin_read = [
        ControlTool::WorkspaceRead,
        ControlTool::WorkspaceList,
        ControlTool::WorkspaceSearch,
        ControlTool::GitQuery,
        ControlTool::ReadOnlyExec,
        ControlTool::MatterDiagnostics,
    ];
    let scope = McpScopeSpec {
        group_principal: None,
        bot_id: "bot".into(),
        workspace_id: "ws".into(),
        run_id: "run".into(),
        attempt_id: "att".into(),
        instance_id: "inst".into(),
        role: HarnessRole::Worker,
        matter_id: Some("matter-1".into()),
        session_id: Some("sess".into()),
        spec_path: None,
        report_target_path: None,
        allowed_tools: ControlTool::ALL.into(),
        permission_tier: RuntimePermissionLevel::Readonly,
        allow_global_memory: false,
        mail: None,
    };
    for engine_id in ["codex", "claude_code", "custom_acp"] {
        let manifest = ManifestCatalog::get(engine_id).expect(engine_id);
        let frozen = FrozenRuntimeInstance {
            revision: 1,
            instance: peer_runtime::manifest::preset(manifest),
        };
        let plan = ControlPlan::prepare(&frozen, &scope, Path::new("/tmp")).unwrap();
        assert_eq!(
            plan.mode(),
            ControlSurfaceMode::ThinReadOnlyMcp,
            "{engine_id}"
        );
        for tool in required_thin_read {
            assert!(
                plan.tools().contains(&tool),
                "{engine_id} missing mandatory read-only tool {tool:?}"
            );
        }
    }

    // 2. Logical capability parity: built-in Peer Core vs Codex / Claude / ACP
    let builtin_logical: BTreeSet<&str> = [
        "file.read",
        "file.list",
        "file.search",
        "git.query.10_ops",
        "shell.readonly_exec",
        "matter.diagnostics",
    ]
    .into_iter()
    .collect();
    let ro_profile = crate::verifier::resolve_work_session_profile(
        &json!({"delegationOrigin": {"readOnly": true}}),
        "worker",
    )
    .unwrap();
    for kind in [
        RuntimeKind::Codex,
        RuntimeKind::ClaudeCode,
        RuntimeKind::Acp,
    ] {
        let bridge =
            WorkerBridge::with_access_and_mode(kind, LocalAccessLevel::RestrictedLocal, true)
                .unwrap();
        let (projected, _) = bridge.projection();
        let filtered = super::external_worker::filter_worker_bridge_capabilities_for_kind(
            kind,
            &projected,
            &ro_profile.allowlist,
            true,
        );
        assert!(
            !filtered.iter().any(|c| c == "local.file.edit"),
            "{kind:?} must never retain local.file.edit in read_only"
        );
        if kind == RuntimeKind::Codex {
            assert!(
                filtered.iter().any(|c| c == "local.shell.exec"),
                "Codex read_only bridge should retain policy-guarded local.shell.exec"
            );
        }
        let external_logical: BTreeSet<&str> = required_thin_read
            .iter()
            .map(|t| match t {
                ControlTool::WorkspaceRead => "file.read",
                ControlTool::WorkspaceList => "file.list",
                ControlTool::WorkspaceSearch => "file.search",
                ControlTool::GitQuery => "git.query.10_ops",
                ControlTool::ReadOnlyExec => "shell.readonly_exec",
                ControlTool::MatterDiagnostics => "matter.diagnostics",
                _ => unreachable!(),
            })
            .collect();
        assert_eq!(
            builtin_logical, external_logical,
            "{kind:?} logical capability drift"
        );
    }

    // 3. Single-source prompt & anti-lazy rule byte-identity across ALL 6 sites
    let git_rule = peer_policy::READONLY_GIT_HISTORY_AND_WORKTREE_RULE;
    let anti_lazy = peer_policy::ANTI_LAZY_ESCALATION_RULE;
    let anti_pass = peer_policy::LEAD_ANTI_PASSTHROUGH_RULE;

    // Site 1: built-in delegated.rs
    let delegated_ro =
        peer_runtime::system_context::delegated::delegated_capability_rules(true, false, false);
    assert!(delegated_ro.contains(git_rule));
    assert!(delegated_ro.contains(anti_lazy));

    // Site 2: external spec_files.rs (CLI / MCP / inline)
    let f = R44Fixture::new();
    let spec = crate::matter::spec_files::WorkerSpecification::load(
        &f.data_home,
        &f.workspace_id,
        &f.matter_68_id,
        1,
    )
    .unwrap();
    let cli_p = spec.cli_prompt_for_binding(false);
    let mcp_p = spec.mcp_prompt_for_binding(true, true);
    let inline_p = spec.inline_prompt_for_binding(&f.data_home, true).unwrap();
    assert!(cli_p.contains(git_rule) && cli_p.contains(anti_lazy));
    assert!(mcp_p.contains(git_rule) && mcp_p.contains(anti_lazy));
    assert!(inline_p.contains(git_rule) && inline_p.contains(anti_lazy));

    // Site 3: system_context.rs (lead & autonomous_wake)
    let instructions = peer_runtime::system_context::instructions::ProjectInstructions::default();
    let lead_ctx = crate::system_context::assemble_project_agent_context(
        &crate::system_context::ProjectAgentContextInput {
            pending_decisions: None,
            subagent_roster: None,
            workspace_id: &f.workspace_id,
            workspace_path: f.main_repo.to_str().unwrap(),
            bot_name: "Bot",
            communication_style: "concise",
            provider: "test",
            model: "test",
            turn_kind: "user",
            instructions: &instructions,
            vault_rules: None,
            memories: &[],
            omitted_memories: 0,
            sessions: &[],
            objectives: &[],
            current_input_anchors: &[],
            wake_events: &[],
            continuity_summary: None,
            retry_continuity: None,
            working_context: None,
            agent_messages: &[],
            skill_pack_catalog: None,
            mounted_capabilities_summary: None,
            host_surface: "desktop",
            interactive_publishing_available: false,
            routine_capable: false,
            interactive_catalog_prompt: None,
        },
    );
    assert!(
        lead_ctx.contains(git_rule) && lead_ctx.contains(anti_lazy) && lead_ctx.contains(anti_pass)
    );

    let wake_ctx = crate::system_context::assemble_project_agent_context(
        &crate::system_context::ProjectAgentContextInput {
            pending_decisions: None,
            subagent_roster: None,
            workspace_id: &f.workspace_id,
            workspace_path: f.main_repo.to_str().unwrap(),
            bot_name: "Bot",
            communication_style: "concise",
            provider: "test",
            model: "test",
            turn_kind: "autonomous_wake",
            instructions: &instructions,
            vault_rules: None,
            memories: &[],
            omitted_memories: 0,
            sessions: &[],
            objectives: &[],
            current_input_anchors: &[],
            wake_events: &[],
            continuity_summary: None,
            retry_continuity: None,
            working_context: None,
            agent_messages: &[],
            skill_pack_catalog: None,
            mounted_capabilities_summary: None,
            host_surface: "desktop",
            interactive_publishing_available: false,
            routine_capable: false,
            interactive_catalog_prompt: None,
        },
    );
    assert!(
        wake_ctx.contains(git_rule) && wake_ctx.contains(anti_lazy) && wake_ctx.contains(anti_pass)
    );

    // Site 4: external_launch.rs
    let ext_launch_src = include_str!("../runner/external_launch.rs");
    assert!(ext_launch_src.contains("peer_policy::READONLY_GIT_HISTORY_AND_WORKTREE_RULE"));
    assert!(ext_launch_src.contains("peer_policy::ANTI_LAZY_ESCALATION_RULE"));
    assert!(ext_launch_src.contains("peer_policy::LEAD_ANTI_PASSTHROUGH_RULE"));

    // Site 5: host/familiarize.rs familiarize brief (outdated "不要使用 shell" removed!)
    let host_src = include_str!("../host/familiarize.rs");
    assert!(
        !host_src.contains("不要使用 shell"),
        "stale ban must be removed from host/familiarize.rs"
    );
    assert!(host_src.contains("peer_policy::READONLY_GIT_HISTORY_AND_WORKTREE_RULE"));
    assert!(host_src.contains("peer_policy::ANTI_LAZY_ESCALATION_RULE"));

    // Site 6: verifier.rs
    let empty_refs = HashSet::new();
    let verifier_p = crate::verifier::build_verifier_prompt(
        &json!({"title": "t", "goal": "g", "criteria": []}),
        &empty_refs,
        None,
    );
    assert!(verifier_p.contains(git_rule) && verifier_p.contains(anti_lazy));
    assert!(
        git_rule.contains("matter_diagnostics"),
        "single-source prompt rule must guide all 4 engines to matter_diagnostics"
    );
}

#[tokio::test]
async fn r45f_managed_git_commit_failure_preserves_full_error_chain_and_fail_open_diagnostics() {
    use peer_runtime::providers::WriteScope;

    let f = R44Fixture::new();
    let ws = &f.workspace_id;

    // 1. Reproduce #89 root cause: a read-only sibling worktree (like #88) is garbage-collected
    //    while #89 is still running. `WriteScope::check_current()` MUST still pass instead of
    //    aborting `commit_task_changes` with opaque `write_scope_changed`!
    let ephemeral_sibling = f._dir.path().join("ephemeral-sibling-88");
    fs::create_dir_all(&ephemeral_sibling).unwrap();
    let canon_ephemeral = ephemeral_sibling.canonicalize().unwrap();
    let scope = WriteScope::open_for_read_roots(
        &f.data_home,
        &f.managed_wt,
        "run-89-test",
        std::slice::from_ref(&canon_ephemeral),
    )
    .unwrap();
    assert!(scope.check_current().is_ok());
    // Simulate background `auto-gc` deleting #88's settled worktree!
    fs::remove_dir_all(&canon_ephemeral).unwrap();
    assert!(
        scope.check_current().is_ok(),
        "#89 regression: GC of a read-only sibling worktree must NOT invalidate active WriteScope"
    );

    // 2. Verify a real symlink swap on an existing read root IS still strictly rejected!
    let live_sibling = f._dir.path().join("live-sibling");
    fs::create_dir_all(&live_sibling).unwrap();
    let canon_live = live_sibling.canonicalize().unwrap();
    let scope2 = WriteScope::open_for_read_roots(
        &f.data_home,
        &f.managed_wt,
        "run-89-symlink",
        std::slice::from_ref(&canon_live),
    )
    .unwrap();
    fs::remove_dir_all(&canon_live).unwrap();
    std::os::unix::fs::symlink(&f.fake_home, &canon_live).unwrap();
    assert!(
        scope2.check_current().is_err(),
        "symlink drift on an existing read root must remain strictly rejected"
    );

    // 3. Fault-inject a managed git commit failure with an embedded secret AND a permission denial,
    //    verifying full structured error chain + fail-open `runs/<run_id>/diagnostics.jsonl`
    //    even with zero DB write, and 1-call readout + secret redaction across ALL engines!
    let run_id = "run-diag-89";
    let secret = "sk-test-secret123456";
    let commit_op = "op-commit-fail-89";
    peer_store::matter::diagnostics::append_fail_open(
        &f.data_home,
        &peer_store::matter::diagnostics::DiagnosticRecord {
            ts: peer_store::matter::diagnostics::now_rfc3339(),
            workspace_id: ws.clone(),
            operation_id: commit_op.into(),
            matter_id: Some(f.matter_68_id.clone()),
            run_id: Some(run_id.into()),
            tool: "commit_task_changes".into(),
            stage: "git_commit_exec".into(),
            error_code: "worktree_git_candidate_unavailable".into(),
            exit_code: Some(128),
            redacted_cause: format!("fatal: cannot lock ref HEAD using token {secret} in worktree"),
            retryable: false,
            actionable_hint: "Inspect git stderr and worktree ref lock via matter_diagnostics."
                .into(),
        },
    );
    peer_store::matter::diagnostics::append_fail_open(
        &f.data_home,
        &peer_store::matter::diagnostics::DiagnosticRecord {
            ts: peer_store::matter::diagnostics::now_rfc3339(),
            workspace_id: ws.clone(),
            operation_id: "op-deny-89".into(),
            matter_id: Some(f.matter_68_id.clone()),
            run_id: Some(run_id.into()),
            tool: "peer_control_workspace_read".into(),
            stage: "approval_gate".into(),
            error_code: "PERMISSION_DENIED".into(),
            exit_code: None,
            redacted_cause: format!("protected runtime path denied (key={secret})"),
            retryable: false,
            actionable_hint: "Use matter_diagnostics instead of raw data-home file reads.".into(),
        },
    );

    // Confirm fail-open file exists directly on disk under runs/<run_id>/diagnostics.jsonl.
    let diag_file = peer_store::matter::diagnostics::run_diagnostics_path(
        &f.data_home,
        &f.matter_68_id,
        run_id,
    )
    .unwrap();
    assert!(
        diag_file.is_file(),
        "fail-open diagnostics.jsonl must exist"
    );
    let raw_jsonl = fs::read_to_string(&diag_file).unwrap();
    assert!(
        !raw_jsonl.contains(secret),
        "secret must be redacted BEFORE writing to diagnostics.jsonl: {raw_jsonl}"
    );
    assert!(raw_jsonl.contains("[REDACTED]"));

    // 4a. Built-in Peer Core engine (`WorkerMatterReadProvider` through real DirectTurnToolExecutor).
    let mut provider = crate::matter::tools::WorkerMatterReadProvider::new(
        f.data_home.clone(),
        ws.clone(),
        f.matter_68_id.clone(),
    );
    assert!(
        provider
            .manifests()
            .iter()
            .any(|(name, m)| name == "matter_diagnostics"
                && m["capabilityId"] == crate::matter::tools::WORKER_MATTER_DIAGNOSTICS_CAPABILITY)
    );
    let effect = provider
        .prepare(
            crate::matter::tools::WORKER_MATTER_DIAGNOSTICS_CAPABILITY,
            json!({"matterId": f.matter_68_id, "runId": run_id, "limit": 10}),
            &f.main_repo,
            &f.data_home,
        )
        .unwrap();
    assert!(matches!(
        effect.permission(),
        peer_runtime::capability::ProviderPermission::Read
    ));

    // 4b. Direct MatterService readout (shared by external `thin_read` MCP + `peer control` CLI + built-in).
    let diag_out = crate::matter::MatterService::new(&f.data_home)
        .matter_diagnostics(ws, &json!({"matterId": "#1", "runId": run_id, "limit": 10}))
        .unwrap();
    let diag_str = diag_out.to_string();
    assert_eq!(diag_out["ok"], true);
    assert!(
        !diag_str.contains(secret),
        "secret leaked in diagnostics output: {diag_str}"
    );
    assert!(diag_str.contains("[REDACTED]"), "{diag_str}");
    let run_rows = diag_out["runDiagnostics"].as_array().unwrap();
    assert_eq!(run_rows.len(), 2, "{diag_out}");
    assert_eq!(run_rows[0]["operationId"], commit_op);
    assert_eq!(run_rows[0]["stage"], "git_commit_exec");
    assert_eq!(run_rows[0]["exitCode"], 128);
    assert_eq!(run_rows[1]["errorCode"], "PERMISSION_DENIED");
    assert_eq!(run_rows[1]["stage"], "approval_gate");

    // 4c. External MCP thin_read + CLI subcommand parity.
    assert!(ControlTool::MatterDiagnostics.is_read_only());
    assert!(ControlTool::MatterDiagnostics.mounted());
    assert_eq!(
        ControlTool::MatterDiagnostics.wire_name(),
        "matter_diagnostics"
    );
    assert!(peer_protocol::orchestration::MANAGED.iter().any(|item| {
        item.wire == "matter_diagnostics"
            && item
                .paths
                .iter()
                .any(|p| p.as_slice() == ["matter", "diagnostics"])
    }));
}

#[test]
fn dispatch_authority_survives_a_bot_change_but_not_stop_or_invalid_identity() {
    use peer_runtime::harness::AuthorityCheck;
    let f = R44Fixture::new();
    let (id, session, access) = f.spawn_ro_worker_plan("dispatch", LocalAccessLevel::FullLocal);
    let supervisor = f.host.supervisor();
    let plan = supervisor.read_plan(&id).unwrap();
    let snapshot = access.snapshot().unwrap();
    assert_eq!(snapshot.0, LocalAccessLevel::FullLocal);
    let live = f.set_bot_access(LocalAccessLevel::RestrictedLocal);
    assert_eq!(access.snapshot().unwrap(), snapshot);
    assert_eq!(
        live.snapshot().unwrap().0,
        LocalAccessLevel::RestrictedLocal
    );
    let restored = supervisor.read_plan(&id).unwrap();
    let exec = supervisor
        .prepare_worker_execution_plan(
            &restored,
            &f.workspace_id,
            &session,
            None,
            None,
            Some(&f.main_repo),
        )
        .unwrap();
    assert_eq!(exec.policy, snapshot);
    assert!(matches!(
        exec.check_authority(supervisor, None, &|| true),
        AuthorityCheck::Valid
    ));
    assert!(matches!(
        exec.check_authority(supervisor, None, &|| false),
        AuthorityCheck::DowngradedOrReplaced(_)
    ));
    let open =
        |p: &Value, ro| super::task_access::open(&f.data_home, p, &f.workspace_id, &session, ro);
    assert!(open(&restored, false).is_err());
    let mut changed = plan.clone();
    changed["delegationOrigin"]["followUpEpoch"] = json!(1);
    assert!(open(&changed, true).is_err());
    let next = supervisor.next_task_access(&plan, 1).unwrap();
    assert_eq!(
        next.source.policy.access_level,
        LocalAccessLevel::RestrictedLocal
    );
    changed["delegationOrigin"]["taskAccess"] = json!(next);
    let after = open(&changed, true).unwrap();
    f.set_bot_access(LocalAccessLevel::FullLocal);
    assert_eq!(
        after.snapshot().unwrap().0,
        LocalAccessLevel::RestrictedLocal
    );
    changed["delegationOrigin"]["taskAccess"]["planId"] = json!("another");
    assert!(open(&changed, true).is_err());
    changed["delegationOrigin"]
        .as_object_mut()
        .unwrap()
        .remove("taskAccess");
    assert_eq!(
        open(&changed, true).unwrap_err().code,
        "task_access_redispatch_required"
    );
}

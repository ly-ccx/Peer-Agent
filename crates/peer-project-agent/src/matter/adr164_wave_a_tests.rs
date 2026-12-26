//! ADR 164 Wave A · R07-v2 Gate Test Matrix (Scenarios 1–8).
//!
//! Scenarios 9a, 9b, and 10 live in:
//! - `vnext::scheduler::tests::adr164_single_workspace_commit_error_isolates_backoff_and_preserves_healthy_jobs`
//! - `peer_core_rpc::project_host::due::tests::adr164_live_dispatcher_wires_bindings_breakers_and_single_concurrency`
//! - `peer_store::matter::v10::tests::adr164_v10_schema_sql_zero_byte_change_guard`

use super::*;
use crate::worktree::HandoffOutcome;
use peer_protocol::{
    LocalAccessLevel,
    projection::{
        AccessMode, AttentionFlag, DeliveryContract, ExecutionEvidenceFact, TaskKind,
        WorkspaceBinding,
    },
    verification::{DeliveryValidity, DeterministicGate},
};
use peer_store::PolicyStore;
use std::{fs, path::Path, process::Command};

fn git(repo: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(args)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap().trim().to_owned()
}

pub(super) fn init_git_repo(repo: &Path) -> String {
    fs::create_dir_all(repo).unwrap();
    git(repo, &["init", "-b", "main"]);
    fs::write(repo.join("README.md"), "initial\n").unwrap();
    git(repo, &["add", "README.md"]);
    git(
        repo,
        &[
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=fixture@example.com",
            "commit",
            "-qm",
            "init",
        ],
    );
    git(repo, &["rev-parse", "HEAD"])
}

#[cfg(unix)]
fn seed_five_engines(home: &Path, bin_dir: &Path) -> Vec<(&'static str, Option<Value>)> {
    use peer_runtime::manifest::RuntimeInstanceStore;
    use std::os::unix::fs::PermissionsExt;

    fs::create_dir_all(bin_dir).unwrap();
    let codex_script = include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../peer-core-rpc/tests/fixtures/runtime-probe-codex.sh"
    ))
    .replace(
        r#"printf '%s\n' '{"properties":{"threadId":{},"turnId":{}}}' > "$4/v2/TurnInterruptParams.json""#,
        concat!(
            r#"printf '%s\n' '{"properties":{"threadId":{},"turnId":{}}}' > "$4/v2/TurnInterruptParams.json""#,
            "\n    ",
            r#"printf '%s\n' '{"properties":{"threadId":{},"cwd":{},"sandbox":{},"approvalPolicy":{},"approvalsReviewer":{}}}' > "$4/v2/ThreadResumeParams.json""#,
            "\n    ",
            r#"printf '%s\n' '{"properties":{"itemId":{},"threadId":{},"turnId":{}}}' > "$4/CommandExecutionRequestApprovalParams.json""#,
            "\n    ",
            r#"printf '%s\n' '{"properties":{"itemId":{},"threadId":{},"turnId":{}}}' > "$4/FileChangeRequestApprovalParams.json""#,
        ),
    );
    let claude_script = r#"#!/usr/bin/env python3
import json, sys
if "--version" in sys.argv[1:]:
    print("2.1.300 (Claude Code)", flush=True)
    sys.exit(0)
line = sys.stdin.readline()
if not line:
    sys.exit(0)
req = json.loads(line)
print(json.dumps({
    "type": "control_response",
    "response": {
        "subtype": "success",
        "request_id": req.get("request_id", ""),
        "response": {
            "models": [{"value": "claude-sonnet-4-6", "supportedEffortLevels": ["medium", "high"]}]
        },
    },
}), flush=True)
"#;
    let acp_base = include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../peer-runtime/tests/fixtures/harness-acp.py"
    ));
    let opencode_script = acp_base.replace("fixture v2.4.5", "opencode 2.4.5");
    let acp_script = acp_base
        .replace("fixture v2.4.5", "antigravity 1.5.2")
        .replace(
            "assert \"OPENCODE_CONFIG_CONTENT\" in os.environ",
            "assert \"OPENCODE_CONFIG_CONTENT\" not in os.environ",
        );

    let specs = [
        (
            "codex-test",
            "codex",
            "Codex Test",
            "codex",
            codex_script.as_str(),
        ),
        (
            "claude-test",
            "claude_code",
            "Claude Test",
            "claude",
            claude_script,
        ),
        (
            "opencode-test",
            "opencode",
            "OpenCode Test",
            "opencode",
            opencode_script.as_str(),
        ),
        (
            "acp-test",
            "antigravity_acp",
            "ACP Test",
            "agy",
            acp_script.as_str(),
        ),
    ];
    let store = RuntimeInstanceStore::new(home);
    for (id, manifest, name, bin, script) in specs {
        let exe = bin_dir.join(bin);
        fs::write(&exe, script).unwrap();
        fs::set_permissions(&exe, fs::Permissions::from_mode(0o700)).unwrap();
        let mut instance = json!({
            "instanceId": id,
            "manifestId": manifest,
            "displayName": name,
            "enabled": true,
            "authMode": "byos",
            "binaryPath": exe,
        });
        if matches!(manifest, "codex" | "claude_code" | "opencode") {
            let config_dir = home.join("test-runtime-configs").join(id);
            fs::create_dir_all(&config_dir).unwrap();
            instance["configDir"] = json!(config_dir);
        }
        store
            .upsert(serde_json::from_value(json!({ "instance": instance })).unwrap())
            .unwrap();
    }
    vec![
        ("peer_core", None),
        ("codex", Some(json!({"instanceId": "codex-test"}))),
        ("claude_code", Some(json!({"instanceId": "claude-test"}))),
        ("opencode", Some(json!({"instanceId": "opencode-test"}))),
        ("acp", Some(json!({"instanceId": "acp-test"}))),
    ]
}

#[cfg(not(unix))]
fn seed_five_engines(_home: &Path, _bin_dir: &Path) -> Vec<(&'static str, Option<Value>)> {
    // External fixture CLIs are Unix shebang scripts (`#!/usr/bin/env python3` / `sh`) that
    // cannot be spawned directly as PE `.exe` binaries on Windows; run builtin PeerCore instead.
    vec![("peer_core", None)]
}

pub(super) fn set_access(home: &Path, scope: &str, _conv_id: &str, level: LocalAccessLevel) {
    let policy = PolicyStore::new(home);
    let _ = policy.initialize(level, &now_iso(), None);
    let current = policy.read_or_register(scope, &now_iso()).unwrap();
    if current.access_level != level {
        policy
            .update_existing(scope, current.revision, level, &now_iso())
            .unwrap();
    }
}

/// R07-v2 Scenario 1:
/// Non-Git directories (both empty dir and a `>4096`-file directory simulating `~/Downloads`)
/// x all 5 engines pass L1 admission with `WorkspaceBinding::InPlace`, `schemaVersion == 2`,
/// zero calls to `worktree::discover`, and never trigger `git_discovery_limit`.
#[test]
fn r07v2_s1_non_git_empty_and_over_4096_files_five_engines_in_place_zero_discover() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path().join("home");
    let bins = temp.path().join("bins");
    let empty_ws = temp.path().join("empty-folder");
    let downloads_ws = temp.path().join("downloads-4200");
    fs::create_dir_all(&empty_ws).unwrap();
    fs::create_dir_all(&downloads_ws).unwrap();
    for i in 0..4200 {
        fs::write(downloads_ws.join(format!("item-{i:04}.tmp")), b"x").unwrap();
    }
    // Also place heavy ignored directories to confirm bounded discovery safety.
    fs::create_dir_all(downloads_ws.join("node_modules/pkg")).unwrap();

    let engines = seed_five_engines(&home, &bins);
    let host = crate::NativeProjectHost::new(&home, "test-host", Some(2)).unwrap();
    let service = MatterService::new(&home);

    for (ws_label, ws_path) in [("empty", &empty_ws), ("downloads_4200", &downloads_ws)] {
        let (entry, profile) = host.bind_workspace(ws_path, Some(ws_label)).unwrap();
        let scope = &entry.workspace_id;
        let parent = host.logical_main(&profile).unwrap();
        set_access(&home, scope, &parent, LocalAccessLevel::FullLocal);
        host.ensure_lease(scope).unwrap();

        for (engine_name, runtime_spec) in &engines {
            let before_discover = crate::worktree::discover_call_count_for(ws_path);
            let access_mode = "workspace_write";
            let mut args = json!({
                "operationId": format!("s1-{ws_label}-{engine_name}"),
                "title": format!("Cleanup {ws_label} via {engine_name}"),
                "goal": "Inspect and clean temporary items in non-Git directory.",
                "doneMeans": ["Report disk usage and cleaned items."],
                "specBody": "Perform local folder cleanup without Git.",
                "taskKind": "ops",
                "accessMode": access_mode,
                "workspaceBinding": "in_place",
            });
            if let Some(spec) = runtime_spec {
                args["runtimeSpec"] = spec.clone();
            }
            let receipt = service
                .dispatch_supervised(
                    host.supervisor(),
                    &LiveDispatch {
                        scope,
                        workspace: ws_path,
                        conversation_id: &parent,
                        anchors: &["u-1".to_owned()],
                        holds_lease: true,
                    },
                    &args,
                )
                .unwrap_or_else(|e| panic!("{ws_label}/{engine_name}: {e:?}"));
            assert_eq!(receipt["ok"], true, "{ws_label}/{engine_name}: {receipt}");
            let after_discover = crate::worktree::discover_call_count_for(ws_path);
            assert_eq!(
                after_discover, before_discover,
                "{ws_label}/{engine_name} must make ZERO calls to worktree::discover"
            );

            let run_id = receipt["runId"].as_str().unwrap();
            let plan = host
                .supervisor()
                .find_plan_by_session(scope, run_id)
                .unwrap();
            assert_eq!(plan["deliveryBinding"]["effectiveIsolation"], "none");
            assert!(plan["deliveryBinding"]["worktreePath"].is_null());

            let contract_json = peer_store::matter::MatterStore::new(&home)
                .require(
                    scope,
                    peer_store::matter::MatterQuery::execution_contract(run_id),
                )
                .unwrap()
                .unwrap();
            let contract: contract::ExecutionContract =
                serde_json::from_value(contract_json).unwrap();
            assert_eq!(contract.effective_schema_version(), 2);
            assert_eq!(contract.effective_task_kind(), TaskKind::Ops);
            assert_eq!(contract.effective_access_mode(), AccessMode::WorkspaceWrite);
            assert_eq!(
                contract.effective_workspace_binding(),
                WorkspaceBinding::InPlace
            );
            assert_eq!(contract.delivery(), DeliveryContract::ConditionalFix);

            // Release the in-place lease before the next engine runs on the same folder.
            host.supervisor()
                .cancel_session_by_agent(scope, run_id, "r07v2 cleanup", true)
                .unwrap();
        }
        set_access(&home, scope, &parent, LocalAccessLevel::RestrictedLocal);
        for (engine, spec) in &engines {
            let mut args = json!({"operationId":format!("no-write-{ws_label}-{engine}"),"title":"Write","goal":"Write a file","doneMeans":["write"],"specBody":"Write a file","accessMode":"workspace_write","workspaceBinding":"in_place"});
            if let Some(spec) = spec {
                args["runtimeSpec"] = spec.clone()
            }
            let denied = service
                .dispatch_supervised(
                    host.supervisor(),
                    &LiveDispatch {
                        scope,
                        workspace: ws_path,
                        conversation_id: &parent,
                        anchors: &["no-write".into()],
                        holds_lease: true,
                    },
                    &args,
                )
                .unwrap_err();
            assert_eq!(
                denied.project_error().code,
                "write_not_authorized",
                "{engine}"
            );
        }
    }
}

/// R07-v2 Scenario 2:
/// Multi-repo parent directory (no root `.git`, multiple child repos) and builtin Global Bot
/// admit both general writable ops/cleanup and read-only research directly via `in_place`
/// without `TARGET_REPO_REQUIRED` or `runtime_worker_worktree_required`.
#[test]
fn r07v2_s2_multi_repo_parent_and_global_bot_in_place_admission() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path().join("home");
    let bins = temp.path().join("bins");
    let parent_dir = temp.path().join("multi-repo-root");
    init_git_repo(&parent_dir.join("repo-alpha"));
    init_git_repo(&parent_dir.join("repo-beta"));
    assert!(!parent_dir.join(".git").exists());

    let _engines = seed_five_engines(&home, &bins);
    let host = crate::NativeProjectHost::new(&home, "test-host", Some(2)).unwrap();
    let service = MatterService::new(&home);

    // Part A: Multi-repo parent directory (default auto write + read_only + external Codex).
    let (entry, profile) = host
        .bind_workspace(&parent_dir, Some("Multi-Repo Workspace"))
        .unwrap();
    let scope = &entry.workspace_id;
    let parent = host.logical_main(&profile).unwrap();
    set_access(&home, scope, &parent, LocalAccessLevel::FullLocal);
    host.ensure_lease(scope).unwrap();

    let multi_cases = [
        ("multi-write-peer", "workspace_write", None::<Value>),
        #[cfg(not(unix))]
        ("multi-ro-peer", "read_only", None::<Value>),
        #[cfg(unix)]
        (
            "multi-write-claude",
            "workspace_write",
            Some(json!({"instanceId": "claude-test"})),
        ),
        #[cfg(unix)]
        (
            "multi-write-acp",
            "workspace_write",
            Some(json!({"instanceId": "acp-test"})),
        ),
        #[cfg(unix)]
        (
            "multi-ro-codex",
            "read_only",
            Some(json!({"instanceId": "codex-test"})),
        ),
    ];
    for (op_id, access, runtime_spec) in multi_cases {
        let before = crate::worktree::discover_call_count_for(&parent_dir);
        let mut args = json!({
            "operationId": op_id,
            "title": format!("Multi-repo {op_id}"),
            "goal": "Clean build artifacts across parent directory.",
            "doneMeans": ["Cleaned and summarized."],
            "specBody": "Operate directly in parent directory.",
            "accessMode": access,
        });
        if let Some(spec) = runtime_spec {
            args["runtimeSpec"] = spec;
        }
        let receipt = service
            .dispatch_supervised(
                host.supervisor(),
                &LiveDispatch {
                    scope,
                    workspace: &parent_dir,
                    conversation_id: &parent,
                    anchors: &["m-1".to_owned()],
                    holds_lease: true,
                },
                &args,
            )
            .unwrap_or_else(|e| panic!("{op_id} must not fail: {e:?}"));
        assert_eq!(receipt["ok"], true);
        assert_eq!(
            crate::worktree::discover_call_count_for(&parent_dir),
            before,
            "{op_id} must not scan child repos"
        );
        let run_id = receipt["runId"].as_str().unwrap();
        let plan = host
            .supervisor()
            .find_plan_by_session(scope, run_id)
            .unwrap();
        assert_eq!(plan["deliveryBinding"]["effectiveIsolation"], "none");
        host.supervisor()
            .cancel_session_by_agent(scope, run_id, "release lease", true)
            .unwrap();
    }

    // Part B: Builtin Global Bot (non-Git sandbox) supports writable tasks and external engines.
    let global = host.ensure_global_bot().unwrap();
    let g_scope = &global.workspace_id;
    let g_parent = host.logical_main(&global.profile).unwrap();
    let g_sandbox = home.join("global-workspace");
    set_access(&home, g_scope, &g_parent, LocalAccessLevel::FullLocal);
    host.ensure_lease(g_scope).unwrap();

    let global_cases = [
        ("global-write-peer", "workspace_write", None::<Value>),
        #[cfg(not(unix))]
        ("global-ro-peer", "read_only", None::<Value>),
        #[cfg(unix)]
        (
            "global-write-claude",
            "workspace_write",
            Some(json!({"instanceId": "claude-test"})),
        ),
        #[cfg(unix)]
        (
            "global-write-opencode",
            "workspace_write",
            Some(json!({"instanceId": "opencode-test"})),
        ),
        #[cfg(unix)]
        (
            "global-ro-codex",
            "read_only",
            Some(json!({"instanceId": "codex-test"})),
        ),
    ];
    for (op_id, access, runtime_spec) in global_cases {
        let mut args = json!({
            "operationId": op_id,
            "title": format!("Global {op_id}"),
            "goal": "Run general task in Global Bot sandbox.",
            "doneMeans": ["Reported clearly."],
            "specBody": "General workspace work.",
            "accessMode": access,
        });
        if let Some(spec) = runtime_spec {
            args["runtimeSpec"] = spec;
        }
        let receipt = service
            .dispatch_supervised(
                host.supervisor(),
                &LiveDispatch {
                    scope: g_scope,
                    workspace: &g_sandbox,
                    conversation_id: &g_parent,
                    anchors: &["g-1".to_owned()],
                    holds_lease: true,
                },
                &args,
            )
            .unwrap_or_else(|e| panic!("Global Bot {op_id} must succeed: {e:?}"));
        assert_eq!(receipt["ok"], true);
        let run_id = receipt["runId"].as_str().unwrap();
        let plan = host
            .supervisor()
            .find_plan_by_session(g_scope, run_id)
            .unwrap();
        assert_eq!(plan["deliveryBinding"]["effectiveIsolation"], "none");
        assert!(crate::worktree::verify_target(
            &home,
            &g_sandbox,
            &plan["deliveryBinding"]
        ));
        host.supervisor()
            .cancel_session_by_agent(g_scope, run_id, "release lease", true)
            .unwrap();
    }
}

/// R07-v2 Scenario 3:
/// Read-only research on a Git repo with uncommitted staged/unstaged/untracked dirty files
/// across all 4 external engines uses `WorkerCheckout::InPlace` (zero worktree creation,
/// zero `worktree::discover`, never blocked by dirty main tree).
#[test]
fn r07v2_s3_read_only_on_dirty_git_repo_external_four_engines_in_place() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path().join("home");
    let repo = temp.path().join("dirty-repo");
    init_git_repo(&repo);
    // Dirty the repo with staged, unstaged, and untracked changes.
    fs::write(repo.join("README.md"), "staged\n").unwrap();
    git(&repo, &["add", "README.md"]);
    fs::write(repo.join("README.md"), "unstaged\n").unwrap();
    fs::write(repo.join("untracked.tmp"), "dirty\n").unwrap();

    #[cfg(unix)]
    let engines = seed_five_engines(&home, &temp.path().join("bins"));
    #[cfg(unix)]
    let targets: &[(&str, Option<Value>)] = &engines[1..];
    #[cfg(not(unix))]
    let targets: &[(&str, Option<Value>)] = &[("peer_core_1", None), ("peer_core_2", None)];

    let host = crate::NativeProjectHost::new(&home, "test-host", Some(4)).unwrap();
    let (entry, profile) = host.bind_workspace(&repo, Some("Dirty Repo")).unwrap();
    let scope = &entry.workspace_id;
    let parent = host.logical_main(&profile).unwrap();
    set_access(&home, scope, &parent, LocalAccessLevel::RestrictedLocal);
    host.ensure_lease(scope).unwrap();
    let service = MatterService::new(&home);

    let before_discover = crate::worktree::discover_call_count_for(&repo);
    let mut run_ids = Vec::new();
    for (engine_name, runtime_spec) in targets {
        let mut args = json!({
            "operationId": format!("s3-ro-{engine_name}"),
            "title": format!("Read-only audit via {engine_name}"),
            "goal": "Read repo structure without modifying anything.",
            "doneMeans": ["Deliver markdown analysis."],
            "specBody": "Inspect files read-only.",
            "accessMode": "read_only",
        });
        if let Some(spec) = runtime_spec {
            args["runtimeSpec"] = spec.clone();
        }
        let receipt = service
            .dispatch_supervised(
                host.supervisor(),
                &LiveDispatch {
                    scope,
                    workspace: &repo,
                    conversation_id: &parent,
                    anchors: &[format!("ro-{engine_name}")],
                    holds_lease: true,
                },
                &args,
            )
            .unwrap_or_else(|e| panic!("read_only {engine_name} must succeed: {e:?}"));
        assert_eq!(receipt["ok"], true);
        let run_id = receipt["runId"].as_str().unwrap().to_owned();
        let plan = host
            .supervisor()
            .find_plan_by_session(scope, &run_id)
            .unwrap();
        assert_eq!(plan["deliveryBinding"]["effectiveIsolation"], "none");
        assert!(plan["deliveryBinding"]["worktreePath"].is_null());
        run_ids.push(run_id);
    }
    // Concurrent read-only runs succeeded with zero worktree creation & zero discover!
    assert_eq!(run_ids.len(), targets.len());
    #[cfg(unix)]
    assert_eq!(run_ids.len(), 4);
    #[cfg(not(unix))]
    assert_eq!(run_ids.len(), 2);
    assert_eq!(
        crate::worktree::discover_call_count_for(&repo),
        before_discover
    );
    assert!(
        !home.join("goal-plans/worktrees").exists()
            || fs::read_dir(home.join("goal-plans/worktrees"))
                .map(|mut d| d.next().is_none())
                .unwrap_or(true)
    );
}

/// R07-v2 Scenario 4:
/// Cross-Matter canonical path RW lease:
/// - Same/ancestor/descendant `in_place + workspace_write` -> `WORKSPACE_WRITE_LOCKED`
/// - Multi-read concurrent allowed; write conflicts with active read and vice versa
/// - Release on cancel/failure/settlement allows subsequent write immediately
/// - Parallel `git_worktree` write tasks on the same Git repo remain allowed
#[test]
fn r07v2_s4_cross_matter_canonical_path_rw_lease() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path().join("home");
    let root = temp.path().join("shared-root");
    let child = root.join("nested-child");
    fs::create_dir_all(&child).unwrap();

    let host = crate::NativeProjectHost::new(&home, "test-host", Some(4)).unwrap();
    let (root_entry, root_profile) = host.bind_workspace(&root, Some("Root Bot")).unwrap();
    let (child_entry, child_profile) = host.bind_workspace(&child, Some("Child Bot")).unwrap();
    let root_scope = &root_entry.workspace_id;
    let child_scope = &child_entry.workspace_id;
    let root_parent = host.logical_main(&root_profile).unwrap();
    let child_parent = host.logical_main(&child_profile).unwrap();
    set_access(&home, root_scope, &root_parent, LocalAccessLevel::FullLocal);
    set_access(
        &home,
        child_scope,
        &child_parent,
        LocalAccessLevel::FullLocal,
    );
    host.ensure_lease(root_scope).unwrap();
    host.ensure_lease(child_scope).unwrap();
    let service = MatterService::new(&home);

    let dispatch = |scope: &str, ws: &Path, parent: &str, op: &str, access: &str| {
        service.dispatch_supervised(
            host.supervisor(),
            &LiveDispatch {
                scope,
                workspace: ws,
                conversation_id: parent,
                anchors: &[op.to_owned()],
                holds_lease: true,
            },
            &json!({
                "operationId": op,
                "title": op,
                "goal": "Exercise canonical path lease.",
                "doneMeans": ["Done."],
                "specBody": "Lease test.",
                "accessMode": access,
                "workspaceBinding": "in_place",
            }),
        )
    };

    // 1. Two concurrent read_only runs on overlapping parent/child directories succeed.
    let r1 = dispatch(root_scope, &root, &root_parent, "ro-1", "read_only").unwrap();
    let r2 = dispatch(child_scope, &child, &child_parent, "ro-2", "read_only").unwrap();
    assert_eq!(host.supervisor().path_leases().active_count(), 2);

    // 2. Write while read_only is active fails with WORKSPACE_WRITE_LOCKED.
    let err_w_on_r = dispatch(
        root_scope,
        &root,
        &root_parent,
        "w-blocked-by-r",
        "workspace_write",
    )
    .unwrap_err()
    .project_error();
    assert_eq!(err_w_on_r.code, "WORKSPACE_WRITE_LOCKED");
    host.supervisor()
        .cancel_session_by_agent(root_scope, r1["runId"].as_str().unwrap(), "done", true)
        .unwrap();
    host.supervisor()
        .cancel_session_by_agent(child_scope, r2["runId"].as_str().unwrap(), "done", true)
        .unwrap();
    assert_eq!(host.supervisor().path_leases().active_count(), 0);

    // 3. First write succeeds; overlapping same-dir AND descendant-dir writes fail with WORKSPACE_WRITE_LOCKED.
    let w1 = dispatch(root_scope, &root, &root_parent, "w-1", "workspace_write").unwrap();
    let w1_run = w1["runId"].as_str().unwrap();
    let w1_matter = w1["matterId"].as_str().unwrap();

    let same_err = dispatch(root_scope, &root, &root_parent, "w-same", "workspace_write")
        .unwrap_err()
        .project_error();
    assert_eq!(same_err.code, "WORKSPACE_WRITE_LOCKED");
    let detail: Value = serde_json::from_str(&same_err.detail).unwrap();
    assert_eq!(detail["holderMatterId"], w1_matter);
    assert_eq!(detail["holderRunId"], w1_run);

    let child_err = dispatch(
        child_scope,
        &child,
        &child_parent,
        "w-child",
        "workspace_write",
    )
    .unwrap_err()
    .project_error();
    assert_eq!(child_err.code, "WORKSPACE_WRITE_LOCKED");

    let read_err = dispatch(
        child_scope,
        &child,
        &child_parent,
        "ro-blocked-by-w",
        "read_only",
    )
    .unwrap_err()
    .project_error();
    assert_eq!(read_err.code, "WORKSPACE_WRITE_LOCKED");

    // 4. Releasing w1 allows immediate acquisition by w2.
    host.supervisor()
        .cancel_session_by_agent(root_scope, w1_run, "finished", true)
        .unwrap();
    assert_eq!(host.supervisor().path_leases().active_count(), 0);
    let w2 = dispatch(child_scope, &child, &child_parent, "w-2", "workspace_write").unwrap();
    assert_eq!(w2["ok"], true);
    host.supervisor()
        .cancel_session_by_agent(child_scope, w2["runId"].as_str().unwrap(), "done", true)
        .unwrap();

    // 5. Two parallel git_worktree write Matters on the same Git repo succeed concurrently.
    let git_ws = temp.path().join("git-parallel");
    init_git_repo(&git_ws);
    let (g_entry, g_profile) = host.bind_workspace(&git_ws, Some("Git Parallel")).unwrap();
    let g_scope = &g_entry.workspace_id;
    let g_parent = host.logical_main(&g_profile).unwrap();
    set_access(&home, g_scope, &g_parent, LocalAccessLevel::FullLocal);
    host.ensure_lease(g_scope).unwrap();

    let wt_dispatch = |op: &str| {
        service
            .dispatch_supervised(
                host.supervisor(),
                &LiveDispatch {
                    scope: g_scope,
                    workspace: &git_ws,
                    conversation_id: &g_parent,
                    anchors: &[op.to_owned()],
                    holds_lease: true,
                },
                &json!({
                    "operationId": op,
                    "title": op,
                    "goal": "Parallel code edit.",
                    "doneMeans": ["Clean commit."],
                    "specBody": "Parallel worktree test.",
                    "workspaceBinding": "git_worktree",
                    "deliveryContract": "code_patch",
                }),
            )
            .unwrap()
    };
    let wt1 = wt_dispatch("wt-1");
    let wt2 = wt_dispatch("wt-2");
    assert_eq!(wt1["ok"], true);
    assert_eq!(wt2["ok"], true);
    assert_ne!(wt1["worktree"], wt2["worktree"]);
}

/// R07-v2 Scenarios 5 & 6:
/// - Scenario 5: 0-commit `git_worktree` (`conditional_fix` & `code_patch`) settles with
///   `verification_status = "passed"`, `worktreeFacts.aheadCommits == 0`, no error flags,
///   and L4 Merge guard refuses cleanly with `NothingToMerge`.
/// - Scenario 6: Dirty `git_worktree` settles with `verification_status = "passed"`,
///   `worktreeFacts.dirtyCount > 0`, `attentionFlags` containing `uncommitted_worktree_changes`,
///   injects `hostExecutionEvidence` into main Bot finalization context, and L4 Merge guard
///   hard-refuses with `worktree_dirty` + `uncommittedFiles` (while cleanup also refuses).
#[test]
fn r07v2_s5_and_s6_zero_commit_and_dirty_worktree_settle_pass_and_l4_merge_guards() {
    for contract_name in ["conditional_fix", "code_patch"] {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path().join("home");
        let repo = temp.path().join("repo");
        init_git_repo(&repo);

        let host = crate::NativeProjectHost::new(&home, "test-host", Some(2)).unwrap();
        let (entry, profile) = host.bind_workspace(&repo, Some("Git Bot")).unwrap();
        let scope = &entry.workspace_id;
        let parent = host.logical_main(&profile).unwrap();
        set_access(&home, scope, &parent, LocalAccessLevel::FullLocal);
        host.ensure_lease(scope).unwrap();
        let lease_epoch = host.lease_epoch(scope).expect("host lease epoch");
        let service = MatterService::new(&home);

        // --- Scenario 5: 0-commit settlement ---
        let opened = service
            .dispatch_supervised(
                host.supervisor(),
                &LiveDispatch {
                    scope,
                    workspace: &repo,
                    conversation_id: &parent,
                    anchors: &["s5".to_owned()],
                    holds_lease: true,
                },
                &json!({
                    "operationId": format!("s5-{contract_name}"),
                    "title": format!("Zero commit {contract_name}"),
                    "goal": "Investigate issue and confirm no code patch needed.",
                    "doneMeans": ["Verified root cause in report."],
                    "specBody": "Investigate carefully.",
                    "workspaceBinding": "git_worktree",
                    "deliveryContract": contract_name,
                }),
            )
            .unwrap();
        let matter_id = opened["matterId"].as_str().unwrap();
        let session = opened["runId"].as_str().unwrap();
        let lease = peer_store::matter::MatterStore::new(&home)
            .acquire_worker_run_lease(
                scope,
                matter_id,
                session,
                0,
                chrono::Utc::now().timestamp_millis(),
            )
            .unwrap();
        let mut plan = host
            .supervisor()
            .find_plan_by_session(scope, session)
            .unwrap();
        plan["status"] = json!("completed");
        plan["delegationOrigin"]["phase"] = json!("completed");
        crate::matter::record_worker_delivery(
            &home,
            &mut plan,
            "# Investigation Report\n\nConfirmed the issue is already handled upstream. Zero code changes needed.",
        );
        host.supervisor()
            .persist_matter_terminal(&mut plan, Some(lease.fencing_token))
            .unwrap();

        let conn =
            rusqlite::Connection::open(home.join(peer_store::matter::MATTER_DATABASE)).unwrap();
        let (ver_status, ver_json_str): (String, String) = conn
            .query_row(
                "SELECT verification_status, verification_json FROM matter_results WHERE matter_id=? ORDER BY rowid DESC LIMIT 1",
                [matter_id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(
            ver_status, "passed",
            "{contract_name} 0-commit must settle passed"
        );
        let ver_json: Value = serde_json::from_str(&ver_json_str).unwrap();
        assert_eq!(ver_json["deterministic_gate"]["state"], "passed");
        assert_eq!(ver_json["worktreeFacts"]["aheadCommits"], 0);
        assert_eq!(ver_json["worktreeFacts"]["dirtyCount"], 0);
        assert!(
            !ver_json["attentionFlags"]
                .as_array()
                .unwrap()
                .iter()
                .any(|f| f == "uncommitted_worktree_changes")
        );

        // L4 Merge guard refuses 0-commit merge with NothingToMerge.
        let settled_plan = host
            .supervisor()
            .find_plan_by_session(scope, session)
            .unwrap();
        peer_store::matter::MatterStore::new(&home)
            .write(scope, |tx| {
                tx.accept_worker_result(
                    session,
                    &json!({
                        "acceptedAt": now_iso(),
                        "acceptedBy": "user",
                        "resultRevision": settled_plan["workerResultRevision"],
                    }),
                )
            })
            .unwrap();
        let handoff = host
            .supervisor()
            .handoff_worktree(scope, session, true)
            .unwrap();
        assert_eq!(handoff, HandoffOutcome::NothingToMerge);

        // --- Scenario 6: Dirty worktree settlement ---
        host.heartbeat_logical_input(scope, &lease_epoch).unwrap();
        let dirty_opened = service
            .dispatch_supervised(
                host.supervisor(),
                &LiveDispatch {
                    scope,
                    workspace: &repo,
                    conversation_id: &parent,
                    anchors: &["s6".to_owned()],
                    holds_lease: true,
                },
                &json!({
                    "operationId": format!("s6-dirty-{contract_name}"),
                    "title": format!("Dirty worktree {contract_name}"),
                    "goal": "Apply fix but forget git commit.",
                    "doneMeans": ["Report edits."],
                    "specBody": "Edit README.md.",
                    "workspaceBinding": "git_worktree",
                    "deliveryContract": contract_name,
                }),
            )
            .unwrap();
        let dirty_matter = dirty_opened["matterId"].as_str().unwrap();
        let dirty_session = dirty_opened["runId"].as_str().unwrap();
        let dirty_lease = peer_store::matter::MatterStore::new(&home)
            .acquire_worker_run_lease(
                scope,
                dirty_matter,
                dirty_session,
                0,
                chrono::Utc::now().timestamp_millis(),
            )
            .unwrap();
        let mut dirty_plan = host
            .supervisor()
            .find_plan_by_session(scope, dirty_session)
            .unwrap();
        let wt_path = Path::new(
            dirty_plan["deliveryBinding"]["worktreePath"]
                .as_str()
                .unwrap(),
        )
        .to_owned();
        fs::write(wt_path.join("README.md"), "uncommitted tracked edit\n").unwrap();
        fs::write(wt_path.join("draft.txt"), "untracked file\n").unwrap();
        dirty_plan["status"] = json!("completed");
        dirty_plan["delegationOrigin"]["phase"] = json!("completed");
        crate::matter::record_worker_delivery(
            &home,
            &mut dirty_plan,
            "# Summary\n\nEdited README.md and drafted draft.txt (not yet committed).",
        );
        host.supervisor()
            .persist_matter_terminal(&mut dirty_plan, Some(dirty_lease.fencing_token))
            .unwrap();

        let (dirty_status, dirty_ver_str): (String, String) = conn
            .query_row(
                "SELECT verification_status, verification_json FROM matter_results WHERE matter_id=? ORDER BY rowid DESC LIMIT 1",
                [dirty_matter],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(
            dirty_status, "passed",
            "dirty worktree must NOT forge blocked settle"
        );
        let dirty_ver: Value = serde_json::from_str(&dirty_ver_str).unwrap();
        assert!(dirty_ver["worktreeFacts"]["dirtyCount"].as_u64().unwrap() >= 1);
        assert!(
            dirty_ver["worktreeFacts"]["untrackedCount"]
                .as_u64()
                .unwrap()
                >= 1
        );
        assert!(
            dirty_ver["attentionFlags"]
                .as_array()
                .unwrap()
                .iter()
                .any(|f| f == "uncommitted_worktree_changes")
        );

        // L4 Merge guard MUST hard-refuse with worktree_dirty + uncommitted file list.
        host.heartbeat_logical_input(scope, &lease_epoch).unwrap();
        let settled_dirty_plan = host
            .supervisor()
            .find_plan_by_session(scope, dirty_session)
            .unwrap();
        peer_store::matter::MatterStore::new(&home)
            .write(scope, |tx| {
                tx.accept_worker_result(
                    dirty_session,
                    &json!({
                        "acceptedAt": now_iso(),
                        "acceptedBy": "user",
                        "resultRevision": settled_dirty_plan["workerResultRevision"],
                    }),
                )
            })
            .unwrap();
        let dirty_handoff = host
            .supervisor()
            .handoff_worktree(scope, dirty_session, true)
            .unwrap();
        match dirty_handoff {
            HandoffOutcome::Stopped {
                reason,
                diagnostics,
                ..
            } => {
                assert_eq!(reason, "worktree_dirty");
                let files = diagnostics["uncommittedFiles"].as_array().unwrap();
                assert!(files.iter().any(|f| f == "README.md"));
                assert!(files.iter().any(|f| f == "draft.txt"));
            }
            other => panic!("expected worktree_dirty refusal, got {other:?}"),
        }
        // Safe cleanup must refuse to delete a dirty worktree both without discard and even with discard=true.
        let non_discard_err = host
            .supervisor()
            .cleanup_worktree(scope, dirty_session, true, false)
            .unwrap_err();
        assert_eq!(non_discard_err.code, "worktree_cleanup_not_admitted");
        let discard_err = host
            .supervisor()
            .cleanup_worktree(scope, dirty_session, true, true)
            .unwrap_err();
        assert_eq!(discard_err.code, "worktree_cleanup_dirty");
        assert!(
            wt_path.exists(),
            "dirty worktree must remain intact on disk"
        );
    }
}

/// R07-v2 Scenario 7:
/// Multiline `error_envelope` detection (zero false positives on Markdown reports or
/// runs with `toolCallCount > 0`) + `zero_tool_execution` & `partial_execution_with_denials`
/// attention flags + main Bot finalization context injection.
#[test]
fn r07v2_s7_multiline_error_envelope_and_objective_attention_flags() {
    use crate::supervisor::gate::{compute_attention_flags, error_envelope_with_tools};

    // 1. Raw multiline provider/CLI error shells with 0 tools MUST be rejected.
    for shell in [
        "HTTP 429 Too Many Requests\n{\"error\":{\"type\":\"rate_limit_exceeded\",\"message\":\"Quota exceeded\"}}\nRetry later.",
        "Error: 429 Too Many Requests\ninsufficient_quota: You exceeded your current quota.",
        "APIError: invalid_api_key\nAuthentication failed (HTTP 401)",
        "Provider error: HTTP 503 Service Unavailable\noverloaded_error",
    ] {
        assert!(
            error_envelope_with_tools(shell, 0),
            "must reject multiline error shell: {shell}"
        );
        // If tools actually ran, NEVER false-trigger on multiline output.
        assert!(
            !error_envelope_with_tools(shell, 2),
            "must not false-trigger when tools ran: {shell}"
        );
    }

    // 2. Real Markdown troubleshooting reports discussing HTTP 429/401 MUST NOT false-trigger.
    let markdown_report = "# HTTP 429 限流排查报告\n\n## 根因分析\n上游返回 `HTTP 429 Too Many Requests` (`rate_limit_exceeded`) 与 `insufficient_quota`，原因为并发超出配额。\n";
    assert!(!error_envelope_with_tools(markdown_report, 0));
    assert!(!error_envelope_with_tools("修复 HTTP 404，回归通过。", 0));
    assert!(!error_envelope_with_tools(
        "排查发现 invalid_api_key 报错源于环境变量未加载，已确认无需改代码。",
        0
    ));

    // 3. Peer Core workspace_write + 0 tools => zero_tool_execution; external (evidence_captured=false) => no false flag.
    let peer_zero = ExecutionEvidenceFact {
        evidence_captured: true,
        tool_call_count: 0,
        ..Default::default()
    };
    let flags = compute_attention_flags(false, &peer_zero, 0, None, false);
    assert_eq!(flags, vec![AttentionFlag::ZeroToolExecution]);
    assert!(compute_attention_flags(true, &peer_zero, 0, None, false).is_empty());

    let external_uncaptured = ExecutionEvidenceFact {
        evidence_captured: false,
        tool_call_count: 0,
        ..Default::default()
    };
    assert!(
        !compute_attention_flags(false, &external_uncaptured, 0, None, false)
            .contains(&AttentionFlag::ZeroToolExecution)
    );

    // 4. Denied tool calls or partial failure => partial_execution_with_denials.
    let denied = ExecutionEvidenceFact {
        evidence_captured: true,
        tool_call_count: 3,
        denied_tool_count: 1,
        ..Default::default()
    };
    assert_eq!(
        compute_attention_flags(false, &denied, 2, None, false),
        vec![AttentionFlag::PartialExecutionWithDenials]
    );
    let partial_fail = ExecutionEvidenceFact {
        evidence_captured: true,
        tool_call_count: 2,
        failed_tool_count: 1,
        ..Default::default()
    };
    assert_eq!(
        compute_attention_flags(false, &partial_fail, 1, None, false),
        vec![AttentionFlag::PartialExecutionWithDenials]
    );

    // 5. Verify finalization context injects hostExecutionEvidence + mandatory disclosure rule.
    assert!(crate::system_context::task_turn_rules(false).contains("zero_tool_execution"));
    assert!(crate::system_context::task_turn_rules(false).contains("uncommitted_worktree_changes"));
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path().join("home");
    let ws = temp.path().join("non-git");
    fs::create_dir_all(&ws).unwrap();
    let host = crate::NativeProjectHost::new(&home, "test-host", Some(2)).unwrap();
    let (entry, profile) = host.bind_workspace(&ws, Some("Evidence Bot")).unwrap();
    let scope = &entry.workspace_id;
    let parent = host.logical_main(&profile).unwrap();
    set_access(&home, scope, &parent, LocalAccessLevel::FullLocal);
    host.ensure_lease(scope).unwrap();
    let service = MatterService::new(&home);
    let opened = service
        .dispatch_supervised(
            host.supervisor(),
            &LiveDispatch {
                scope,
                workspace: &ws,
                conversation_id: &parent,
                anchors: &["ev-1".to_owned()],
                holds_lease: true,
            },
            &json!({
                "operationId": "s7-zero-tool",
                "title": "Claimed cleanup without tools",
                "goal": "Clean temp folder.",
                "doneMeans": ["Report cleaned files."],
                "specBody": "Clean files.",
                "accessMode": "workspace_write",
                "workspaceBinding": "in_place",
            }),
        )
        .unwrap();
    let matter_id = opened["matterId"].as_str().unwrap();
    let session = opened["runId"].as_str().unwrap();
    let lease = peer_store::matter::MatterStore::new(&home)
        .acquire_worker_run_lease(
            scope,
            matter_id,
            session,
            0,
            chrono::Utc::now().timestamp_millis(),
        )
        .unwrap();
    let mut plan = host
        .supervisor()
        .find_plan_by_session(scope, session)
        .unwrap();
    plan["status"] = json!("completed");
    plan["delegationOrigin"]["phase"] = json!("completed");
    crate::matter::record_worker_delivery(&home, &mut plan, "# Cleanup\nClaimed cleaned 12GB.");
    host.supervisor()
        .persist_matter_terminal(&mut plan, Some(lease.fencing_token))
        .unwrap();

    let conn = rusqlite::Connection::open(home.join(peer_store::matter::MATTER_DATABASE)).unwrap();
    let ver_str: String = conn
        .query_row(
            "SELECT verification_json FROM matter_results WHERE matter_id=? ORDER BY rowid DESC LIMIT 1",
            [matter_id],
            |r| r.get(0),
        )
        .unwrap();
    let ver: Value = serde_json::from_str(&ver_str).unwrap();
    assert_eq!(ver["evidenceFacts"]["evidenceCaptured"], true);
    assert_eq!(ver["evidenceFacts"]["toolCallCount"], 0);
    assert!(
        ver["attentionFlags"]
            .as_array()
            .unwrap()
            .iter()
            .any(|f| f == "zero_tool_execution")
    );
    assert!(ver.get("worktreeFacts").is_none());

    // Confirm multiline error stub on in-place run is blocked at L3 with ErrorStubRejected.
    let stub_opened = service
        .dispatch_supervised(
            host.supervisor(),
            &LiveDispatch {
                scope,
                workspace: &ws,
                conversation_id: &parent,
                anchors: &["ev-2".to_owned()],
                holds_lease: true,
            },
            &json!({
                "operationId": "s7-multiline-stub",
                "title": "Provider 429 failure",
                "goal": "Clean temp folder.",
                "doneMeans": ["Report."],
                "specBody": "Clean.",
                "accessMode": "workspace_write",
                "workspaceBinding": "in_place",
            }),
        )
        .unwrap();
    let mut stub_plan = host
        .supervisor()
        .find_plan_by_session(scope, stub_opened["runId"].as_str().unwrap())
        .unwrap();
    crate::matter::record_worker_delivery(
        &home,
        &mut stub_plan,
        "HTTP 429 Too Many Requests\nrate_limit_exceeded: quota exhausted",
    );
    let stub_check = host.supervisor().inspect_candidate(&stub_plan).unwrap();
    assert_eq!(
        stub_check.delivery_validity,
        DeliveryValidity::ErrorStubRejected
    );
    assert!(matches!(
        stub_check.deterministic_gate,
        DeterministicGate::Blocked { .. }
    ));
}

/// R07-v2 Scenario 8:
/// `RestrictedLocal` blocks write upgrades (`in_place` and `worktree`), while `FullLocal` and
/// `SessionLocal` support non-Git `read_only -> workspace_write + in_place` upgrades and
/// legacy `contract_json == "{}"` non-Git safe resume.
#[test]
fn r07v2_s8_restricted_local_blocks_and_full_session_upgrade_and_legacy_non_git_resume() {
    for level in [
        LocalAccessLevel::RestrictedLocal,
        LocalAccessLevel::SessionLocal,
        LocalAccessLevel::FullLocal,
    ] {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path().join("home");
        let ws = temp.path().join("non-git-dir");
        fs::create_dir_all(&ws).unwrap();

        let host = crate::NativeProjectHost::new(&home, "test-host", Some(2)).unwrap();
        let (entry, profile) = host.bind_workspace(&ws, Some("Access Bot")).unwrap();
        let scope = &entry.workspace_id;
        let parent = host.logical_main(&profile).unwrap();
        set_access(&home, scope, &parent, level);
        host.ensure_lease(scope).unwrap();
        let service = MatterService::new(&home);
        let turn = LiveDispatch {
            scope,
            workspace: &ws,
            conversation_id: &parent,
            anchors: &["s8".to_owned()],
            holds_lease: true,
        };

        // 1. Start a read-only research Matter on non-Git folder (allowed under all levels).
        let ro = service
            .dispatch_supervised(
                host.supervisor(),
                &turn,
                &json!({
                    "operationId": "s8-ro",
                    "title": "Read-only scan",
                    "goal": "Scan folder before cleanup.",
                    "doneMeans": ["List candidates."],
                    "specBody": "Read-only scan.",
                    "accessMode": "read_only",
                }),
            )
            .unwrap();
        let matter_id = ro["matterId"].as_str().unwrap();
        let ro_run = ro["runId"].as_str().unwrap();
        host.supervisor()
            .cancel_session_by_agent(scope, ro_run, "ready for upgrade", true)
            .unwrap();

        // 2. Attempt upgrade from read_only -> workspace_write + in_place on non-Git folder.
        let upgrade_args = json!({
            "matterId": matter_id,
            "operationId": "s8-upgrade",
            "brief": "Now clean the identified temporary files in place.",
            "upgradeToWrite": {
                "workspaceBinding": "in_place",
            },
        });
        let upgraded = service.handoff_supervised(host.supervisor(), &turn, &upgrade_args);
        if level == LocalAccessLevel::RestrictedLocal {
            assert!(
                matches!(
                    upgraded,
                    Err(MatterError::Rejected(
                        "independent_approval_required" | "write_not_authorized"
                    ))
                ),
                "RestrictedLocal must block write upgrade, got: {upgraded:?}"
            );
            // Also verify direct owner upgrade_request is blocked under RestrictedLocal.
            let owner_upgrade = service.upgrade_request(
                &host,
                scope,
                &json!({
                    "matterId": matter_id,
                    "operationId": "s8-owner-upgrade",
                    "brief": "Owner upgrade attempt.",
                    "upgrade_request": {
                        "executionMode": "write",
                        "isolation": "none",
                    },
                }),
            );
            assert!(
                matches!(
                    owner_upgrade,
                    Err(MatterError::Rejected("write_not_authorized"))
                ),
                "RestrictedLocal must reject owner upgrade too: {owner_upgrade:?}"
            );
        } else {
            let receipt = upgraded
                .unwrap_or_else(|e| panic!("{level:?} must allow non-Git in_place upgrade: {e:?}"));
            assert_eq!(receipt["ok"], true);
            let new_run = receipt["runId"].as_str().unwrap();
            let new_plan = host
                .supervisor()
                .find_plan_by_session(scope, new_run)
                .unwrap();
            assert_eq!(new_plan["deliveryBinding"]["effectiveIsolation"], "none");
            assert_eq!(new_plan["delegationOrigin"]["readOnly"], false);
            host.supervisor()
                .cancel_session_by_agent(scope, new_run, "cleanup", true)
                .unwrap();
        }
    }

    // 3. Legacy contract_json == "{}" on a non-Git folder resumes safely in-place!
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path().join("home");
    let ws = temp.path().join("legacy-non-git");
    fs::create_dir_all(&ws).unwrap();
    let host = crate::NativeProjectHost::new(&home, "test-host", Some(2)).unwrap();
    let (entry, profile) = host.bind_workspace(&ws, Some("Legacy Bot")).unwrap();
    let scope = &entry.workspace_id;
    let parent = host.logical_main(&profile).unwrap();
    set_access(&home, scope, &parent, LocalAccessLevel::FullLocal);
    host.ensure_lease(scope).unwrap();
    let service = MatterService::new(&home);
    let turn = LiveDispatch {
        scope,
        workspace: &ws,
        conversation_id: &parent,
        anchors: &["s8-legacy".to_owned()],
        holds_lease: true,
    };
    let initial = service
        .dispatch_supervised(
            host.supervisor(),
            &turn,
            &json!({
                "operationId": "s8-legacy-init",
                "title": "Legacy non-Git write",
                "goal": "Legacy folder work.",
                "doneMeans": ["Done."],
                "specBody": "Legacy body.",
                "accessMode": "workspace_write",
                "workspaceBinding": "in_place",
            }),
        )
        .unwrap();
    let matter_id = initial["matterId"].as_str().unwrap();
    let old_run = initial["runId"].as_str().unwrap();
    host.supervisor()
        .cancel_session_by_agent(scope, old_run, "settled old run", true)
        .unwrap();

    // Simulate migrated v9/rc.54 row with contract_json = '{}' (bypassing frozen trigger via fresh sqlite open without touching schema.sql).
    {
        let conn =
            rusqlite::Connection::open(home.join(peer_store::matter::MATTER_DATABASE)).unwrap();
        // Verify we can read legacy '{}' contract behavior by inserting a legacy settled run row.
        let (brief_rev, logical): (i64, String) = conn
            .query_row(
                "SELECT brief_revision, logical_conversation_id FROM matters WHERE matter_id=?",
                [matter_id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        let _ = logical;
        let legacy_run = "legacy-run-empty-contract";
        conn.execute(
            "INSERT INTO matter_session_owners(scope,session_id,matter_id) VALUES(?1,?2,?3)",
            rusqlite::params![scope, legacy_run, matter_id],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO matter_runs(run_id,scope,matter_id,brief_revision,session_id,epoch,attempt_no,execution_mode,isolation,delivery_contract,contract_json,contract_digest,state,started_at,ended_at) \
             VALUES(?1,?2,?3,?4,?1,1,1,'write','none','code_patch','{}','legacy-digest','settled',1700000000000,1700000001000)",
            rusqlite::params![legacy_run, scope, matter_id, brief_rev],
        )
        .unwrap();
        conn.execute(
            "UPDATE matters SET active_run_id=?1 WHERE matter_id=?2",
            rusqlite::params![legacy_run, matter_id],
        )
        .unwrap();
    }

    let resumed = service
        .handoff_supervised(
            host.supervisor(),
            &turn,
            &json!({
                "matterId": matter_id,
                "operationId": "s8-legacy-resume",
                "brief": "Resume legacy non-Git task safely in place.",
            }),
        )
        .expect("legacy contract_json='{}' on non-Git folder must resume in-place");
    assert_eq!(resumed["ok"], true);
    let resumed_run = resumed["runId"].as_str().unwrap();
    let resumed_contract_json = peer_store::matter::MatterStore::new(&home)
        .require(
            scope,
            peer_store::matter::MatterQuery::execution_contract(resumed_run),
        )
        .unwrap()
        .unwrap();
    let resumed_contract: contract::ExecutionContract =
        serde_json::from_value(resumed_contract_json).unwrap();
    assert!(resumed_contract.legacy_compat);
    assert_eq!(
        resumed_contract.effective_workspace_binding(),
        WorkspaceBinding::InPlace
    );
    assert_eq!(
        resumed_contract.delivery(),
        DeliveryContract::ConditionalFix
    );
}

#[cfg(unix)]
#[test]
fn codex_worker_dispatch_start_upgrade_and_routing() {
    for level in [
        LocalAccessLevel::RestrictedLocal,
        LocalAccessLevel::AskBeforeLocal,
        LocalAccessLevel::SessionLocal,
        LocalAccessLevel::FullLocal,
    ] {
        for managed in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let home = dir.path().join("home");
            let ws = dir.path().join("workspace");
            if managed {
                init_git_repo(&ws);
            } else {
                fs::create_dir_all(&ws).unwrap()
            }
            let host = crate::NativeProjectHost::new(&home, "test-host", Some(2)).unwrap();
            let (entry, profile) = host.bind_workspace(&ws, Some("Codex")).unwrap();
            let scope = &entry.workspace_id;
            let parent = host.logical_main(&profile).unwrap();
            set_access(&home, scope, &parent, level);
            host.ensure_lease(scope).unwrap();
            let service = MatterService::new(&home);
            let spec = seed_five_engines(&home, &dir.path().join("bin"))[1]
                .1
                .clone()
                .unwrap();
            if level == LocalAccessLevel::SessionLocal && !managed {
                fs::write(home.join("settings.json"),json!({"modelRouting":{"tiers":{"strong":{"primaryTarget":{"runtimeId":"codex-test","modelId":"default"}}}}}).to_string()).unwrap();
                let route = peer_runtime::model_catalog::resolve_worker_role_target(
                    &home,
                    "session_worker",
                    None,
                    false,
                    false,
                )
                .unwrap();
                assert!(
                    matches!(route,Some(peer_runtime::model_catalog::RoutedRoleTarget::External{binding,..}) if binding.instance_id.as_deref()==Some("codex-test"))
                );
            }
            let binding = if managed { "git_worktree" } else { "in_place" };
            let opened = service
                .create_user(
                    scope,
                    "create",
                    Brief {
                        title: "Task".into(),
                        goal: "Fixture".into(),
                        constraints: vec![],
                        done_means: DoneMeans::Text("Report result".into()),
                    },
                )
                .unwrap();
            let id = matter_id(&opened.receipt).unwrap();
            let mut state = crate::provider::TurnExecutionState {
                workspace_id: scope.clone(),
                workspace_path: ws.clone(),
                holds_lease: true,
                conversation_id: id.into(),
                current_input_id: "start".into(),
                current_input_anchors: vec!["start".into()],
                ..Default::default()
            };
            let mut args = json!({"operationId":"codex-start","matterId":id,"revision":1,"specRef":"spec/v1.md","runtimeSpec":spec,"accessMode":"workspace_write","workspaceBinding":binding,"deliveryContract":"conditional_fix"});
            let start = service.start_existing_worker(host.supervisor(), &mut state, &args, true);
            if level == LocalAccessLevel::RestrictedLocal {
                assert_eq!(
                    start.unwrap_err().project_error().code,
                    "write_not_authorized"
                );
                assert!(host.supervisor().list_workspace_plans(scope).is_empty());
                args["operationId"] = json!("read-start");
                args["accessMode"] = json!("read_only");
                args["workspaceBinding"] = json!("in_place");
                args["deliveryContract"] = json!("research_report");
                service
                    .start_existing_worker(host.supervisor(), &mut state, &args, true)
                    .unwrap();
                continue;
            }
            let start = start.unwrap_or_else(|e| panic!("start {level:?}/{binding} {e:?}"));
            let session = start["run"]["sessionId"].as_str().unwrap();
            let plan = host
                .supervisor()
                .find_plan_by_session(scope, session)
                .unwrap();
            assert_eq!(plan["deliveryBinding"]["worktreePath"].is_string(), managed);
            assert_eq!(
                plan["delegationOrigin"]["workerRuntimeSelection"]["binding"]["kind"],
                "codex"
            );
            host.supervisor()
                .cancel_session_by_agent(scope, session, "complete fixture", true)
                .unwrap();
            let turn = LiveDispatch {
                scope,
                workspace: &ws,
                conversation_id: &parent,
                anchors: &["trigger".into()],
                holds_lease: true,
            };
            let ro=service.dispatch_supervised(host.supervisor(),&turn,&json!({"operationId":"codex-scan","title":"Scan","goal":"Find files","doneMeans":["List files"],"specBody":"Scan","accessMode":"read_only","runtimeSpec":spec})).unwrap();
            host.supervisor()
                .cancel_session_by_agent(scope, ro["runId"].as_str().unwrap(), "scanned", true)
                .unwrap();
            let mut handoff = json!({"matterId":ro["matterId"],"operationId":"codex-upgrade","brief":"Write","targetRuntime":spec,"upgradeToWrite":{"workspaceBinding":binding}});
            if level == LocalAccessLevel::AskBeforeLocal {
                assert_eq!(
                    service
                        .handoff_supervised(host.supervisor(), &turn, &handoff)
                        .unwrap_err()
                        .project_error()
                        .code,
                    "independent_approval_required"
                );
                handoff.as_object_mut().unwrap().remove("upgradeToWrite");
                handoff["operationId"] = json!("owner-upgrade");
                handoff["upgrade_request"] =
                    json!({"executionMode":"write","workspaceBinding":binding});
                service.upgrade_request(&host, scope, &handoff).unwrap();
            } else {
                service
                    .handoff_supervised(host.supervisor(), &turn, &handoff)
                    .unwrap();
            }
        }
    }
}

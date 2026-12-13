//! Seed isolated Git and Matter facts via the existing project library.
//! No linked fixture code in the desktop process.
use peer_project_agent::{
    NativeProjectHost, SpawnCriterion, SpawnSessionRequest, matter::MatterService,
};
use peer_protocol::HostSurface;
use peer_runtime::CancellationToken;
use serde_json::json;
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
};
fn git(repo: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .current_dir(repo)
        .args(args)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap().trim().to_owned()
}

const BRANCH: &str = "PeerAgent/settings-connection-strip-text-row-only";
const BASE: &str = "PeerAgent/rc-55-train";

#[tokio::main]
async fn main() {
    let root = std::env::var("HOME").unwrap();
    assert!(root.starts_with("/tmp/peer-nsh-") && !root[5..].contains('/'));
    let home = PathBuf::from(format!("{root}/data"))
        .canonicalize()
        .unwrap();
    let repo = PathBuf::from(format!("{root}/studio"));
    let base_url = std::env::var("PEER_MODEL_BASE_URL").unwrap();
    assert!(
        base_url
            .strip_prefix("http://127.0.0.1:")
            .and_then(|v| v.strip_suffix("/v1"))
            .and_then(|v| v.parse::<u16>().ok())
            .is_some()
    );
    let conflict = std::env::args().any(|v| v == "conflict");
    git(&repo, &["init", "-b", BRANCH]);
    fs::write(repo.join("ui.rs"), "pub fn density() -> usize { 4 }\n").unwrap();
    fs::write(repo.join("legacy.rs"), "fn legacy() {}\n").unwrap();
    let branch = BRANCH;

    git(&repo, &["config", "user.name", "Peer Test"]);
    git(&repo, &["config", "user.email", "peer@example.test"]);
    git(&repo, &["config", "commit.gpgsign", "false"]);
    for n in 0..8 {
        fs::write(repo.join(format!("file{n}")), "clean").unwrap();
    }
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-m", "tracked files"]);
    let base = BASE;
    git(&repo, &["checkout", "-b", base]);
    git(&repo, &["commit", "--allow-empty", "-m", "train"]);
    git(&repo, &["checkout", branch]);
    git(&repo, &["commit", "--allow-empty", "-m", "settings"]);
    if conflict {
        for name in ["file0", "file1"] {
            fs::write(repo.join(name), "target\n").unwrap();
        }
        git(&repo, &["commit", "-am", "Concurrent target"]);
    }
    let seed = NativeProjectHost::new_for_surface(&home, HostSurface::Desktop, "0.1.0-test", None)
        .unwrap();
    let (entry, profile) = seed.bind_workspace(&repo, Some("Peer Desktop")).unwrap();
    let ws = entry.workspace_id;
    seed.ensure_lease(&ws).unwrap();
    let summary = seed
        .supervisor()
        .spawn_session(
            SpawnSessionRequest {
                workspace_id: ws.clone(),
                workspace_path: repo.clone(),
                parent_conversation_id: profile.agent_conversation_id.unwrap(),
                anchor_message_ids: vec!["anchor".into()],
                input_id: "seed".into(),
                surface: "desktop".into(),
                title: "更新桌面工作区的密度与索引".into(),
                brief: "Update the task file".into(),
                kind: "code".into(),
                read_only: false,
                resource_tags: vec![],
                required_capabilities: vec!["local.file.write".into()],
                success_criteria: vec![SpawnCriterion {
                    id: None,
                    kind: "file-contains".into(),
                    description: "file".into(),
                    command: None,
                    path: Some("file0".into()),
                    expect: Some("worker".into()),
                }],
                priority: "normal".into(),
                depends_on: vec![],
                supersedes: None,
                objective_id: None,
                isolation: "auto".into(),
                target_repo: None,
                base_ref: Some(base.into()),
                runtime_spec: None,
                worker_model_selection: json!({}),
            },
            true,
        )
        .unwrap();

    let plan = seed.supervisor().read_plan(&summary.plan_id).unwrap();
    let tree_path = PathBuf::from(plan["deliveryBinding"]["worktreePath"].as_str().unwrap());
    let tree = tree_path.as_path();
    for name in ["file0", "file1"] {
        fs::write(tree.join(name), "worker\n").unwrap();
    }
    fs::write(tree.join("ui.rs"), "pub fn density() -> usize { 8 }\n").unwrap();
    fs::remove_file(tree.join("legacy.rs")).unwrap();
    fs::write(
        tree.join("index.rs"),
        (0..540)
            .map(|i| format!("pub fn row_{i}() -> usize {{ {i} }}\n"))
            .collect::<String>(),
    )
    .unwrap();
    git(tree, &["add", "."]);
    git(tree, &["commit", "-m", "Density and index"]);
    fs::write(
        Path::new(&root).join("review.diff"),
        git(tree, &["diff", "HEAD^", "HEAD"]) + "\n",
    )
    .unwrap();
    let supervisor = seed.supervisor();
    // A completed test task, reviewed via the real deterministic verifier.
    let mut plan = plan;
    plan["status"] = json!("completed");
    plan["delegationOrigin"]["phase"] = json!("completed");
    supervisor.save_plan_json(&plan).unwrap();
    supervisor
        .reverify_session(
            supervisor.read_plan(&summary.plan_id).unwrap(),
            None,
            None,
            &CancellationToken::new(),
            || true,
        )
        .await
        .unwrap();
    let mut plan = supervisor.read_plan(&summary.plan_id).unwrap();
    eprintln!(
        "state {} review {} reason {} summary {}",
        plan["status"],
        plan["deliveryReview"].is_object(),
        plan["runner"]["blockedReason"],
        plan["resultSummary"]
    );

    assert!(plan["deliveryReview"].is_object());
    assert_eq!(plan["status"], "completed");
    // As in project_bot_live/handoff_card, fixture acceptance precedes the live card action.
    plan["resultAcceptance"] = json!({"acceptedAt":peer_project_agent::now_iso()});
    supervisor.save_plan_json(&plan).unwrap();
    if !conflict {
        for n in 0..8 {
            fs::write(repo.join(format!("file{n}")), "dirty").unwrap();
        }
        for n in 0..3 {
            fs::write(repo.join(format!("new{n}")), "new").unwrap();
        }
    }
    let service = MatterService::new(&home);
    let opened=service.matter_dispatch(&ws,&json!({"operationId":"lab-dispatch","title":"工作区索引","goal":"核对原生桌面索引与密度改动。","doneMeans":["索引包含 540 个条目。"],"specBody":"# 工作区索引\n\n将界面密度改为 8，移除旧实现，为 540 行索引生成独立函数。\n","workspaceMode":"worktree","targetRepo":tree,"baseSha":git(tree,&["rev-parse","HEAD^"])})).unwrap();
    let mut report = String::from(
        "# 交付报告\n\n已在任务分支生成 540 个索引函数。密度由 4 调整至 8，删除 legacy.rs。请复核目标分支后再合回。\n",
    );
    if std::env::args().any(|v| v == "s2") {
        report.push_str(&format!(
            "\n```diff\n{}\n```\n",
            git(tree, &["diff", "HEAD^", "HEAD"])
        ));
    }
    let receipt=service.matter_submit(&ws,&json!({"operationId":"lab-report","matterId":opened["matterId"],"runId":opened["runId"],"shortSummary":"索引已生成","reportBody":report}),false).unwrap();
    assert_eq!(receipt["diffSummary"]["filesChanged"], 5);
    seed.release_all_leases();
}

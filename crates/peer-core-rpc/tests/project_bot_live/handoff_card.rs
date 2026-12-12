use super::*;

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

async fn card(client: &mut LiveTestClient, ws: &str) -> Value {
    let reply = client
        .call(
            "project.bot.readConversation",
            json!({"workspaceId":ws,"view":"cards"}),
        )
        .await;
    reply["cards"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["handoff"].is_object() && c["resolvedState"] == "open")
        .unwrap_or_else(|| panic!("missing handoff {reply}"))
        .clone()
}

fn action(ws: &str, card: &Value, action: &str, id: &str) -> Value {
    json!({"workspaceId":ws,"sessionId":card["refs"]["sessionId"],"questionId":card["refs"]["questionId"],"cardId":card["cardId"],"action":action,"operationId":id,
    "expectedTargetBranch":card["handoff"]["targetBranch"],"expectedTargetTip":card["handoff"]["targetTip"]})
}

async fn start(
    home: &Path,
    endpoint: &str,
    ws: &str,
) -> (LiveTestClient, tokio::task::JoinHandle<std::io::Result<()>>) {
    let (mut client, handle) =
        spawn_live_server(home, Some(make_test_loader(endpoint.to_owned()))).await;
    client
        .call(
            "project.bot.hostConfigure",
            json!({"enabled":true,"heartbeatIntervalMs":60}),
        )
        .await;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(6);
    while !lease_path(home, ws).exists() {
        assert!(tokio::time::Instant::now() < deadline, "lease unavailable");
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    (client, handle)
}

const BRANCH: &str = "PeerAgent/settings-connection-strip-text-row-only";
const BASE: &str = "PeerAgent/rc-55-train";

fn fixture(conflict: bool) -> (TempDir, PathBuf, PathBuf, String) {
    let temp = TempDir::new().unwrap();
    let home = temp.path().join("home");
    let repo = temp.path().join("checkout");
    fs::create_dir_all(&home).unwrap();
    fs::create_dir_all(&repo).unwrap();
    init_committed_task_repo(&repo);
    let branch = BRANCH;
    git(&repo, &["branch", "-m", branch]);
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
    let seed = NativeProjectHost::new_for_surface(&home, HostSurface::Desktop, "0.1.0-test", None)
        .unwrap();
    let (entry, profile) = seed.bind_workspace(&repo, Some("Card actions")).unwrap();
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
                title: "Handoff fixture".into(),
                brief: "Update the task file".into(),
                kind: "code".into(),
                read_only: false,
                resource_tags: vec![],
                required_capabilities: vec!["local.file.write".into()],
                success_criteria: vec![SpawnCriterion {
                    id: None,
                    kind: "file_exists".into(),
                    description: "file".into(),
                    command: None,
                    path: Some("file0".into()),
                    expect: None,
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
    let mut plan = seed.supervisor().read_plan(&summary.plan_id).unwrap();
    plan["status"] = json!("completed");
    plan["delegationOrigin"]["phase"] = json!("completed");
    plan["resultAcceptance"] = json!({"acceptedAt":peer_project_agent::now_iso()});
    if conflict {
        // Legacy stopped receipt without a target. Exercise card admission and
        // cleanup independently from Git conflict collection in lifecycle tests.
        plan["deliveryHandoff"] = json!({"status":"stopped","stoppedReason":"merge_conflict","updatedAt":peer_project_agent::now_iso()});
    }
    seed.supervisor().save_plan_json(&plan).unwrap();
    seed.release_all_leases();
    drop(seed);
    (temp, home, repo, ws)
}

#[tokio::test]
async fn handoff_rpc_never_enqueues_or_runs_a_foreground_turn_and_replays_after_restart() {
    let (_temp, home, repo, ws) = fixture(false);
    let base = BASE;
    let branch = BRANCH;
    for n in 0..8 {
        fs::write(repo.join(format!("file{n}")), "dirty").unwrap();
    }
    for n in 0..3 {
        fs::write(repo.join(format!("new{n}")), "new").unwrap();
    }
    let refs = git(&repo, &["show-ref"]);
    let before = git(&repo, &["status", "--porcelain"]);
    let queue = home
        .join("project-runtime")
        .join(&ws)
        .join("input-queue.jsonl");
    let (endpoint, posts, stop) = spawn_mock_sse_queue(vec![], "typed reply").await;
    let (mut client, handle) = start(&home, &endpoint, &ws).await;
    let initial = card(&mut client, &ws).await;
    let rpc = "project.bot.actHandoffCard";
    let request = action(&ws, &initial, "merge_now", "merge");
    let mut wrong = request.clone();
    wrong["workspaceId"] = json!("different");
    assert_eq!(client.call(rpc, wrong).await["handled"], false);
    let mut wrong = request.clone();
    wrong["expectedTargetBranch"] = json!(base);
    assert_eq!(
        client.call(rpc, wrong).await["reason"],
        "HANDOFF_TARGET_MISMATCH"
    );
    let result = client.call(rpc, request.clone()).await;
    assert_eq!(
        result["stoppedReason"], "target_workspace_dirty",
        "{result}"
    );
    assert_eq!(result["targetBranch"], branch);
    assert_eq!(
        result["dirtySummary"],
        json!({"modifiedCount":8,"untrackedCount":3,"unfinishedGitOp":null})
    );
    let paused = card(&mut client, &ws).await;
    assert_eq!(
        paused["handoff"]["actions"],
        json!(["recheck_target", "defer"])
    );
    assert_eq!(paused["handoff"]["baseRef"], base);
    assert_eq!(paused["handoff"]["baseDiverged"], true);
    assert!(!paused.to_string().contains("源头"));
    assert_eq!(
        client
            .call(rpc, action(&ws, &initial, "merge_now", "stale"))
            .await["reason"],
        "STALE_HANDOFF_CARD"
    );
    assert_eq!(
        client
            .call(
                rpc,
                action(&ws, &paused, "resolve_conflict_in_task", "repair")
            )
            .await["reason"],
        "HANDOFF_ACTION_NOT_ALLOWED"
    );
    assert_eq!(
        client
            .call(rpc, action(&ws, &paused, "discard_changes", "discard"))
            .await["handled"],
        false
    );
    for answer in [
        initial["cardId"].clone(),
        paused["cardId"].clone(),
        json!("card:question:old:handoff_conflict-deadbeef"),
    ] {
        let response = client
            .call(
                "project.bot.submitInput",
                json!({"workspaceId":ws,"inputId":"legacy","text":"合回改动","answerTo":answer}),
            )
            .await;
        assert_eq!(response["reason"], "HANDOFF_ACTION_REQUIRED");
    }
    client.shutdown(handle).await;
    let (mut client, handle) = start(&home, &endpoint, &ws).await;
    let replay = client.call(rpc, request).await;
    assert_eq!(replay["replayed"], true, "{replay}");
    assert_eq!(replay["handoff"], result["handoff"]);
    let recheck = client
        .call(rpc, action(&ws, &paused, "recheck_target", "check"))
        .await;
    assert_eq!(recheck["dirtySummary"], result["dirtySummary"]);
    let refreshed = card(&mut client, &ws).await;
    assert_eq!(
        client
            .call(rpc, action(&ws, &refreshed, "defer", "later"))
            .await["status"],
        "deferred"
    );
    tokio::time::sleep(Duration::from_millis(200)).await;
    let conversation = client
        .call("project.bot.readConversation", json!({"workspaceId":ws}))
        .await;
    assert!(
        conversation["messages"]
            .as_array()
            .unwrap()
            .iter()
            .all(|m| m["role"] != "user")
    );
    assert!(!queue.exists() || fs::read(&queue).unwrap().is_empty());
    assert!(posts.lock().await.is_empty());
    assert_eq!(git(&repo, &["show-ref"]), refs);
    assert_eq!(git(&repo, &["status", "--porcelain"]), before);
    let typed = client
        .call(
            "project.bot.submitInput",
            json!({"workspaceId":ws,"inputId":"typed","text":"合回改动","surface":"desktop"}),
        )
        .await;
    assert_eq!(typed["ok"], true);
    let deadline = tokio::time::Instant::now() + Duration::from_secs(8);
    loop {
        let conv = client
            .call("project.bot.readConversation", json!({"workspaceId":ws}))
            .await;
        if conv["messages"]
            .as_array()
            .unwrap()
            .iter()
            .any(|m| m["role"] == "user" && m["content"] == "合回改动")
            && !posts.lock().await.is_empty()
        {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "typed input did not run: {conv}"
        );
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
    assert_eq!(fs::read_to_string(queue).unwrap().lines().count(), 1);
    stop.cancel();
    client.shutdown(handle).await;
}

#[tokio::test]
async fn handoff_rpc_conflict_actions_are_scoped_and_discard_requires_confirmation() {
    for (choice, status) in [
        ("discard_changes", "discarded"),
        ("handle_manually", "deferred"),
        ("resolve_conflict_in_task", "repairing"),
    ] {
        let (_temp, home, repo, ws) = fixture(true);
        let before = git(&repo, &["rev-parse", "HEAD"]);
        let (endpoint, posts, stop) = spawn_mock_sse_queue(vec![], "Worker only").await;
        let (mut client, handle) = start(&home, &endpoint, &ws).await;
        let current = card(&mut client, &ws).await;
        assert_eq!(current["handoff"]["targetBranch"], BRANCH);
        assert_eq!(
            current["handoff"]["actions"],
            json!([
                "resolve_conflict_in_task",
                "handle_manually",
                "discard_changes"
            ])
        );
        let rpc = "project.bot.actHandoffCard";
        let rejected = client
            .call(rpc, action(&ws, &current, "discard_changes", "unconfirmed"))
            .await;
        assert_eq!(rejected["reason"], "DISCARD_CONFIRMATION_REQUIRED");
        let mut request = action(&ws, &current, choice, "confirmed");
        if choice == "discard_changes" {
            request["confirmDiscard"] = json!(true);
        }
        let result = client.call(rpc, request.clone()).await;
        assert_eq!(result["status"], status, "{result}");
        assert_eq!(client.call(rpc, request).await["replayed"], true);
        tokio::time::sleep(Duration::from_millis(250)).await;
        let reply = client
            .call("project.bot.readConversation", json!({"workspaceId":ws}))
            .await;
        assert!(
            reply["messages"]
                .as_array()
                .unwrap()
                .iter()
                .all(|m| m["role"] != "user")
        );
        assert!(InputQueue::new(&home).list(&ws).unwrap().is_empty());
        assert_eq!(git(&repo, &["rev-parse", "HEAD"]), before);
        assert_eq!(git(&repo, &["status", "--porcelain"]), "");
        for post in posts.lock().await.iter() {
            assert_eq!(choice, "resolve_conflict_in_task");
            assert!(
                post.to_string().contains("用户要求解决合回问题"),
                "unexpected foreground model request"
            );
        }
        stop.cancel();
        client.shutdown(handle).await;
    }
}

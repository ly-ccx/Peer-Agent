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
        result["stoppedReason"], "target_branch_mismatch",
        "{result}"
    );
    assert_eq!(result["targetBranch"], branch);
    assert_eq!(
        result["dirtySummary"],
        json!({"trackedModified":8,"untrackedFiles":3,"modifiedCount":8,"untrackedCount":3,"unfinishedGitOp":null})
    );
    let paused = card(&mut client, &ws).await;
    assert_eq!(
        paused["handoff"]["actions"],
        json!([
            "merge_to_base_branch",
            "publish_branch_for_pr",
            "recheck_target",
            "mark_already_landed",
            "defer",
            "discard_changes"
        ])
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

async fn wait_for_repair_delivery(home: &Path, ws: &str, session: &Value) {
    // A foreground wake can follow the worker's response. Observe the host
    // consuming the terminal event instead of racing it with a fixed sleep.
    let inbox = peer_project_agent::ProjectInbox::new(home);
    let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
    loop {
        let events = inbox.list_recent(ws, 32);
        if let Some(end) = events.iter().find(|event| {
            event["kind"] == "session_ended"
                && event["sessionId"] == *session
                && event["payload"]["followUpEpoch"] == 1
        }) {
            assert_eq!(end["payload"]["status"], "completed", "{end}");
            if inbox.read_cursor(ws).seq >= end["seq"].as_u64().unwrap() {
                return;
            }
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "repair not consumed: {events:?}"
        );
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

fn assert_repair_request(post: &Value, session: &Value, target: &str, home: &Path) {
    let system = post["messages"][0]["content"].as_str().unwrap();
    assert_eq!(post["messages"][0]["role"], "system");
    let contract = system
        .split("```json\n")
        .skip(1)
        .filter_map(|block| serde_json::from_str::<Value>(block.split_once("\n```")?.0).ok())
        .find(|facts| facts["sessionId"] == *session)
        .expect("unexpected foreground model request");
    assert_eq!(contract["followUpEpoch"], 1);
    let instruction = contract["followUpPrompt"].as_str().unwrap();
    assert!(instruction.contains("用户要求解决合回问题"));
    assert!(instruction.contains(target));
    let workspace = system
        .lines()
        .find_map(|line| line.strip_prefix("Current workspace: "))
        .unwrap();
    assert!(
        fs::canonicalize(workspace)
            .unwrap()
            .starts_with(fs::canonicalize(home.join("goal-plans/worktrees")).unwrap())
    );
    let tools: Vec<_> = post["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|tool| tool["function"]["name"].as_str().unwrap())
        .collect();
    assert!(tools.contains(&"commit_task_changes"));
    assert!(
        tools.iter().all(|name| matches!(
            *name,
            "read_file"
                | "list_files"
                | "search_files"
                | "write_file"
                | "edit_file"
                | "git_query"
                | "read_tool_result"
                | "commit_task_changes"
                | "request_parent_input"
                | "notify_parent"
        )),
        "unexpected repair tools: {tools:?}"
    );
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
                "discard_changes",
                "publish_branch_for_pr",
                "mark_already_landed"
            ])
        );
        let rpc = "project.bot.actHandoffCard";
        let rejected = client
            .call(rpc, action(&ws, &current, "discard_changes", "unconfirmed"))
            .await;
        assert_eq!(rejected["reason"], "DISCARD_CONFIRMATION_REQUIRED");
        assert!(posts.lock().await.is_empty());
        let mut request = action(&ws, &current, choice, "confirmed");
        if choice == "discard_changes" {
            request["confirmDiscard"] = json!(true);
        }
        let result = client.call(rpc, request.clone()).await;
        assert_eq!(result["status"], status, "{result}");
        assert_eq!(client.call(rpc, request).await["replayed"], true);
        let session = &current["refs"]["sessionId"];
        if choice == "resolve_conflict_in_task" {
            wait_for_repair_delivery(&home, &ws, session).await;
        }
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
        assert!(
            peer_project_agent::InputQueue::new(&home)
                .list(&ws)
                .unwrap()
                .is_empty()
        );
        assert_eq!(git(&repo, &["rev-parse", "HEAD"]), before);
        assert_eq!(git(&repo, &["status", "--porcelain"]), "");
        client.shutdown(handle).await;
        stop.cancel();
        let posts = posts.lock().await;
        if choice == "resolve_conflict_in_task" {
            assert_eq!(posts.len(), 1, "expected only the repair worker");
            assert_repair_request(&posts[0], session, &before, &home);
        } else {
            assert!(posts.is_empty(), "unexpected model request for {choice}");
        }
    }
}

fn candidate(home: &Path, repo: &Path, ws: &str) -> (PathBuf, String, String, PathBuf) {
    let bare = home.join("origin.git");
    git(repo, &["init", "--bare", bare.to_str().unwrap()]);
    git(repo, &["remote", "add", "origin", bare.to_str().unwrap()]);
    git(repo, &["push", "origin", BASE]);
    let seed =
        NativeProjectHost::new_for_surface(home, HostSurface::Desktop, "0.1.0-test", None).unwrap();
    seed.ensure_lease(ws).unwrap();
    let supervisor = seed.supervisor();
    let tree_root = home.join("goal-plans/worktrees");
    let id = fs::read_dir(tree_root)
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .file_name()
        .into_string()
        .unwrap();
    let mut plan = supervisor.read_plan(&id).unwrap();
    let binding = &mut plan["deliveryBinding"];
    binding["baseRef"] = json!(format!("origin/{BASE}"));
    let tree = PathBuf::from(binding["worktreePath"].as_str().unwrap());
    let branch = binding["branch"].as_str().unwrap().to_owned();
    fs::write(tree.join("file0"), "worker").unwrap();
    fs::write(tree.join(".gitignore"), "/cache/\n").unwrap();
    git(&tree, &["add", "."]);
    git(&tree, &["commit", "-m", "task change"]);
    let head = git(&tree, &["rev-parse", "HEAD"]);
    plan["successCriteria"] =
        json!([{"id":"scope","kind":"file-contains","path":"file0","expect":"worker"}]);
    supervisor.review_handoff_fixture(&mut plan);
    seed.release_all_leases();
    (tree, branch, head, bare)
}

async fn perform(
    client: &mut LiveTestClient,
    ws: &str,
    current: &Value,
    action_name: &str,
    id: &str,
    cleanup: Option<bool>,
) -> Value {
    let mut params = action(ws, current, action_name, id);
    if let Some(clean) = cleanup {
        params["cleanupWorktree"] = json!(clean)
    }
    let rpc = "project.bot.actHandoffCard";
    let result = client.call(rpc, params.clone()).await;
    let replay = client.call(rpc, params).await;
    assert_eq!(replay["replayed"], true, "{result} / {replay}");
    assert_eq!(replay["status"], result["status"]);
    result
}

#[tokio::test]
async fn handoff_rpc_base_merge_closure_and_explicit_publication() {
    for mode in [
        "merge",
        "conflict",
        "busy",
        "ancestor",
        "cherry",
        "publish",
        "dirty",
        "missing",
        "remote-only",
        "rejected",
        "clean",
        "detached",
        "manual",
    ] {
        let (_temp, home, repo, ws) = fixture(false);
        let (tree, branch, head, bare) = candidate(&home, &repo, &ws);
        let other = home.join("other");
        if matches!(mode, "conflict" | "busy" | "cherry" | "ancestor") {
            git(&repo, &["worktree", "add", other.to_str().unwrap(), BASE]);
            match mode {
                "busy" | "conflict" => {
                    fs::write(other.join("file0"), "local").unwrap();
                    if mode == "conflict" {
                        git(&other, &["commit", "-am", "conflicting change"]);
                    }
                }
                "ancestor" => {
                    git(&other, &["merge", "--ff-only", &head]);
                }
                _ => {
                    git(&other, &["commit", "--allow-empty", "-m", "train advances"]);
                    git(&other, &["cherry-pick", &head]);
                    assert_ne!(git(&other, &["rev-parse", "HEAD"]), head);
                }
            }
            if mode != "busy" {
                git(&other, &["push", "origin", BASE]);
                git(&repo, &["fetch", "origin"]);
                git(&repo, &["worktree", "remove", other.to_str().unwrap()]);
            }
        }
        if mode == "remote-only" {
            git(&repo, &["branch", "-D", BASE]);
        }
        if mode == "missing" {
            git(&repo, &["remote", "remove", "origin"]);
        }
        if mode == "rejected" {
            git(
                &repo,
                &["push", "origin", &format!("{BRANCH}:refs/heads/{branch}")],
            );
        }
        if mode == "detached" {
            git(&repo, &["switch", "--detach"]);
        }
        let remote = git(&bare, &["show-ref"]);
        for i in 0..8 {
            fs::write(repo.join(format!("file{i}")), format!("modified {i}")).unwrap();
        }
        for i in 0..3 {
            fs::write(repo.join(format!("new{i}")), format!("extra {i}")).unwrap();
        }
        if mode == "clean" {
            for i in 0..8 {
                fs::write(repo.join(format!("file{i}")), "clean").unwrap();
            }
            for i in 0..3 {
                fs::remove_file(repo.join(format!("new{i}"))).unwrap();
            }
        }
        let (endpoint, posts, stop) = spawn_mock_sse_queue(vec![], "no chat").await;
        let (mut client, server) = start(&home, &endpoint, &ws).await;
        let mut current = card(&mut client, &ws).await;
        let h = &current["handoff"];
        assert_eq!(h["branchMismatch"], true, "{mode} {h}");
        if mode == "clean" {
            assert!(h["dirtySummary"].is_null());
        } else {
            assert_eq!(h["dirtySummary"]["trackedModified"], 8);
            assert_eq!(h["dirtySummary"]["untrackedFiles"], 3);
        }
        match mode {
            "ancestor" | "cherry" | "dirty" | "manual" => {
                if matches!(mode, "ancestor" | "cherry") {
                    assert_eq!(h["status"], "already_landed", "{h}");
                    assert_eq!(h["alreadyLandedOn"]["ref"], format!("origin/{BASE}"));
                    assert_eq!(
                        h["alreadyLandedOn"]["matchKind"],
                        if mode == "ancestor" {
                            "ancestor"
                        } else {
                            "patch_equivalent"
                        }
                    );
                }
                fs::create_dir(tree.join("cache")).unwrap();
                fs::write(tree.join("cache/object"), "ignored").unwrap();
                if mode == "dirty" {
                    fs::write(tree.join("source"), "keep").unwrap();
                    let blocked = perform(
                        &mut client,
                        &ws,
                        &current,
                        "mark_already_landed",
                        "unsafe",
                        Some(true),
                    )
                    .await;
                    assert_eq!(
                        blocked["reason"], "worktree_has_uncommitted_changes",
                        "{blocked}"
                    );
                    assert_eq!(fs::read_to_string(tree.join("source")).unwrap(), "keep");
                }
                let cleanup = matches!(mode, "ancestor" | "cherry");
                let done = perform(
                    &mut client,
                    &ws,
                    &current,
                    "mark_already_landed",
                    "close",
                    cleanup.then_some(true),
                )
                .await;
                assert_eq!(done["status"], "closed_external", "{done}");
                assert_eq!(done["worktreeCleaned"], cleanup);
                assert_ne!(tree.exists(), cleanup);
                let read = client
                    .call(
                        "project.bot.readConversation",
                        json!({"workspaceId":ws,"view":"cards"}),
                    )
                    .await;
                assert!(
                    read["cards"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .all(|c| !c["handoff"].is_object()),
                    "{read}"
                );
                let detail = client
                    .call(
                        "project.bot.getSession",
                        json!({"sessionId":current["refs"]["sessionId"], "detail":"report"}),
                    )
                    .await;
                let receipt = &detail["session"]["deliveryBinding"]["deliveryHandoff"];
                assert_eq!(receipt["status"], "closed_external", "{detail}");
                assert_eq!(receipt["worktreeCleaned"], cleanup);
                assert!(receipt["updatedAt"].is_string());
                for field in ["landedRef", "landedCommit", "matchKind", "updatedAt"] {
                    assert_eq!(receipt[field], done[field], "{field}");
                }
                if cleanup {
                    assert_eq!(done["landedRef"], format!("origin/{BASE}"));
                    assert_eq!(done["landedCommit"], h["alreadyLandedOn"]["commit"]);
                    assert_eq!(done["matchKind"], h["alreadyLandedOn"]["matchKind"]);
                }
            }
            "publish" | "missing" | "rejected" => {
                let done = perform(
                    &mut client,
                    &ws,
                    &current,
                    "publish_branch_for_pr",
                    "publish",
                    None,
                )
                .await;
                if mode != "publish" {
                    assert_eq!(
                        done["reason"],
                        if mode == "missing" {
                            "publish_remote_missing"
                        } else {
                            "publish_push_failed"
                        },
                        "{done}"
                    );
                    assert_eq!(card(&mut client, &ws).await["cardId"], current["cardId"]);
                } else {
                    assert_eq!(done["status"], "published_branch", "{done}");
                    assert_eq!(git(&bare, &["rev-parse", &branch]), head);
                    assert!(git(&bare, &["show-ref"]).contains(&remote));
                    assert_eq!(git(&bare, &["show-ref"]).lines().count(), 2);
                }
            }
            _ => {
                if matches!(mode, "merge" | "clean" | "detached") {
                    let paused =
                        perform(&mut client, &ws, &current, "merge_now", "wrong", None).await;
                    assert_eq!(paused["stoppedReason"], "target_branch_mismatch");
                    current = card(&mut client, &ws).await;
                }
                let before = git(&repo, &["worktree", "list", "--porcelain"]);
                let done = perform(
                    &mut client,
                    &ws,
                    &current,
                    "merge_to_base_branch",
                    "base",
                    None,
                )
                .await;
                if mode == "busy" {
                    assert_eq!(done["reason"], "base_branch_checked_out_dirty", "{done}");
                    assert_eq!(fs::read_to_string(other.join("file0")).unwrap(), "local");
                } else if mode == "conflict" {
                    assert_eq!(done["reason"], "merge_conflict", "{done}");
                    assert_eq!(done["conflictFiles"], json!(["file0"]));
                    assert_eq!(done["targetBranch"], BASE);
                } else {
                    assert_eq!(done["status"], "delivered", "{done}");
                    assert_eq!(done["deliveryMode"], "isolated_base_worktree");
                    assert_eq!(git(&repo, &["rev-parse", BASE]), head);
                }
                assert_eq!(git(&repo, &["worktree", "list", "--porcelain"]), before);
            }
        }
        if mode != "publish" {
            assert_eq!(git(&bare, &["show-ref"]), remote);
        }
        if mode == "clean" {
            assert_eq!(git(&repo, &["status", "--porcelain"]), "");
        } else {
            for i in 0..8 {
                assert_eq!(
                    fs::read(repo.join(format!("file{i}"))).unwrap(),
                    format!("modified {i}").as_bytes()
                );
            }
            for i in 0..3 {
                assert_eq!(
                    fs::read(repo.join(format!("new{i}"))).unwrap(),
                    format!("extra {i}").as_bytes()
                );
            }
        }
        assert_eq!(
            git(&repo, &["branch", "--show-current"]),
            if mode == "detached" { "" } else { BRANCH }
        );
        assert!(posts.lock().await.is_empty());
        assert!(
            peer_project_agent::InputQueue::new(&home)
                .list(&ws)
                .unwrap()
                .is_empty()
        );
        stop.cancel();
        client.shutdown(server).await;
    }
}

fn attach_matter_to_conflict_fixture(
    home: &Path,
    ws: &str,
    matter_state: &str,
    extra_live_writer: bool,
) -> (String, String, String) {
    let seed =
        NativeProjectHost::new_for_surface(home, HostSurface::Desktop, "0.1.0-test", None).unwrap();
    let supervisor = seed.supervisor();
    let mut plan = supervisor.list_workspace_plans(ws).pop().unwrap();
    let plan_id = plan["planId"].as_str().unwrap().to_owned();
    let session_id = plan["delegationOrigin"]["sessionId"]
        .as_str()
        .unwrap()
        .to_owned();

    let service = peer_project_agent::matter::MatterService::new(home);
    let opened = service
        .create_user(
            ws,
            &format!("create-rpc-handoff-matter-{matter_state}-{extra_live_writer}"),
            serde_json::from_value(json!({
                "title": "RPC handoff matter",
                "goal": "Verify live handoff card repair with Matter lifecycle",
                "doneMeans": "Verified",
            }))
            .unwrap(),
        )
        .unwrap();
    let matter_id = opened.receipt["matterId"].as_str().unwrap().to_owned();
    let brief_revision = opened.receipt["briefRevision"].as_u64().unwrap();

    plan["delegationOrigin"]["matterId"] = json!(&matter_id);
    plan["delegationOrigin"]["matterBriefRevision"] = json!(brief_revision);
    plan["delegationOrigin"]["matterExecutionMode"] = json!("write");
    supervisor.save_plan_json(&plan).unwrap();

    let store = peer_store::matter::MatterStore::new(home);
    store
        .write(ws, |tx| -> peer_store::matter::MatterStoreResult<()> {
            tx.link_run(
                &matter_id,
                &session_id,
                0,
                &json!({
                    "sessionId": session_id,
                    "followUpEpoch": 0,
                    "workspaceId": ws,
                    "planId": plan_id,
                    "role": "worker",
                    "executionMode": "write",
                    "state": "settled",
                    "hostStatus": "accepted",
                    // Epoch 0 was already accepted. Recovery must not rediscover it
                    // as a new acceptance and send a foreground Matter wake.
                    "acceptance": plan["resultAcceptance"],
                    "resultRevision": plan["resultAcceptance"].get("resultRevision").unwrap_or(&plan["updatedAt"]),
                    "git": { "isolation": "worktree" },
                    "briefRevision": brief_revision,
                }),
            )?;
            if extra_live_writer {
                tx.link_run(
                    &matter_id,
                    "other-live-writer",
                    0,
                    &json!({
                        "sessionId": "other-live-writer",
                        "followUpEpoch": 0,
                        "workspaceId": ws,
                        "planId": "plan-other-live-writer",
                        "role": "worker",
                        "executionMode": "write",
                        "state": "running",
                        "hostStatus": "running",
                        "git": { "isolation": "worktree" },
                        "briefRevision": brief_revision,
                    }),
                )?;
            }
            if matter_state == "delivered" {
                let mut doc = tx.get(&matter_id)?;
                let versions = peer_store::matter::MatterVersions {
                    revision: doc["revision"].as_u64().unwrap_or_default(),
                    brief_revision: doc["briefRevision"].as_u64(),
                };
                doc["status"] = json!("delivered");
                doc["lifecycleState"] = json!("done");
                doc["revision"] = json!(versions.revision + 1);
                tx.replace(&matter_id, versions, &doc)?;
            }
            tx.cancel_pending_notices(&matter_id)?;
            Ok(())
        })
        .unwrap();
    drop(seed);
    (matter_id, plan_id, session_id)
}

#[tokio::test]
async fn handoff_rpc_terminal_matter_blocks_repair_without_spawning_worker() {
    let (_temp, home, _repo, ws) = fixture(true);
    let (_matter_id, plan_id, _session_id) =
        attach_matter_to_conflict_fixture(&home, &ws, "delivered", false);
    let (endpoint, posts, stop) = spawn_mock_sse_queue(vec![], "Should never spawn").await;
    let (mut client, handle) = start(&home, &endpoint, &ws).await;

    let current = card(&mut client, &ws).await;
    let actions = current["handoff"]["actions"].as_array().unwrap();
    assert!(
        !actions.contains(&json!("resolve_conflict_in_task")),
        "terminal matter card must omit resolve_conflict_in_task: {current}"
    );
    assert!(actions.contains(&json!("handle_manually")));

    let rpc = "project.bot.actHandoffCard";
    let rejected = client
        .call(
            rpc,
            action(&ws, &current, "resolve_conflict_in_task", "terminal-repair"),
        )
        .await;
    assert_eq!(rejected["ok"], false, "{rejected}");
    assert_eq!(rejected["status"], "rejected", "{rejected}");
    assert_eq!(rejected["reason"], "MATTER_NOT_ACTIVE", "{rejected}");

    tokio::time::sleep(Duration::from_millis(200)).await;
    client.shutdown(handle).await;
    stop.cancel();

    assert!(
        posts.lock().await.is_empty(),
        "rejected repair must never spawn a worker"
    );
    let host = NativeProjectHost::new_for_surface(&home, HostSurface::Desktop, "0.1.0-test", None)
        .unwrap();
    let plan = host.supervisor().read_plan(&plan_id).unwrap();
    assert_eq!(plan["status"], "completed");
    assert_eq!(plan["delegationOrigin"]["phase"], "completed");
    assert_eq!(
        plan["delegationOrigin"]["followUpEpoch"]
            .as_u64()
            .unwrap_or(0),
        0
    );
    assert!(plan["handoffRepair"].is_null());
}

#[tokio::test]
async fn handoff_rpc_active_matter_repair_spawns_worker_only_when_promoted() {
    // Case A: Active Matter with no conflicting writer -> registers epoch 1, promotes to running, and spawns worker.
    {
        let (_temp, home, repo, ws) = fixture(true);
        let before = git(&repo, &["rev-parse", "HEAD"]);
        let (matter_id, _plan_id, session_id) =
            attach_matter_to_conflict_fixture(&home, &ws, "active", false);
        let (endpoint, posts, stop) = spawn_mock_sse_queue(vec![], "Active matter repair").await;
        let (mut client, handle) = start(&home, &endpoint, &ws).await;

        let current = card(&mut client, &ws).await;
        assert!(
            current["handoff"]["actions"]
                .as_array()
                .unwrap()
                .contains(&json!("resolve_conflict_in_task")),
            "active matter card should allow resolve_conflict_in_task: {current}"
        );
        let rpc = "project.bot.actHandoffCard";
        let result = client
            .call(
                rpc,
                action(&ws, &current, "resolve_conflict_in_task", "active-repair"),
            )
            .await;
        assert_eq!(result["status"], "repairing", "{result}");
        assert_eq!(result["promoted"], true, "{result}");

        wait_for_repair_delivery(&home, &ws, &json!(&session_id)).await;
        client.shutdown(handle).await;
        stop.cancel();

        let posts = posts.lock().await;
        let worker_posts: Vec<_> = posts
            .iter()
            .filter(|post| {
                post["messages"][0]["content"]
                    .as_str()
                    .is_some_and(|system| system.contains(&session_id))
            })
            .collect();
        assert_eq!(
            worker_posts.len(),
            1,
            "expected promoted repair worker to run once (all posts: {})",
            posts.len()
        );
        assert_repair_request(worker_posts[0], &json!(&session_id), &before, &home);
        let store = peer_store::matter::MatterStore::new(&home);
        let epoch1 = store
            .read(&ws, |r| r.unwrap().run(&matter_id, &session_id, 1))
            .unwrap();
        assert_eq!(epoch1["followUpEpoch"], 1);
    }

    // Case B: Active Matter with another live writer -> registers epoch 1 as queued, does NOT promote, and handle_handoff_card does NOT spawn worker.
    {
        let (_temp, home, _repo, ws) = fixture(true);
        let (matter_id, plan_id, session_id) =
            attach_matter_to_conflict_fixture(&home, &ws, "active", true);
        let (endpoint, posts, stop) =
            spawn_mock_sse_queue(vec![], "Must not spawn while queued").await;
        let (mut client, handle) = start(&home, &endpoint, &ws).await;

        let current = card(&mut client, &ws).await;
        let rpc = "project.bot.actHandoffCard";
        let result = client
            .call(
                rpc,
                action(&ws, &current, "resolve_conflict_in_task", "queued-repair"),
            )
            .await;
        assert_eq!(result["status"], "repairing", "{result}");
        assert_eq!(result["promoted"], false, "{result}");

        tokio::time::sleep(Duration::from_millis(250)).await;
        client.shutdown(handle).await;
        stop.cancel();

        assert!(
            posts.lock().await.is_empty(),
            "handle_handoff_card must not spawn worker when promote_queued did not advance to running"
        );
        let host =
            NativeProjectHost::new_for_surface(&home, HostSurface::Desktop, "0.1.0-test", None)
                .unwrap();
        let plan = host.supervisor().read_plan(&plan_id).unwrap();
        assert_eq!(plan["delegationOrigin"]["phase"], "queued");
        assert_eq!(plan["delegationOrigin"]["followUpEpoch"], 1);
        let store = peer_store::matter::MatterStore::new(&home);
        let epoch1 = store
            .read(&ws, |r| r.unwrap().run(&matter_id, &session_id, 1))
            .unwrap();
        assert_eq!(epoch1["state"], "queued");
    }
}

//! Round 28 regressions over the actual peer-native daemon and JSON CLI.
use super::*;
use std::fs;

#[test]
fn adr160_large_project_search_keeps_conversation_and_partial_files() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("data");
    let root = dir.path().join("multi");
    for sub in [
        "a/.git",
        "b/.git",
        "a/node_modules",
        "a/target",
        "a/dist",
        "a/dist-electron",
        "a/ignored",
        "b/src",
    ] {
        fs::create_dir_all(root.join(sub)).unwrap();
    }
    let host = NativeProjectHost::new(&home, "test", None).unwrap();
    let (entry, profile) = host.bind_workspace(&root, Some("Search")).unwrap();
    let chat = profile.agent_conversation_id.unwrap();
    host.close();
    drop(host);
    let messages = home.join("conversations");
    fs::create_dir_all(&messages).unwrap();
    let stamp = "2026-12-01T01:00:00.000Z";
    fs::write(
        messages.join("index.jsonl"),
        format!("{}\n", json!({"id":chat,"title":"Test","createdAt":stamp})),
    )
    .unwrap();
    fs::write(messages.join(format!("{chat}.jsonl")),format!("{}\n{}\n",json!({"id":"needle","role":"assistant","kind":"agent_reply","content":"BotProcess in chat","createdAt":stamp}),json!({"id":"last","role":"assistant","kind":"agent_reply","content":"Finished","createdAt":stamp}))).unwrap();
    for file in [
        "a/.env",
        "a/id_rsa",
        "a/id_ed25519",
        "a/secret.pem",
        "a/.git/config",
        "a/node_modules/x",
        "a/target/x",
        "a/dist/x",
        "a/dist-electron/x",
        "a/ignored/x",
        "a/private.txt",
    ] {
        fs::write(root.join(file), "BotProcess secret").unwrap();
    }
    fs::write(root.join("a/.gitignore"), "/ignored/\nprivate.txt\n").unwrap();
    fs::write(root.join("a/match.rs"), "struct BotProcess;").unwrap();
    let filler = root.join("b/src");
    for n in 0..16_385 {
        fs::write(filler.join(n.to_string()), []).unwrap();
    }
    let _daemon = start_daemon(&home);
    for scope in ["conversations", "files", "all"] {
        let command = format!(
            "search BotProcess --scope {scope} --limit 3 --workspace {}",
            entry.workspace_id
        );
        let response = control(&home, &root, &command, Value::Null, 0);
        let data = &response["data"];
        eprintln!("project_search {scope} {data}");
        assert!(response.to_string().len() <= 48 * 1024);
        assert_eq!(data["scope"], scope);
        assert_eq!(data["filesTruncated"], scope != "conversations");
        assert_eq!(
            data["fileCollectionLimit"],
            if scope == "conversations" { 0 } else { 16384 }
        );
        assert_eq!(data["filesScanned"] == 0, scope == "conversations");
        assert_eq!(data["hits"], data["items"]);
        let items = data["items"].as_array().unwrap();
        assert_eq!(
            items.iter().any(|v| v["kind"] == "message"),
            scope != "files"
        );
        assert_eq!(
            items.iter().any(|v| v["kind"] == "file"
                && Path::new(v["path"].as_str().unwrap()) == Path::new("a/match.rs")),
            scope != "conversations"
        );
        assert!(!data.to_string().contains("secret"));
    }
    let page = control(&home, &root, "search BotProcess --limit 1", Value::Null, 0);
    let cursor = page["data"]["nextCursor"].as_str().unwrap();
    let second = control(
        &home,
        &root,
        &format!("search BotProcess --limit 1 --cursor {cursor}"),
        Value::Null,
        0,
    );
    assert_ne!(page["data"]["items"], second["data"]["items"]);
    assert_eq!(second["data"]["items"], second["data"]["hits"]);
}

#[test]
fn adr160_host_leases_and_broadcast() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let a = dir.path().join("a");
    let b = dir.path().join("b");
    let host = NativeProjectHost::new(&home, "test", None).unwrap();
    for root in [&a, &b] {
        fs::create_dir(root).unwrap();
    }
    let (one, _) = host.bind_workspace(&a, Some("One")).unwrap();
    let (two, _) = host.bind_workspace(&b, Some("Two")).unwrap();
    host.close();
    drop(host);
    let _daemon = start_daemon(&home);
    let run = |cmd: &str, body, exit| control(&home, &a, cmd, body, exit);
    let lease = run(
        "host lease request --input -",
        json!({"resource":"gpu_exclusive","ttl_ms":60000}),
        0,
    );
    eprintln!("host_lease_request {lease}");
    let data = &lease["data"];
    assert_eq!(data["holderBotId"], one.workspace_id);
    let release = json!({"lease_id":data["leaseId"],"fencing_token":data["fencingToken"]});
    let status = run(
        "host lease status --input -",
        json!({"resource":"gpu_exclusive"}),
        0,
    );
    assert_eq!(status["data"]["leases"][0]["leaseId"], data["leaseId"]);
    eprintln!("host_lease_status {status}");
    control(
        &home,
        &b,
        "host lease release --input -",
        release.clone(),
        4,
    );
    let freed = run("host lease release --input -", release, 0);
    assert_eq!(freed["data"]["released"], true);
    eprintln!("host_lease_release {freed}");
    assert_eq!(
        run("host lease status", Value::Null, 0)["data"]["leases"],
        json!([])
    );
    let result = run(
        "bus broadcast --input -",
        json!({"topic":"host.env.changed","requested_action":"inform_only","title":"Refresh","summary":"Build finished","severity":"advisory","target_filter":{"include_bot_ids":[two.workspace_id]},"expects_reply":false}),
        0,
    );
    eprintln!("bus_broadcast {result}");
    assert_eq!(result["data"]["recipients"], 1);
    assert_eq!(result["data"]["sourceOrigin"], "host_broadcast");
    // Broadcast delivery can be held in the host coalescing window.
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let inbox = control(&home, &b, "mail inbox", Value::Null, 0);
        let items = inbox["data"]["items"].as_array().unwrap();
        if let Some(item) = items
            .iter()
            .find(|row| row["correlationId"] == result["data"]["correlationId"])
        {
            assert_eq!(item["sourceOrigin"], "host_broadcast");
            assert_eq!(item["sender"]["botId"], one.workspace_id);
            let issuer = item["sender"]["runId"].as_str().unwrap();
            assert!(uuid::Uuid::parse_str(issuer).is_ok());
            eprintln!("bus_broadcast recipient {item}");
            break;
        }
        assert!(Instant::now() < deadline, "{inbox}");
        std::thread::sleep(Duration::from_millis(100));
    }
}

#[test]
fn adr160_spec_revision_and_runtime_aliases() {
    for key in ["instance_id", "instanceId"] {
        let (_temp, home, root) = workbench_repo();
        let host = NativeProjectHost::new(&home, "test", None).unwrap();
        let (entry, _) = host.bind_workspace(&root, Some("Dispatch")).unwrap();
        host.close();
        drop(host);
        let pending = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let _daemon = daemon_with_model(
            &home,
            Some(format!("http://{}/v1", pending.local_addr().unwrap())),
        );
        let run = |cmd: &str, body, exit| control(&home, &root, cmd, body, exit);
        let brief = json!({"title":"Test","goal":"Read the updated specification","doneMeans":"Report results"});
        let created = run("matter create --input -", json!({"brief":brief}), 0);
        eprintln!("matter_create {created}");
        let id = created["data"]["matterId"].as_str().unwrap();
        let service = MatterService::new(&home);
        let read = |id: &str| {
            service
                .matter_read(
                    &entry.workspace_id,
                    &json!({"matterId":id,"includeSpec":true}),
                )
                .unwrap()["specContent"]
                .clone()
        };
        assert_eq!(created["data"]["specRef"], "spec/v1.md");
        assert!(read(id).as_str().unwrap().contains("Read the updated"));
        let text = "Final specification.\nUTF-8 修订\n";
        let input = json!({"spec_body":text,"expected_revision":1});
        let cmd = format!("matter spec-write {id} --input - --idempotency-key edit");
        let edited = run(&cmd, input.clone(), 0);
        eprintln!("matter_spec_write {edited}");
        assert_eq!(edited["data"]["specRef"], "spec/v2.md");
        assert_eq!(edited["data"]["bytes"], text.len());
        assert_eq!(read(id), text);
        assert_eq!(run(&cmd, input.clone(), 0)["data"]["replayed"], true);
        assert_eq!(
            run(&format!("matter spec-write {id} --input -"), input, 3)["code"],
            "VERSION_CONFLICT"
        );
        let full = run(
            "matter create --input -",
            json!({"brief":brief,"specBody":text}),
            0,
        );
        assert_eq!(read(full["data"]["matterId"].as_str().unwrap()), text);
        run(
            "matter cancel #2 --expected-version 1 --input -",
            json!({"reason":"done"}),
            0,
        );
        assert_eq!(
            run(
                "matter spec-write #2 --input -",
                json!({"spec_body":"new"}),
                3
            )["code"],
            "ALREADY_TERMINAL"
        );
        let started = run(
            &format!("worker start --matter {id} --expected-version 2 --input -"),
            json!({"specRef":edited["data"]["specRef"],"runtimeSpec":{(key):"peer-builtin"}}),
            0,
        );
        eprintln!("worker_start {key} {started}");
        assert!(started["data"]["worker"]["runId"].is_string());
        assert_eq!(read(id), text);
    }
}

#[cfg(feature = "test-fixtures")]
#[test]
fn adr160_dirty_handoff_uses_only_the_reviewed_task_tree() {
    fn git(repo: &Path, args: &[&str]) -> String {
        let output = Command::new("git")
            .args(args)
            .current_dir(repo)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{args:?} {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout).unwrap().trim().into()
    }
    for mode in [
        "merge_to_base_branch",
        "mark_already_landed",
        "retain_landed",
        "publish_branch_for_pr",
        "non_fast_forward",
    ] {
        let (_temp, home, root) = workbench_repo();
        fs::create_dir_all(&home).unwrap();
        let bare = home.join("origin.git");
        git(&root, &["config", "user.name", "Peer Test"]);
        git(&root, &["config", "user.email", "peer@example.test"]);
        git(&root, &["config", "commit.gpgsign", "false"]);
        git(&root, &["init", "--bare", bare.to_str().unwrap()]);
        git(&root, &["remote", "add", "origin", bare.to_str().unwrap()]);
        git(&root, &["push", "origin", "main"]);
        git(&root, &["switch", "-c", "old"]);
        git(&root, &["commit", "--allow-empty", "-m", "unrelated"]);
        let host = NativeProjectHost::new(&home, "test", Some(2)).unwrap();
        let (entry, profile) = host.bind_workspace(&root, Some("Handoff")).unwrap();
        let ws = entry.workspace_id;
        host.ensure_lease(&ws).unwrap();
        let parent = host.logical_main(&profile).unwrap();
        let sup = host.supervisor();
        let service = MatterService::new(&home);
        let opened = service
            .dispatch_supervised(
                sup,
                &peer_project_agent::matter::LiveDispatch {
                    scope: &ws,
                    workspace: &root,
                    conversation_id: &parent,
                    anchors: &["anchor".to_owned()],
                    holds_lease: true,
                },
                &json!({
                    "operationId": "dispatch-dirty-handoff",
                    "title": "Handoff",
                    "goal": "Verify branch",
                    "doneMeans": ["Deliver"],
                    "specBody": "Verify branch delivery.",
                    "deliveryContract": "code_patch",
                    "workspaceMode": "worktree",
                    "isolation": "worktree",
                    "baseRef": "origin/main",
                }),
            )
            .unwrap();
        let id = opened["matterId"].as_str().unwrap();
        let session_id = opened["runId"].as_str().unwrap();
        let mut plan = sup.find_plan_by_session(&ws, session_id).unwrap();
        let tree =
            std::path::PathBuf::from(plan["deliveryBinding"]["worktreePath"].as_str().unwrap());
        let branch = plan["deliveryBinding"]["branch"]
            .as_str()
            .unwrap()
            .to_owned();
        fs::write(tree.join("file"), "worker").unwrap();
        git(&tree, &["commit", "-am", "task"]);
        let head = git(&tree, &["rev-parse", "HEAD"]);
        plan["successCriteria"] =
            json!([{"id":"scope","kind":"file-contains","path":"file","expect":"worker"}]);
        sup.review_handoff_fixture(&mut plan);
        if matches!(mode, "mark_already_landed" | "retain_landed") {
            git(&root, &["branch", "-f", "main", &head]);
            git(&root, &["push", "origin", "main"]);
        }
        if mode == "non_fast_forward" {
            git(
                &root,
                &["push", "origin", &format!("old:refs/heads/{branch}")],
            );
        }
        host.close();
        drop(host);
        fs::write(root.join("file"), b"local edit\n").unwrap();
        fs::write(root.join("new"), b"local bytes\x00").unwrap();
        let snapshot = || {
            (
                git(&root, &["rev-parse", "HEAD"]),
                git(&root, &["diff", "--binary"]),
                fs::read(root.join("file")).unwrap(),
                fs::read(root.join("new")).unwrap(),
                git(&root, &["branch", "--show-current"]),
            )
        };
        let before = snapshot();
        let _daemon = start_daemon(&home);
        let cli = |cmd: &str, body, exit| control(&home, &root, cmd, body, exit);
        let cmd = format!("worktree handoff-resolve --matter {id} --input -");
        let listing = cli("worktree list", Value::Null, 0);
        let tree_id = listing["data"]["items"][0]["worktreeId"].as_str().unwrap();
        let shown = cli(&format!("worktree show {tree_id}"), Value::Null, 0);
        let status = &shown["data"]["worktree"]["handoff"];
        assert_eq!(status["targetBranch"], "old", "{shown}");
        assert_eq!(status["baseBranch"], "main");
        let check = cli(&cmd, json!({"action":"recheck"}), 0);
        eprintln!("{mode} recheck {check}");
        assert_eq!(check["data"]["handoff"]["branchMismatch"], true);
        assert_eq!(
            check["data"]["handoff"]["alreadyLanded"],
            matches!(mode, "mark_already_landed" | "retain_landed")
        );
        let args = match mode {
            "retain_landed" => json!({"action":"mark_already_landed"}),
            "mark_already_landed" => {
                fs::write(tree.join("dirty.rs"), "uncommitted").unwrap();
                let request = json!({"action":mode,"cleanup_worktree":true});
                let rejected = cli(&cmd, request.clone(), 3);
                assert_eq!(
                    rejected["details"]["causeCode"], "worktree_has_uncommitted_changes",
                    "{rejected}"
                );
                fs::remove_file(tree.join("dirty.rs")).unwrap();
                request
            }
            "non_fast_forward" | "publish_branch_for_pr" => {
                json!({"action":"publish_branch_for_pr","remote":"origin"})
            }
            _ => json!({"action":mode}),
        };
        let cmd = format!("{cmd} --idempotency-key resolve");
        let result = cli(
            &cmd,
            args.clone(),
            if mode == "non_fast_forward" { 3 } else { 0 },
        );
        assert_eq!(before, snapshot());
        eprintln!(
            "{mode} {result} HEAD={} dirty diff and tracked/untracked bytes unchanged",
            before.0
        );
        match mode {
            "mark_already_landed" | "retain_landed" => {
                assert_eq!(result["data"]["status"], "closed_external");
                assert_eq!(tree.exists(), mode == "retain_landed");
                if tree.exists() {
                    let shown = cli(&format!("worktree show {tree_id}"), Value::Null, 0);
                    let history = &shown["data"]["worktree"]["handoff"];
                    assert_eq!(history["status"], "closed_external");
                    assert_eq!(history["alreadyLanded"], true);
                    assert_eq!(history["availableActions"], json!([]));
                }
                let again = cli(
                    &format!(
                        "worktree handoff-resolve --matter {id} --input - --idempotency-key second"
                    ),
                    args.clone(),
                    1,
                );
                assert_eq!(again["code"], "NOT_FOUND", "{again}");
            }
            "merge_to_base_branch" => {
                assert_eq!(git(&root, &["rev-parse", "main"]), head);
                assert_eq!(result["data"]["deliveryMode"], "isolated_base_worktree");
                assert_eq!(result["data"]["handoff"]["branchMismatch"], false);
                assert!(result["data"]["handoff"]["reasonCode"].is_null());
            }
            "non_fast_forward" => assert_eq!(git(&bare, &["rev-parse", &branch]), before.0),
            _ => {
                assert!(branch.starts_with("PeerAgent/task/"));
                assert_eq!(git(&bare, &["rev-parse", &branch]), head);
            }
        }
        if mode != "non_fast_forward" {
            assert_eq!(cli(&cmd, args, 0)["data"]["replayed"], true);
        }
    }
}

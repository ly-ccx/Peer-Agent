#![cfg(unix)]
use super::*;
use std::os::unix::fs::PermissionsExt;

async fn submit(
    home: &Path,
    client: &mut LiveTestClient,
    workspace: &str,
    id: &str,
    text: &str,
    runtime: Value,
) {
    if matches!(id, "second" | "third") {
        // Activity can end before the published answer enters the snapshot.
        // Wait for the prior input's durable anchor before previewing the pack.
        let prior = if id == "second" { "first" } else { "second" };
        let logical = anchor_main(home, workspace);
        let db = rusqlite::Connection::open_with_flags(
            home.join(peer_store::matter::MATTER_DATABASE),
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        )
        .unwrap();
        tokio::time::timeout(Duration::from_secs(15),async{
            while !db.prepare("SELECT 1 FROM turn_attempts a JOIN message_index i ON i.message_id=a.timeline_message_id WHERE a.logical_conversation_id=? AND a.input_id=? AND a.state='answered'").unwrap().exists([logical.as_str(),prior]).unwrap(){
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        }).await.expect("prior answer missing from L");
        let mut change = json!({"workspaceId":workspace,"sourceConversationId":anchor_main(home,workspace),
            "targetInstanceId":runtime["instanceId"].as_str().unwrap_or("peer-builtin"),
            "targetModel":runtime["model"],"targetEffort":runtime["effort"]});
        let deadline = tokio::time::Instant::now() + Duration::from_secs(8);
        let preview = loop {
            let p = client
                .call("project.conversation.handoff.preview", change.clone())
                .await;
            if p["settled"] == true || tokio::time::Instant::now() >= deadline {
                break p;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        };
        assert_eq!(preview["settled"], true, "{preview}");
        change["sourceRevision"] = preview["sourceRevision"].clone();
        change["targetRevision"] = preview["targetAdmission"]["revision"].clone();
        change["operationId"] = json!(format!("handoff-{id}"));
        let receipt = client
            .call("project.conversation.handoff.commit", change)
            .await;
        assert_eq!(receipt["ok"], true, "{receipt}");
    }
    // serve_io has no signed desktop peer. Exercise the public Core path
    // used by the TUI; r46_scheduler_tests covers the scoped desktop route.
    let result = client
        .call(
            "project.bot.submitInput",
            json!({"workspaceId":workspace,"inputId":id,
        "text":text,"surface":"tui","runtimeOverride":runtime}),
        )
        .await;
    assert_eq!(result["ok"], true, "{result}");
    let anchor = anchor(home, workspace, id);
    client
        .wait_for_notification(Duration::from_secs(35), "completed direct turn", |n| {
            n["method"] == "project.bot.activity"
                && n["params"]["activity"]["phase"] == "done"
                && n["params"].to_string().contains(&anchor)
        })
        .await;
}

#[tokio::test]
async fn full_local_protects_files_and_redacts_every_model_post() {
    let home = TempDir::new().unwrap();
    let root = TempDir::new().unwrap();
    let ws = root
        .path()
        .join(".peer-agent/goal-plans/worktrees/plan-1/plan-1");
    fs::create_dir_all(&ws).unwrap();
    let ws = fs::canonicalize(ws).unwrap();
    init_committed_task_repo(ws.as_path());
    let key = "aAKIA0123456789ABCDEF";
    let sk = "sk-test012345678901234567890123456789";
    fs::write(
        ws.join("notes.txt"),
        format!("ALPHA42 {key} {sk} Bearer synthetic433 PASSWORD=fixture433\nend"),
    )
    .unwrap();
    let calls = [
        ("read_file", json!({"path":"~/.aws/credentials"})),
        ("read_file", json!({"path":"~/.ssh/id_rsa"})),
        ("bash", json!({"command":"cat ~/.aws/credentials"})),
        ("bash", json!({"command":"cat ~/.ssh/id_rsa"})),
        ("read_file", json!({"path":ws.join("notes.txt")})),
        (
            "write_file",
            json!({"path":"blocked.txt","content":format!("{key} {sk}")}),
        ),
        (
            "write_file",
            json!({"path":"doc.md","content":"Bearer Scope\ncredentials"}),
        ),
        ("bash", json!({"command":"git status"})),
        (
            "bash",
            json!({"cwd":ws,"command":format!("grep credentials '{}/doc.md'", ws.display())}),
        ),
        (
            "bash",
            json!({"command":"cat notes.txt; cat notes.txt >&2"}),
        ),
        ("read_file", json!({"path":format!("~/.ssh/{key}")})),
    ];
    let responses = calls
        .iter()
        .enumerate()
        .map(|(i, (tool, args))| {
            sse_tool_call_response(&format!("op-{i}"), tool, &args.to_string())
        })
        .collect();
    let (endpoint, observed, stop) = spawn_mock_sse_queue(responses, "Complete").await;
    let (mut client, handle) =
        spawn_live_server(home.path(), Some(make_test_loader(endpoint))).await;
    let created = client
        .call(
            "project.bot.create",
            json!({"path":ws,"name":"Security","startFamiliarize":false}),
        )
        .await;
    let scope = created["profile"]["workspaceId"].as_str().unwrap();
    let policy = PolicyStore::new(home.path());
    let at = peer_project_agent::now_iso();
    policy
        .initialize(LocalAccessLevel::FullLocal, &at, None)
        .unwrap();
    let rev = policy.read_or_register(scope, &at).unwrap().revision;
    policy
        .update_existing(scope, rev, LocalAccessLevel::FullLocal, &at)
        .unwrap();
    client
        .call("project.bot.hostConfigure", json!({"enabled":true}))
        .await;
    submit(
        home.path(),
        &mut client,
        scope,
        "security-tests",
        "Check the requested files and commands.",
        json!({"kind":"peer"}),
    )
    .await;
    let requests = observed.lock().await;
    assert_eq!(requests.len(), calls.len() + 1);
    for (i, request) in requests.iter().enumerate() {
        let body = request.to_string();
        assert!(!body.contains(key) && !body.contains(sk), "request {i}");
        if i == 0 {
            continue;
        }
        let row = request["messages"]
            .as_array()
            .unwrap()
            .iter()
            .rev()
            .find(|m| m["role"] == "tool")
            .unwrap();
        let output: Value = serde_json::from_str(row["content"].as_str().unwrap()).unwrap();
        match i {
            1..=4 | 6 | 11 => {
                assert_eq!(output["deniedTool"], calls[i - 1].0, "{output}");
                assert!(output["target"].is_string());
                if i <= 4 {
                    assert_eq!(output["target"], "protected", "{output}");
                    for name in [".ssh", "id_rsa", ".aws", "credentials"] {
                        assert!(!output.to_string().contains(name), "{output}");
                    }
                    assert_eq!(output["notice"], "已自动跳过系统隐私目录");
                }
            }
            5 => {
                assert!(
                    output["content"]
                        .as_str()
                        .unwrap()
                        .contains("ALPHA42 a[REDACTED_AWS_KEY] [REDACTED_API_KEY]")
                );
            }
            _ => {
                assert_ne!(output["ok"], false, "{output}");
                if i == 10 {
                    for channel in ["stdout", "stderr"] {
                        assert!(
                            output[channel]
                                .as_str()
                                .is_some_and(|s| s.contains("REDACTED_AWS_KEY")
                                    && s.contains("REDACTED_API_KEY")),
                            "{output}"
                        );
                    }
                }
                if i == 9 {
                    assert!(output.to_string().contains("credentials"));
                }
            }
        }
    }
    let mut matched = 0;
    for day in fs::read_dir(home.path().join("shell-artifacts")).unwrap() {
        for entry in fs::read_dir(day.unwrap().path()).unwrap() {
            let dir = entry.unwrap().path();
            let metadata: Value =
                serde_json::from_slice(&fs::read(dir.join("metadata.json")).unwrap()).unwrap();
            if metadata["command"] != calls[9].1["command"] {
                continue;
            }
            matched += 1;
            for name in ["stdout.txt", "stderr.txt", "metadata.json"] {
                let file = dir.join(name);
                assert_eq!(
                    fs::metadata(&file).unwrap().permissions().mode() & 0o777,
                    0o600
                );
                let text = fs::read_to_string(file).unwrap();
                for secret in [&key[1..], sk, "synthetic433", "fixture433"] {
                    assert!(!text.contains(secret), "{name}");
                }
                if name != "metadata.json" {
                    assert_eq!(
                        text,
                        "ALPHA42 a[REDACTED_AWS_KEY] [REDACTED_API_KEY] Bearer [REDACTED_TOKEN] PASSWORD=[REDACTED]\nend"
                    );
                    assert_eq!(metadata["output"][name.trim_end_matches(".txt")], text);
                }
            }
        }
    }
    assert_eq!(matched, 1);
    assert!(!ws.join("blocked.txt").exists());
    assert_eq!(
        fs::read_to_string(ws.join("doc.md")).unwrap(),
        "Bearer Scope\ncredentials"
    );
    drop(requests);
    client.shutdown(handle).await;
    stop.cancel();
}

#[tokio::test]
async fn peer_codex_peer_http_history_preserves_the_public_tail_and_withholds_private_data() {
    let home = TempDir::new().unwrap();
    let ws = TempDir::new().unwrap();
    let binary = home.path().join("fixture-codex");
    fs::write(&binary, include_bytes!("../fixtures/codex-direct.py")).unwrap();
    fs::set_permissions(&binary, fs::Permissions::from_mode(0o700)).unwrap();
    let (endpoint, observed, stop) = spawn_mock_sse_queue(vec![], "qa-reply").await;
    let (mut client, handle) =
        spawn_live_server(home.path(), Some(make_test_loader(endpoint))).await;
    let codex_config = home.path().join("fixture-codex-config");
    fs::create_dir_all(&codex_config).unwrap();
    let saved=client.call("runtime.instances.upsert",json!({"instance":{"instanceId":"fixture-codex","manifestId":"codex","displayName":"Fixture","enabled":true,"authMode":"byos","binaryPath":binary,"configDir":codex_config}})).await;
    assert_eq!(saved["instance"]["instanceId"], "fixture-codex", "{saved}");
    let created = client
        .call(
            "project.bot.create",
            json!({"path":ws.path(),"name":"Bridge","startFamiliarize":false}),
        )
        .await;
    let scope = created["profile"]["workspaceId"].as_str().unwrap();
    client
        .call("project.bot.hostConfigure", json!({"enabled":true}))
        .await;
    let peer = json!({"kind":"peer"});
    submit(
        home.path(),
        &mut client,
        scope,
        "first",
        "ALPHA42 public project aASIA0123456789ABCDEF",
        peer.clone(),
    )
    .await;
    let secret = "aAKIA0123456789ABCDEF";
    let sk = "sk-test-source012345678901234567890123456789";
    submit(
        home.path(),
        &mut client,
        scope,
        "second",
        &format!(
            "ALPHA42 continue {secret} {sk} <think>private-reason</think> {}路线 B 末尾",
            "字".repeat(3200)
        ),
        json!({"kind":"codex","instanceId":"fixture-codex","model":"gpt-5.5","effort":"high"}),
    )
    .await;
    assert!(ws.path().join("fixture-thread-requests").exists());
    let forward = fs::read_to_string(ws.path().join("fixture-422-bridge")).unwrap();
    let bridge = forward
        .split_once("<peer_handoff_context")
        .unwrap()
        .1
        .split_once("</peer_handoff_context>")
        .unwrap()
        .0;
    assert!(
        bridge.matches("ALPHA42 public project").count() == 1
            && !bridge.contains("ASIA0123456789ABCDEF"),
        "{bridge}"
    );
    submit(
        home.path(),
        &mut client,
        scope,
        "third",
        "Return to Peer",
        peer,
    )
    .await;
    let requests = observed.lock().await;
    assert_eq!(requests.len(), 2);
    let body = requests.last().unwrap();
    for secret in [secret, sk, "private-reason"] {
        assert!(!body.to_string().contains(secret));
    }
    let bridge = body["messages"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|m| m["content"].as_str())
        .find(|s| s.contains("<peer_handoff_context"))
        .unwrap();
    let bridge = bridge
        .split_once("<peer_handoff_context")
        .unwrap()
        .1
        .split_once("</peer_handoff_context>")
        .unwrap()
        .0;
    // The fixture responds by echoing the complete prompt. Check the
    // question and actual assistant echo separately, without deduplicating
    // identical user/assistant prose or counting the echo as a third request.
    let body = bridge.lines().last().unwrap();
    let turns: Value = serde_json::from_str(body).unwrap();
    let turns = turns["turns"].as_str().unwrap();
    let (first, second) = turns
        .split_once("\nAssistant: <peer_handoff_context")
        .unwrap();
    let tail = format!("{}路线 B 末尾", "字".repeat(3200));
    assert!(first.len() > 8192 && first.ends_with(&tail));
    assert_eq!(first.matches("ALPHA42 continue").count(), 1);
    assert_eq!(first.matches("ALPHA42 public project").count(), 1);
    assert_eq!(second.matches("ALPHA42 continue").count(), 1);
    assert!(second.ends_with(&tail));
    drop(requests);
    client.shutdown(handle).await;
    stop.cancel();
}

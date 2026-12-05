//! The test driver owns the offline origins, fake model and RSS sampler.
//! The child exclusively owns the authenticated Core daemon and managed browsers.
use super::*;
use std::collections::{BTreeMap, BTreeSet};
use tokio::time::Instant;
#[path = "../../../peer-browser/tests/fixture/mod.rs"]
mod origin;

const CHILD: &str = "persistent_workspace::browser_soak::owned_daemon";
#[test]
#[ignore = "started by the isolated daemon RSS benchmark"]
fn owned_daemon() {
    let Some(root) = std::env::var_os("PEER_TEST_BROWSER_DAEMON_HOME") else {
        return;
    };
    let root = PathBuf::from(root);
    assert!(root.join("benchmark-owner").is_file());
    fs::write(root.join("process-started"), []).unwrap();
    let mut line = String::new();
    assert_eq!(std::io::stdin().read_line(&mut line).unwrap(), 3);
    assert_eq!(line, "go\n");
    let endpoint = std::env::var("PEER_TEST_BROWSER_MODEL").unwrap();
    assert!(endpoint.starts_with("http://127.0.0.1:"));
    let mut config = CoreServerConfig::new("0.1.0-test", root.clone());
    config.model_loader = Some(make_test_loader(endpoint));
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(serve_daemon(
        config,
        DaemonOptions::default(),
        CancellationToken::new(),
        Some(Box::new(move |_| {
            fs::write(root.join("ready"), []).unwrap();
        })),
    ))
    .unwrap();
}

fn ps(fields: &str) -> Vec<(u32, u64)> {
    let rows = Command::new("ps").args(["-axo", fields]).output().unwrap();
    assert!(rows.status.success());
    String::from_utf8(rows.stdout)
        .unwrap()
        .lines()
        .map(|line| {
            let mut f = line.split_whitespace();
            (
                f.next().unwrap().parse().unwrap(),
                f.next().unwrap().parse::<u64>().unwrap() * 1024,
            )
        })
        .collect()
}
fn rss(pid: u32) -> u64 {
    ps("pid=,rss=")
        .into_iter()
        .find(|(p, _)| *p == pid)
        .unwrap()
        .1
}
fn owned_groups(root: &Path, daemon: u32) -> BTreeSet<u32> {
    let mut groups = BTreeSet::new();
    for dir in fs::read_dir(root.join("project-runtime/browser-profiles"))
        .into_iter()
        .flatten()
        .flatten()
    {
        if let Ok(bytes) = fs::read(dir.path().join(".peer-browser-lease-v1"))
            && let Ok(v) = serde_json::from_slice::<Value>(&bytes)
            && v["owner"]["pid"] == daemon
            && let Some(pid) = v["process"]["pid"].as_u64()
        {
            groups.insert(u32::try_from(pid).unwrap());
        }
    }
    groups
}
#[derive(Default)]
struct Turn {
    step: usize,
    profile: String,
}
type Turns = Arc<Mutex<BTreeMap<String, Turn>>>;
async fn model_response(body: &Value, turns: &Turns, origin: &str) -> String {
    let messages = body["messages"].as_array().unwrap();
    let mut state = turns.lock().await;
    let Some((nonce, turn)) = messages
        .iter()
        .rev()
        .filter(|row| row["role"] == "user")
        .find_map(|m| {
            let content = m["content"].to_string();
            state
                .keys()
                .find(|nonce| content.contains(nonce.as_str()))
                .cloned()
        })
        .and_then(|nonce| state.get_mut(&nonce).map(|s| (nonce, s)))
    else {
        return sse_text_response("NO_REPLY");
    };
    let step = turn.step;
    let last = messages
        .iter()
        .rev()
        .find(|m| m["role"] == "tool")
        .and_then(|m| m["content"].as_str())
        .and_then(|s| serde_json::from_str::<Value>(s).ok())
        .unwrap_or_default();
    let call_id = format!("{nonce}-stage-{step}");
    let (tool, args) = match step {
        0 => ("browser_session", json!({"action":"open"})),
        1 => {
            turn.profile = last["profileId"]
                .as_str()
                .filter(|s| s.starts_with("managed-"))
                .unwrap_or_else(|| panic!("missing owned profile in tool receipt: {last}"))
                .into();
            (
                "browser_navigate",
                json!({"url":format!("{origin}/seed?id={nonce}"),"profileId":turn.profile,"localPreview":true}),
            )
        }
        2 => (
            "browser_navigate",
            json!({"url":format!("{origin}/receipt"),"profileId":turn.profile,"localPreview":true}),
        ),
        3 => (
            "browser_observe",
            json!({"origin":origin,"profileId":turn.profile,"localPreview":true}),
        ),
        4 => {
            assert!(
                last["text"]
                    .as_str()
                    .is_some_and(|s| s.contains(&format!("Receipt {nonce}"))),
                "expected this owner's cookie in the actual tool result: {last}"
            );
            turn.step += 1;
            drop(state);
            // Keep all four sessions live until the driver samples only their process groups.
            loop {
                if !turns.lock().await.contains_key(&nonce) {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(15)).await;
            }
            return sse_text_response("Receipt checked.");
        }
        _ => return sse_text_response("Receipt checked."),
    };
    turn.step += 1;
    sse_tool_call_response(&call_id, tool, &args.to_string())
}
async fn rpc(client: &mut DaemonClient, method: &str, args: Value) -> Value {
    client
        .request(method, args)
        .await
        .unwrap()
        .unwrap_or_else(|e| panic!("{method} failed: {e:?}"))
}

#[tokio::test]
#[ignore = "4 bots and 100 rounds on a separate real Core daemon"]
async fn four_bot_daemon_rss() {
    run_soak(100).await;
}

#[tokio::test]
#[ignore = "one-round qualification of the separate process benchmark"]
async fn qualify_daemon_sampler() {
    run_soak(1).await;
}

async fn run_soak(rounds: usize) {
    let home = tempfile::tempdir().unwrap();
    fs::write(home.path().join("benchmark-owner"), []).unwrap();
    let pages = origin::Fixture::start("127.0.0.1", None).await.unwrap();
    assert_ne!(pages.port, 0);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!(
        "http://{}/v1/chat/completions",
        listener.local_addr().unwrap()
    );
    let turns = Turns::default();
    let state = turns.clone();
    let base = pages.origin.clone();
    let model = tokio::spawn(async move {
        let mut serving = tokio::task::JoinSet::new();
        loop {
            tokio::select! {
                Some(task)=serving.join_next(),if !serving.is_empty()=>task.unwrap(),
                Ok((mut socket,_))=listener.accept()=>{
                    let state=state.clone();let base=base.clone();
                    serving.spawn(async move{
                        let raw=read_http_request(&mut socket).await;
                        let body=raw.split_once("\r\n\r\n").and_then(|(_,s)|serde_json::from_str::<Value>(s).ok()).unwrap();
                        if reply_to_memory_curator(&mut socket, &body).await {
                            return;
                        }
                        let response=model_response(&body,&state,&base).await;
                        write_sse_reply(&mut socket,&response).await;
                    });
                }
            }
        }
    });
    let (mut child, started, ready) = launch_daemon(home.path(), &endpoint).await;
    let pid = child.id().unwrap();
    println!("owned daemon startup={started} ready={ready}");
    let mut client = DaemonClient::connect_data_home(home.path(), "rss-fixture", "0.1", vec![])
        .await
        .unwrap();
    let checkouts = tempfile::tempdir().unwrap();
    let mut bots = Vec::new();
    for i in 0..4 {
        let dir = checkouts.path().join(format!("workspace-{i}"));
        fs::create_dir(&dir).unwrap();
        let bot = rpc(
            &mut client,
            "project.bot.create",
            json!({"path":dir,"name":format!("Soak {i}"),"startFamiliarize":false}),
        )
        .await;
        bots.push((
            bot["profile"]["workspaceId"].as_str().unwrap().to_owned(),
            bot["profile"]["agentConversationId"]
                .as_str()
                .unwrap()
                .to_owned(),
        ));
    }
    rpc(
        &mut client,
        "project.bot.hostConfigure",
        json!({"enabled":true,"heartbeatIntervalMs":100}),
    )
    .await;
    let mut curve = Vec::new();
    let mut peak = ready;
    for round in 1..=rounds {
        for (i, (ws, _)) in bots.iter().enumerate() {
            let nonce = format!("isolated-{round:03}-{i}-end");
            turns.lock().await.insert(nonce.clone(), Turn::default());
            assert_eq!(
                rpc(
                    &mut client,
                    "project.bot.submitInput",
                    json!({"workspaceId":ws,"surface":"desktop","inputId":nonce,"text":nonce})
                )
                .await["ok"],
                true
            );
        }
        let end = Instant::now() + Duration::from_secs(100);
        let mut approved_ids = BTreeSet::new();
        loop {
            assert!(
                !model.is_finished(),
                "fixture model observed an invalid tool response"
            );
            if turns.lock().await.values().all(|s| s.step == 5) {
                break;
            }
            assert!(
                Instant::now() < end,
                "round {round} incomplete: {:?}",
                turns
                    .lock()
                    .await
                    .iter()
                    .map(|(k, v)| (k, v.step))
                    .collect::<Vec<_>>()
            );
            for (ws, conversation) in &bots {
                let cards = rpc(
                    &mut client,
                    "project.bot.listApprovals",
                    json!({"workspaceId":ws,"conversationId":conversation,"directTurn":true}),
                )
                .await;
                for card in cards["directCards"].as_array().into_iter().flatten() {
                    // Resolved cards are still visible in later rounds.
                    if !card["allowedDecisions"].is_array() {
                        continue;
                    }
                    let id = card["refs"]["approvalId"].as_str().unwrap();
                    if !approved_ids.insert(id.to_owned()) {
                        continue;
                    }
                    let review: Value =
                        serde_json::from_str(card["approvalReview"].as_str().unwrap()).unwrap();
                    assert!(matches!(
                        review["tool"].as_str(),
                        Some("browser_session" | "browser_navigate" | "browser_observe")
                    ));
                    let approved=rpc(&mut client,"project.bot.decideApproval",json!({"workspaceId":ws,"approvalId":id,"decision":"approve","duration":"once"})).await;
                    // A live waiter may still be committing the user's decision.
                    // The next model step checks the actual result before the round can finish.
                    assert_eq!(approved["ok"], true, "{approved}");
                    assert_eq!(approved["approval"]["approvalId"], id, "{approved}");
                    assert!(
                        approved["approval"]["state"] == "approved"
                            || (approved["approval"]["state"] == "open"
                                && approved["decisionPending"] == true),
                        "{approved}"
                    );
                }
            }
            tokio::time::sleep(Duration::from_millis(80)).await;
        }
        let groups = owned_groups(home.path(), pid);
        assert_eq!(groups.len(), 4);
        let active = rss(pid);
        let browser: u64 = ps("pgid=,rss=")
            .into_iter()
            .filter(|(g, _)| groups.contains(g))
            .map(|(_, bytes)| bytes)
            .sum();
        turns.lock().await.clear();
        let deadline = Instant::now() + Duration::from_secs(20);
        let profiles = home.path().join("project-runtime/browser-profiles");
        while fs::read_dir(&profiles).unwrap().count() != 0
            || ps("pgid=,rss=").iter().any(|(g, _)| groups.contains(g))
        {
            assert!(
                Instant::now() < deadline,
                "owned resources linger after round {round}"
            );
            tokio::time::sleep(Duration::from_millis(80)).await;
        }
        assert_eq!(
            pages
                .paths()
                .iter()
                .filter(|p| p.as_str() == "/receipt")
                .count(),
            round * 4
        );
        let settled = rss(pid);
        peak = peak.max(active).max(settled);
        curve.push(settled);
        println!(
            "round={round} settled={settled} active={active} browser={browser} receipts={} remaining_profiles=0 remaining_processes=0",
            round * 4
        );
    }
    println!(
        "daemon_rss={}",
        json!({"startup":started,"ready":ready,"peak":peak,"settled":curve,"receipts":4*rounds})
    );
    client.shutdown_daemon().await.unwrap();
    assert!(
        tokio::time::timeout(Duration::from_secs(10), child.wait())
            .await
            .unwrap()
            .unwrap()
            .success()
    );
    model.abort();
    pages.close().await;
}

async fn launch_daemon(home: &Path, endpoint: &str) -> (tokio::process::Child, u64, u64) {
    for marker in ["process-started", "ready"] {
        if home.join(marker).exists() {
            fs::remove_file(home.join(marker)).unwrap();
        }
    }
    let mut child = tokio::process::Command::new(std::env::current_exe().unwrap())
        .args([
            CHILD,
            "--ignored",
            "--exact",
            "--test-threads=1",
            "--nocapture",
        ])
        .env("PEER_TEST_BROWSER_DAEMON_HOME", home)
        .env("PEER_AGENT_HOME", home)
        .env("PEER_TEST_BROWSER_MODEL", endpoint)
        .stdin(std::process::Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let pid = child.id().unwrap();
    let wait_file = async |name: &str| {
        tokio::time::timeout(Duration::from_secs(15), async {
            while !home.join(name).exists() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .unwrap();
    };
    wait_file("process-started").await;
    let started = rss(pid);
    child
        .stdin
        .take()
        .unwrap()
        .write_all(b"go\n")
        .await
        .unwrap();
    wait_file("ready").await;
    let ready = rss(pid);
    (child, started, ready)
}

#[tokio::test]
#[ignore = "real authenticated daemon, offline model and isolated Chromium"]
async fn authenticated_upload_requires_independent_live_file_choice() {
    for case in ["success", "replace", "modify", "restart"] {
        upload_choice_case(case).await;
    }
}

async fn upload_choice_case(case: &str) {
    const NAME: &str = "private-selected-fixture-9471.txt";
    let home = tempfile::tempdir().unwrap();
    fs::write(home.path().join("benchmark-owner"), []).unwrap();
    let workspace = tempfile::tempdir().unwrap();
    let selected = workspace.path().canonicalize().unwrap().join(NAME);
    let other = selected.with_file_name("other-private-fixture-9217.txt");
    fs::write(&selected, b"Isolated upload fixture.").unwrap();
    fs::write(&other, b"Isolated upload fixture.").unwrap();
    let fixture = origin::Fixture::start("127.0.0.1", None).await.unwrap();
    let origin = fixture.origin.clone();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!(
        "http://{}/v1/chat/completions",
        listener.local_addr().unwrap()
    );
    let success = case == "success";
    let model = tokio::spawn(async move {
        let mut profile = Value::Null;
        for step in 0..5 {
            let (mut socket, raw, body) = accept_foreground_model_request(&listener).await;
            assert!(
                !raw.contains(NAME),
                "private file name reached outbound model request"
            );
            let last = body["messages"]
                .as_array()
                .unwrap()
                .iter()
                .rev()
                .find(|m| m["role"] == "tool")
                .and_then(|m| m["content"].as_str())
                .and_then(|s| serde_json::from_str::<Value>(s).ok())
                .unwrap_or_default();
            let (name, args) = match step {
                0 => ("browser_session", json!({"action":"open"})),
                1 => {
                    profile = last["profileId"].clone();
                    (
                        "browser_navigate",
                        json!({"profileId":profile,"url":format!("{origin}/transfer"),"localPreview":true}),
                    )
                }
                2 => (
                    "browser_observe",
                    json!({"profileId":profile,"origin":origin,"localPreview":true}),
                ),
                3 => {
                    let field = last["text"]
                        .as_str()
                        .unwrap()
                        .lines()
                        .find(|s| s.contains("Fixture upload") && s.contains("@e"))
                        .unwrap()
                        .split_whitespace()
                        .last()
                        .unwrap();
                    (
                        "browser_transfer",
                        json!({"action":"upload","path":NAME,"ref":field,"snapshotRev":last["snapshotRev"],"profileId":profile,"origin":origin,"localPreview":true}),
                    )
                }
                _ => {
                    if success {
                        assert_eq!(
                            last["sha256"],
                            "dde33e2da6cbf359b7cab4e7abda499098d8e5f814e066bd07ca4445cb2718cd",
                            "{last}"
                        );
                    } else {
                        assert!(last.get("sha256").is_none());
                    }
                    write_sse_reply(&mut socket, &sse_text_response("Transfer reviewed.")).await;
                    break;
                }
            };
            write_sse_reply(
                &mut socket,
                &sse_tool_call_response(&format!("upload-{step}"), name, &args.to_string()),
            )
            .await;
        }
    });
    let (mut child, _, _) = launch_daemon(home.path(), &endpoint).await;
    let mut client = DaemonClient::connect_data_home(home.path(), "upload-check", "0.1", vec![])
        .await
        .unwrap();
    let bot = rpc(
        &mut client,
        "project.bot.create",
        json!({"path":workspace.path(),"name":"Upload fixture","startFamiliarize":false}),
    )
    .await;
    let ws = &bot["profile"]["workspaceId"];
    let conversation = &bot["profile"]["agentConversationId"];
    rpc(
        &mut client,
        "project.bot.hostConfigure",
        json!({"enabled":true}),
    )
    .await;
    rpc(&mut client,"project.bot.submitInput",json!({"workspaceId":ws,"surface":"desktop","inputId":"choose-file","text":"Review the local upload."})).await;
    for tool in [
        "browser_session",
        "browser_navigate",
        "browser_observe",
        "browser_transfer",
    ] {
        let card = tokio::time::timeout(Duration::from_secs(20), async {
            loop {
                let cards = rpc(
                    &mut client,
                    "project.bot.listApprovals",
                    json!({"workspaceId":ws,"conversationId":conversation,"directTurn":true}),
                )
                .await;
                assert!(!cards.to_string().contains(NAME));
                if let Some(c) = cards["directCards"].as_array().unwrap().iter().find(|c| {
                    c["allowedDecisions"].is_array()
                        && c["approvalReview"].as_str().is_some_and(|r| {
                            serde_json::from_str::<Value>(r).is_ok_and(|v| v["tool"] == tool)
                        })
                }) {
                    break c.clone();
                }
                tokio::time::sleep(Duration::from_millis(30)).await;
            }
        })
        .await
        .expect("live approval card");
        let id = &card["refs"]["approvalId"];
        let mut args =
            json!({"workspaceId":ws,"approvalId":id,"decision":"approve","duration":"once"});
        if tool != "browser_transfer" {
            if tool == "browser_session" {
                args["selectedUploadPath"] = json!(selected);
                assert_eq!(
                    rpc(&mut client, "project.bot.decideApproval", args.clone()).await["code"],
                    "INVALID_INPUT"
                );
                args.as_object_mut().unwrap().remove("selectedUploadPath");
            }
            assert_eq!(
                rpc(&mut client, "project.bot.decideApproval", args).await["ok"],
                true
            );
            continue;
        }
        let review: Value = serde_json::from_str(card["approvalReview"].as_str().unwrap()).unwrap();
        assert!(
            review["arguments"]["uploadRef"]
                .as_str()
                .unwrap()
                .starts_with("browser-upload:")
        );
        let invoke = "project.bot.decideApproval";
        assert_eq!(
            rpc(&mut client, invoke, args.clone()).await["code"],
            "BROWSER_UPLOAD_SELECTION_REQUIRED"
        );
        args["selectedUploadPath"] = json!(other);
        assert_eq!(
            rpc(&mut client, invoke, args.clone()).await["code"],
            "BROWSER_UPLOAD_SELECTION_REQUIRED"
        );
        args["selectedUploadPath"] = json!(selected);
        if case == "restart" {
            let groups = owned_groups(home.path(), child.id().unwrap());
            assert_eq!(groups.len(), 1);
            drop(client);
            child.kill().await.unwrap();
            let next = launch_daemon(home.path(), &endpoint).await;
            child = next.0;
            client =
                DaemonClient::connect_data_home(home.path(), "fresh-upload-check", "0.1", vec![])
                    .await
                    .unwrap();
            assert_eq!(rpc(&mut client, invoke, args).await["ok"], false);
            assert!(
                fs::read_dir(home.path().join("project-runtime/browser-profiles"))
                    .unwrap()
                    .next()
                    .is_none(),
                "restarted daemon retained the killed host's private profile"
            );
            assert!(!ps("pgid=,rss=").iter().any(|(g, _)| groups.contains(g)));
            break;
        }
        if matches!(case, "replace" | "modify") {
            if case == "replace" {
                fs::rename(&selected, selected.with_extension("original")).unwrap();
            }
            fs::write(&selected, b"Different upload fixture").unwrap();
            assert_eq!(
                rpc(&mut client, invoke, args.clone()).await["code"],
                "BROWSER_UPLOAD_SELECTION_REQUIRED"
            );
            args["decision"] = json!("deny");
            assert_eq!(
                rpc(&mut client, invoke, args).await["approval"]["state"],
                "denied"
            );
        } else {
            let revision = peer_store::PolicyStore::new(home.path())
                .read_existing(ws.as_str().unwrap())
                .unwrap()
                .revision;
            args.as_object_mut().unwrap().remove("duration");
            args["decision"] = json!("allow_once");
            args["operationId"] = json!("chosen-upload-once");
            args["expectedPolicyRevision"] = json!(revision);
            let reply = rpc(&mut client, invoke, args).await;
            assert_eq!(reply["ok"], true, "{reply}");
            assert!(!reply.to_string().contains(NAME));
        }
    }
    if case == "restart" {
        model.abort();
    } else {
        tokio::time::timeout(Duration::from_secs(20), model)
            .await
            .unwrap()
            .unwrap();
    }
    client.shutdown_daemon().await.unwrap();
    assert!(child.wait().await.unwrap().success());
    assert_data_home_has_no_secret(home.path(), NAME.as_bytes());
    assert_data_home_has_no_secret(home.path(), b"other-private-fixture-9217.txt");
    fixture.close().await;
}

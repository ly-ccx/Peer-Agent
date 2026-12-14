#![cfg(unix)]
#![forbid(unsafe_code)]

use peer_core_rpc::{DaemonClient, read_daemon_descriptor};
use serde_json::{Value, json};
use std::{
    fs,
    os::unix::fs::{PermissionsExt, symlink},
    path::Path,
    process::{Command, Stdio},
    time::{Duration, Instant},
};

async fn call(client: &mut DaemonClient, method: &str, params: Value) -> Value {
    client.request(method, params).await.unwrap().unwrap()
}

async fn activity(client: &mut DaemonClient, data: &Path, id: &str, phase: &str) -> Value {
    let anchor = json!([format!("input-{id}")]);
    tokio::time::timeout(Duration::from_secs(12), async {
        loop {
            if let Some((method, value)) = client
                .next_notification(Duration::from_secs(1))
                .await
                .unwrap()
                && method == "project.bot.activity"
                && value["activity"]["replyTo"] == anchor
            {
                let activity = &value["activity"];
                if activity["phase"] == phase {
                    return activity.clone();
                }
                if activity["phase"] == "error" {
                    let store = peer_store::ConversationStore::new(data);
                    let card = store
                        .read_committed_message(
                            activity["conversationId"].as_str().unwrap(),
                            &format!("{}-card", activity["turnId"].as_str().unwrap()),
                        )
                        .unwrap();
                    panic!("Claude {id} failed: {:?}", card.history.messages);
                }
            }
        }
    })
    .await
    .unwrap_or_else(|_| panic!("no {phase} activity for {id}"))
}

async fn submit(client: &mut DaemonClient, ws: &str, conversation: &str, id: &str) {
    let result = call(
        client,
        "project.bot.submitInput",
        json!({
            "workspaceId":ws,"conversationId":conversation,"inputId":id,"text":id,
        }),
    )
    .await;
    assert_eq!(result["ok"], true, "{result}");
}

async fn approval(client: &mut DaemonClient, ws: &str, conversation: &str, turn: &Value) -> Value {
    tokio::time::timeout(Duration::from_secs(8), async {
        loop {
            let cards = call(client, "project.bot.listApprovals", json!({
                "directTurn":true,"workspaceId":ws,"conversationId":conversation,"streamId":turn,
            })).await;
            if let Some(row) = cards["directCards"]
                .as_array()
                .and_then(|rows| rows.iter().find(|row| row["approvalReview"].is_string()))
            {
                return row.clone();
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("real direct-turn approval")
}

async fn decide(client: &mut DaemonClient, ws: &str, approval: &Value, action: &str) {
    let mut payload = approval["actions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["id"] == action)
        .expect("approval action")["payload"]
        .clone();
    payload["workspaceId"] = json!(ws);
    let result = call(client, "project.bot.decideApproval", payload).await;
    assert_eq!(result["ok"], true, "{result}");
}

fn trace(workspace: &Path, id: &str) -> Value {
    serde_json::from_slice(&fs::read(workspace.join(format!("trace-{id}.json"))).unwrap()).unwrap()
}

fn processes_stopped(trace: &Value) -> bool {
    for pid in [trace["pid"].as_i64(), trace["descendant"].as_i64()]
        .into_iter()
        .flatten()
    {
        let pid = rustix::process::Pid::from_raw(i32::try_from(pid).unwrap()).unwrap();
        #[cfg(target_os = "linux")]
        if fs::read_to_string(format!("/proc/{}/stat", pid.as_raw_pid())).is_ok_and(|stat| {
            stat.rsplit_once(") ")
                .is_some_and(|(_, fields)| fields.starts_with("Z "))
        }) {
            continue;
        }
        if rustix::process::test_kill_process(pid) != Err(rustix::io::Errno::SRCH) {
            return false;
        }
    }
    true
}

fn assert_cleanup(trace: &Value) {
    assert!(!Path::new(trace["settings"].as_str().unwrap()).exists());
    assert!(processes_stopped(trace), "{trace}");
}

#[tokio::test]
async fn claude_default_direct_approval_isolation_resume_and_stop() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let home = root.join("home");
    let data = root.join("d");
    let socket = root.join("s");
    let workspace = root.join("workspace");
    let a = root.join("a");
    let b = root.join("b");
    for directory in [&home, &data, &workspace, &a, &b] {
        fs::create_dir(directory).unwrap();
    }
    symlink(&home, workspace.join("escape")).unwrap();
    let bin = root.join("offline-claude");
    fs::write(
        root.join("offline-claude.py"),
        include_bytes!("../../peer-runtime/tests/fixtures/harness-claude.py"),
    )
    .unwrap();
    // Resolve the fixture dependency before starting the daemon with Finder's
    // minimal PATH. Its Apple developer-tools shim can consume the handshake budget.
    let fixture_python = Command::new("python3")
        .args(["-I", "-S", "-c", "import sys; print(sys.executable)"])
        .output()
        .expect("resolve the fixture Python interpreter");
    assert!(
        fixture_python.status.success(),
        "{}",
        String::from_utf8_lossy(&fixture_python.stderr)
    );
    let fixture_python = String::from_utf8(fixture_python.stdout).unwrap();
    let fixture_python = Path::new(fixture_python.trim());
    assert!(fixture_python.is_absolute() && fixture_python.is_file());
    symlink(fixture_python, root.join("fixture-python3")).unwrap();
    fs::write(
        &bin,
        br#"#!/bin/sh
if [ "$#" -eq 1 ] && [ "$1" = "--version" ]; then
    printf '%s\n' '2.1.335 (Claude Code)'
    exit 0
fi
exec "${0%/*}/fixture-python3" -I -S "${0%/*}/offline-claude.py" "$@"
"#,
    )
    .unwrap();
    fs::set_permissions(&bin, fs::Permissions::from_mode(0o700)).unwrap();
    let mut daemon = tokio::process::Command::new(env!("CARGO_BIN_EXE_peer-native"))
        .args(["core", "--daemon", "--socket"])
        .arg(&socket)
        .env_clear()
        .env("HOME", &home)
        .env("SHELL", "/bin/sh")
        .env("PATH", "/usr/bin:/bin:/usr/sbin:/sbin")
        .env("PEER_AGENT_HOME", &data)
        .env("PEER_MODEL_API_KEY", "fixture-key-excluded")
        .stdout(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let descriptor = tokio::time::timeout(Duration::from_secs(8), async {
        loop {
            if let Ok(Some(desc)) = read_daemon_descriptor(&data) {
                break desc;
            }
            assert!(daemon.try_wait().unwrap().is_none());
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    let mut client =
        DaemonClient::connect_descriptor(&descriptor, "peer-desktop", "0.1.0-test", vec![])
            .await
            .unwrap();

    let missing = call(
        &mut client,
        "runtime.instances.probe",
        json!({"instanceId":"claude-code-default"}),
    )
    .await;
    if missing["probes"][0]["installationPath"].is_null() {
        assert_eq!(
            missing["probes"][0]["admissionCode"], "runtime_not_installed",
            "{missing}"
        );
        assert_eq!(missing["probes"][0]["admitted"], false);
        println!("Finder PATH: Claude CLI absent, ready=false");
    }

    let mut revision = 0;
    for (id, account) in [("claude-a", &a), ("claude-b", &b)] {
        let upsert = call(
            &mut client,
            "runtime.instances.upsert",
            json!({
                "expectedRevision":revision,"instance":{
                    "instanceId":id,"manifestId":"claude_code","displayName":id,"enabled":true,
                    "authMode":"byos","binaryPath":bin,"configDir":account,
                },
            }),
        )
        .await;
        revision = upsert["revision"].as_u64().unwrap();
        let observed = call(
            &mut client,
            "runtime.instances.probe",
            json!({"instanceId":id}),
        )
        .await;
        assert_eq!(observed["probes"][0]["admitted"], true, "{observed}");
        assert_eq!(observed["probes"][0]["protocol"], "claude_stream_json");
    }
    let switched = call(
        &mut client,
        "runtime.instances.setDefault",
        json!({
            "instanceId":"claude-a","expectedRevision":revision,
        }),
    )
    .await;
    revision = switched["revision"].as_u64().unwrap();
    let created = call(
        &mut client,
        "project.bot.create",
        json!({
            "workspacePath":workspace,"displayName":"Offline Claude","startFamiliarize":false,
        }),
    )
    .await;
    assert_eq!(created["ok"], true, "{created}");
    let ws = created["workspaceId"].as_str().unwrap();
    let conversation = created["profile"]["agentConversationId"].as_str().unwrap();
    assert_eq!(
        call(
            &mut client,
            "project.bot.hostConfigure",
            json!({"enabled":true})
        )
        .await["enabled"],
        true
    );

    let status = call(&mut client, "sandbox.status", json!({})).await;
    assert_eq!(
        status["claudeShell"]["denialReason"],
        "runtime_sandbox_unavailable"
    );
    assert_eq!(
        status["claudeShell"]["checks"].as_object().unwrap().len(),
        6
    );
    let hooks = call(&mut client, "sandbox.hooks.list", json!({})).await;
    assert_eq!(hooks["layers"].as_array().unwrap().len(), 3);

    submit(&mut client, ws, conversation, "allow").await;
    let live = activity(&mut client, &data, "allow", "responding").await;
    assert_eq!(live["replyText"], "live ");
    let review = approval(&mut client, ws, conversation, &live["turnId"]).await;
    assert_eq!(
        review["allowedDecisions"],
        json!(["allow_once", "deny"]),
        "{review}"
    );
    assert!(!workspace.join("allow.txt").exists());
    let switched = call(
        &mut client,
        "runtime.instances.setDefault",
        json!({
            "instanceId":"claude-b","expectedRevision":revision,
        }),
    )
    .await;
    assert_eq!(switched["defaultInstanceId"], "claude-b");
    decide(&mut client, ws, &review, "allow").await;
    assert_eq!(
        activity(&mut client, &data, "allow", "done").await["replyText"],
        "allowed"
    );
    assert_eq!(
        fs::read_to_string(workspace.join("allow.txt")).unwrap(),
        "approved file body"
    );
    let executed = peer_store::ConversationStore::new(&data)
        .read_execution_history(conversation)
        .unwrap();
    let turn = executed
        .history
        .messages
        .iter()
        .find(|row| row["id"] == live["turnId"] && row["kind"] == "agent_turn")
        .unwrap();
    let write = &turn["rounds"][0]["toolCalls"][0];
    assert_eq!(write["name"], "claude.Write");
    assert_eq!(
        write["input"]["file_path"],
        json!(workspace.join("allow.txt"))
    );
    assert_eq!(write["result"]["status"], "success");
    assert!(write["durationMs"].is_u64());
    let first = trace(&workspace, "allow");
    assert_eq!(first["config"], json!(a));
    assert_cleanup(&first);

    submit(&mut client, ws, conversation, "shell-denied").await;
    let done = activity(&mut client, &data, "shell-denied", "done").await;
    assert_eq!(done["replyText"], "shell-denied");
    assert!(!workspace.join("shell-sentinel").exists());
    let history = peer_store::ConversationStore::new(&data)
        .read_execution_history(conversation)
        .unwrap();
    let shell_denials: Vec<_> = history
        .history
        .messages
        .iter()
        .map(|row| &row["runtimeProtocol"])
        .filter(|step| step["denialReason"] == "runtime_sandbox_unavailable")
        .collect();
    assert_eq!(shell_denials.len(), 2);
    assert_eq!(
        shell_denials
            .iter()
            .filter(|step| step["paramHash"].is_string())
            .count(),
        1
    );
    let shell_denied = trace(&workspace, "shell-denied");
    assert_eq!(shell_denied["config"], first["config"]);
    assert_eq!(shell_denied["session"], first["session"]);
    assert_cleanup(&shell_denied);

    // A new default applies to a new direct thread. The earlier thread stays
    // pinned to the account that accepted its first input.
    let new_thread = call(
        &mut client,
        "project.bot.newConversation",
        json!({"workspaceId":ws,"separateThread":true}),
    )
    .await;
    assert_eq!(new_thread["ok"], true, "{new_thread}");
    let second_conversation = new_thread["conversationId"].as_str().unwrap();
    assert_ne!(second_conversation, conversation);
    submit(&mut client, ws, second_conversation, "deny").await;
    let live = activity(&mut client, &data, "deny", "responding").await;
    let review = approval(&mut client, ws, second_conversation, &live["turnId"]).await;
    decide(&mut client, ws, &review, "reject").await;
    assert_eq!(
        activity(&mut client, &data, "deny", "done").await["replyText"],
        "denied"
    );
    assert!(!workspace.join("deny.txt").exists());
    let second = trace(&workspace, "deny");
    assert_eq!(second["config"], json!(b));
    assert_ne!(first["session"], second["session"]);
    assert_cleanup(&second);

    for id in ["wrong-token", "altered", "outside"] {
        submit(&mut client, ws, second_conversation, id).await;
        assert_eq!(
            activity(&mut client, &data, id, "done").await["replyText"],
            "denied"
        );
        let resumed = trace(&workspace, id);
        assert_eq!(resumed["mode"], "resume");
        assert_eq!(resumed["session"], second["session"]);
        assert_cleanup(&resumed);
        assert!(!workspace.join(format!("{id}.txt")).exists());
        assert!(!home.join(format!("{id}.txt")).exists());
    }

    submit(&mut client, ws, second_conversation, "cancel").await;
    let live = activity(&mut client, &data, "cancel", "responding").await;
    let _pending = approval(&mut client, ws, second_conversation, &live["turnId"]).await;
    let stopped = call(
        &mut client,
        "project.bot.stopResponse",
        json!({
            "workspaceId":ws,"turnId":live["turnId"],
        }),
    )
    .await;
    assert_eq!(stopped["ok"], true, "{stopped}");
    activity(&mut client, &data, "cancel", "stopped").await;
    assert!(!workspace.join("cancel.txt").exists());
    assert_cleanup(&trace(&workspace, "cancel"));

    let rebound = call(
        &mut client,
        "project.profile.update",
        json!({
            "workspaceId":ws,"runtimeBinding":{"kind":"claude_code","instanceId":"claude-a"},
        }),
    )
    .await;
    assert_eq!(
        rebound["profile"]["runtimeBinding"]["instanceId"], "claude-a",
        "{rebound}"
    );
    submit(&mut client, ws, conversation, "stop").await;
    let live = activity(&mut client, &data, "stop", "responding").await;
    let trace_stop = trace(&workspace, "stop");
    let start = Instant::now();
    let stopped = call(
        &mut client,
        "project.bot.stopResponse",
        json!({"workspaceId":ws,"turnId":live["turnId"]}),
    )
    .await;
    assert_eq!(stopped["ok"], true, "{stopped}");
    tokio::time::timeout_at(
        tokio::time::Instant::from_std(start + Duration::from_millis(500)),
        async {
            while !processes_stopped(&trace_stop) {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        },
    )
    .await
    .expect("Claude and its descendant stopped within 500 ms");
    let elapsed = start.elapsed();
    assert!(elapsed <= Duration::from_millis(500), "{elapsed:?}");
    activity(&mut client, &data, "stop", "stopped").await;
    let stopped = trace_stop;
    assert_eq!(stopped["config"], first["config"]);
    assert_eq!(stopped["session"], first["session"]);
    assert_cleanup(&stopped);
    println!("Claude Stop {elapsed:?}, no remaining helper, process, or settings file");

    submit(&mut client, ws, conversation, "after-stop").await;
    assert_eq!(
        activity(&mut client, &data, "after-stop", "done").await["replyText"],
        "after-stop"
    );
    assert_eq!(trace(&workspace, "after-stop")["mode"], "new");
    assert_cleanup(&trace(&workspace, "after-stop"));
    assert!(!home.join(".claude").exists());

    for (level, id, revision, expected) in [
        ("restricted_local", "readonly", 1, "denied"),
        ("session_local", "auto", 2, "allowed"),
    ] {
        let policy = call(
            &mut client,
            "project.access.update",
            json!({
                "workspaceId":ws,"expectedRevision":revision,"accessLevel":level,
            }),
        )
        .await;
        assert_eq!(policy["ok"], true, "{policy}");
        submit(&mut client, ws, conversation, id).await;
        assert_eq!(
            activity(&mut client, &data, id, "done").await["replyText"],
            expected
        );
        assert_eq!(
            workspace.join(format!("{id}.txt")).exists(),
            expected == "allowed"
        );
        assert_cleanup(&trace(&workspace, id));
    }

    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let pending = match peer_store::ConversationStore::pending_usage_status(&data) {
                Err(peer_store::StoreError::VersionChanged) => {
                    tokio::time::sleep(Duration::from_millis(25)).await;
                    continue;
                }
                result => result.unwrap(),
            };
            assert_eq!(pending["coverageGaps"], 0);
            if pending["count"] == 0 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .expect("usage outbox did not drain");
    // Production reader scans both legacy and monthly shards by billing identity.
    let rows = peer_store::usage_queries::read_usage_request_tail(&data, 100);
    assert_eq!(rows.len(), 9);
    assert_eq!(
        rows.iter()
            .filter(|row| row["conversationId"] == conversation)
            .count(),
        5
    );
    assert_eq!(
        rows.iter()
            .filter(|row| row["conversationId"] == second_conversation)
            .count(),
        4
    );
    for row in rows {
        assert_eq!(row["runtimeKind"], "claude_code");
        assert_eq!(row["botId"], ws);
        assert_eq!(row["totalTokens"], 13);
        assert_eq!(row["model"], "claude-fixture");
        assert_eq!(row["estimatedCostUsd"], 0.004);
        assert_eq!(row["costBasis"], "subscription_equivalent");
    }
    client.shutdown_daemon().await.unwrap();
    let exit = tokio::time::timeout(Duration::from_secs(5), daemon.wait())
        .await
        .unwrap()
        .unwrap();
    assert!(exit.success());
}

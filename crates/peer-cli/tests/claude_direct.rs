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

fn read_db(home: &Path) -> rusqlite::Connection {
    rusqlite::Connection::open_with_flags(
        home.join(peer_store::matter::MATTER_DATABASE),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .unwrap()
}
fn execution(home: &Path, logical: &str) -> Vec<Value> {
    let db = read_db(home);
    db.prepare(
        "SELECT record_json FROM foreground_execution_records WHERE logical_conversation_id=?",
    )
    .unwrap()
    .query_map([logical], |r| r.get::<_, String>(0))
    .unwrap()
    .map(|row| serde_json::from_str(&row.unwrap()).unwrap())
    .collect()
}
async fn activity(client: &mut DaemonClient, data: &Path, id: &str, phase: &str) -> Value {
    let db = read_db(data);
    let anchor = json!([db
        .query_row(
            "SELECT input_ref FROM turn_attempts WHERE input_id=?",
            [id],
            |r| r.get::<_, String>(0)
        )
        .unwrap()]);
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
                    panic!("Claude {id} failed: {activity}");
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

// Exercise invalid decisions only on independent SQLite backups. No driver or
// permission broker is attached to these copies.
fn check_external_fences(data: &Path, ws: &str, l: &str, turn: &str) {
    use peer_store::matter::v10::{Fence, ForegroundExecution, MatterKernelV10};
    let source = read_db(data);
    let (bot,generation,attempt,owner,writer,epoch,id):(String,i64,String,String,i64,i64,String)=source.query_row(
        "SELECT bot_id,generation,attempt_id,host_owner,writer_generation,lease_epoch,approval_id FROM external_protocol_approvals WHERE turn_id=? AND protocol='claude' AND phase='open'",
        [turn],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?,r.get(5)?,r.get(6)?))).unwrap();
    let approval = peer_store::ApprovalStore::new(data)
        .find_project_approval(ws, &id)
        .unwrap()
        .unwrap();
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as i64;
    let token = ForegroundExecution {
        fence: Fence {
            workspace: ws,
            owner: &owner,
            generation: writer,
            now,
        },
        bot: &bot,
        logical: l,
        generation,
        attempt: &attempt,
        turn,
        lease_generation: epoch,
    };
    for case in ["acp", "codex", "takeover", "duplicate"] {
        let home = tempfile::tempdir().unwrap();
        let path = home.path().join(peer_store::matter::MATTER_DATABASE);
        fs::create_dir(path.parent().unwrap()).unwrap();
        source.backup(rusqlite::MAIN_DB, &path, None).unwrap();
        let mut k = MatterKernelV10::open_live(home.path()).unwrap();
        let db = rusqlite::Connection::open(&path).unwrap();
        assert!(k.approval_live(ws, l, turn, &id, now).unwrap());
        match case {
            "takeover" => {
                k.acquire_or_renew_workspace_lease(ws, "other", Some(writer), now, 1000)
                    .unwrap();
            }
            "duplicate" => {
                k.external_permission(token, &approval, Some(false), || true)
                    .unwrap();
            }
            _ => {
                assert_eq!(db.execute("UPDATE external_protocol_approvals SET protocol=?1,request_digest=?1||':'||substr(request_digest,8) WHERE approval_id=?2",rusqlite::params![case,id]).unwrap(),1);
            }
        }
        assert!(!k.approval_live(ws, l, turn, &id, now).unwrap());
        assert!(
            k.external_permission(token, &approval, Some(true), || true)
                .is_err()
        );
        assert!(db.prepare("SELECT 1 FROM external_protocol_approvals p JOIN turn_attempts a USING(attempt_id) WHERE p.approval_id=? AND p.phase='unknown' AND a.state='effect_unknown' AND a.retryable=0").unwrap().exists([&id]).unwrap(),"{case}");
    }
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
if [ "$*" = "auth status" ] && [ -d "$CLAUDE_CONFIG_DIR" ]; then
    echo '{"loggedIn":true}'
    exit 0
fi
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
    let logical = read_db(&data)
        .query_row(
            "SELECT logical_conversation_id FROM logical_conversations WHERE workspace_id=?",
            [ws],
            |r| r.get::<_, String>(0),
        )
        .unwrap();
    let conversation = logical.as_str();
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
    check_external_fences(&data, ws, conversation, live["turnId"].as_str().unwrap());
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
    let executed = execution(&data, conversation);
    let turn = executed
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
    let history = execution(&data, conversation);
    let protected_denials: Vec<_> = history
        .iter()
        .map(|row| &row["runtimeProtocol"])
        .filter(|step| step["denialReason"] == "protected_command_denied")
        .collect();
    let powershell_denials: Vec<_> = history
        .iter()
        .map(|row| &row["runtimeProtocol"])
        .filter(|step| step["denialReason"] == "runtime_sandbox_unavailable")
        .collect();
    assert_eq!(protected_denials.len(), 1);
    assert!(protected_denials[0]["paramHash"].is_string());
    assert_eq!(powershell_denials.len(), 1);
    let shell_denied = trace(&workspace, "shell-denied");
    assert_eq!(shell_denied["config"], first["config"]);
    assert_eq!(shell_denied["session"], first["session"]);
    assert_cleanup(&shell_denied);

    // ADR 164 Wave C (B1): AskBeforeLocal Bash goes through live PreToolUse approval.
    submit(&mut client, ws, conversation, "shell-allow").await;
    let live_bash = activity(&mut client, &data, "shell-allow", "responding").await;
    let bash_review = approval(&mut client, ws, conversation, &live_bash["turnId"]).await;
    assert_eq!(
        bash_review["allowedDecisions"],
        json!(["allow_once", "deny"]),
        "{bash_review}"
    );
    check_external_fences(
        &data,
        ws,
        conversation,
        live_bash["turnId"].as_str().unwrap(),
    );
    assert!(!workspace.join("shell-allow.txt").exists());
    decide(&mut client, ws, &bash_review, "allow").await;
    assert_eq!(
        activity(&mut client, &data, "shell-allow", "done").await["replyText"],
        "shell-allowed"
    );
    assert_eq!(
        fs::read_to_string(workspace.join("shell-allow.txt")).unwrap(),
        "approved bash output"
    );
    let executed_bash = execution(&data, conversation);
    let bash_turn = executed_bash
        .iter()
        .find(|row| row["id"] == live_bash["turnId"] && row["kind"] == "agent_turn")
        .unwrap();
    let bash_call = &bash_turn["rounds"][0]["toolCalls"][0];
    assert_eq!(bash_call["name"], "claude.Bash");
    assert_eq!(bash_call["result"]["status"], "success");
    assert_eq!(bash_call["result"]["exitCode"], 0);
    assert_cleanup(&trace(&workspace, "shell-allow"));

    // The new default applies to an independent workspace. L stays pinned.
    let new_thread = call(
        &mut client,
        "project.bot.newConversation",
        json!({"workspaceId":ws,"separateThread":true}),
    )
    .await;
    assert_eq!(new_thread, json!({"ok":false,"code":"UPGRADE_REQUIRED"}));
    let second_workspace = root.join("independent");
    fs::create_dir(&second_workspace).unwrap();
    symlink(&home, second_workspace.join("escape")).unwrap();
    let created = call(&mut client,"project.bot.create",json!({"workspacePath":second_workspace,"displayName":"Independent Claude","startFamiliarize":false})).await;
    assert_eq!(created["ok"], true, "{created}");
    let second_ws = created["workspaceId"].as_str().unwrap();
    let second_logical = read_db(&data)
        .query_row(
            "SELECT logical_conversation_id FROM logical_conversations WHERE workspace_id=?",
            [second_ws],
            |r| r.get::<_, String>(0),
        )
        .unwrap();
    let second_conversation = second_logical.as_str();
    assert_ne!(second_conversation, conversation);
    submit(&mut client, second_ws, second_conversation, "deny").await;
    let live = activity(&mut client, &data, "deny", "responding").await;
    let review = approval(&mut client, second_ws, second_conversation, &live["turnId"]).await;
    decide(&mut client, second_ws, &review, "reject").await;
    assert_eq!(
        activity(&mut client, &data, "deny", "done").await["replyText"],
        "denied"
    );
    assert!(!second_workspace.join("deny.txt").exists());
    let second = trace(&second_workspace, "deny");
    assert_eq!(second["config"], json!(b));
    assert_ne!(first["session"], second["session"]);
    assert_cleanup(&second);

    // Rejecting a live Bash approval must never execute the command.
    submit(&mut client, second_ws, second_conversation, "shell-reject").await;
    let live_reject = activity(&mut client, &data, "shell-reject", "responding").await;
    let reject_review = approval(
        &mut client,
        second_ws,
        second_conversation,
        &live_reject["turnId"],
    )
    .await;
    decide(&mut client, second_ws, &reject_review, "reject").await;
    assert_eq!(
        activity(&mut client, &data, "shell-reject", "done").await["replyText"],
        "shell-rejected"
    );
    assert!(!second_workspace.join("shell-reject.txt").exists());
    assert_cleanup(&trace(&second_workspace, "shell-reject"));

    for id in ["wrong-token", "altered", "outside"] {
        submit(&mut client, second_ws, second_conversation, id).await;
        assert_eq!(
            activity(&mut client, &data, id, "done").await["replyText"],
            "denied"
        );
        let resumed = trace(&second_workspace, id);
        assert_eq!(resumed["mode"], "resume");
        assert_eq!(resumed["session"], second["session"]);
        assert_cleanup(&resumed);
        assert!(!second_workspace.join(format!("{id}.txt")).exists());
        assert!(!home.join(format!("{id}.txt")).exists());
    }

    submit(&mut client, second_ws, second_conversation, "cancel").await;
    let live = activity(&mut client, &data, "cancel", "responding").await;
    let _pending = approval(&mut client, second_ws, second_conversation, &live["turnId"]).await;
    let stopped = call(
        &mut client,
        "project.bot.stopResponse",
        json!({
            "workspaceId":second_ws,"turnId":live["turnId"],
        }),
    )
    .await;
    assert_eq!(stopped["ok"], true, "{stopped}");
    activity(&mut client, &data, "cancel", "stopped").await;
    assert!(!second_workspace.join("cancel.txt").exists());
    assert_cleanup(&trace(&second_workspace, "cancel"));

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

    // Once launched, an unproven external stop fences L permanently pending reconciliation.
    tokio::time::timeout(Duration::from_secs(5),async {
       loop {
           let states=read_db(&data).query_row("SELECT group_concat(input_id||':'||state) FROM turn_attempts WHERE input_id IN ('stop','cancel')",[],|r|r.get::<_,String>(0)).unwrap();
           if states.split(',').filter(|s|s.ends_with(":effect_unknown")).count()==2 {break}
           tokio::time::sleep(Duration::from_millis(25)).await;
       }
    }).await.expect("both stopped attempts fenced");
    let check_fences = || {
        let db = read_db(&data);
        for input in ["stop", "cancel"] {
            assert!(db.prepare("SELECT 1 FROM turn_attempts WHERE input_id=? AND state='effect_unknown' AND retryable=0").unwrap().exists([input]).unwrap(),"{input}");
        }
        assert!(db.prepare("SELECT 1 FROM external_protocol_approvals p JOIN turn_attempts a USING(attempt_id) WHERE a.input_id='cancel' AND p.protocol='claude' AND p.request_digest LIKE 'claude:%' AND p.phase='unknown'").unwrap().exists([]).unwrap());
        assert!(
            !db.prepare("SELECT 1 FROM external_protocol_approvals WHERE phase='open'")
                .unwrap()
                .exists([])
                .unwrap()
        );
    };
    check_fences();
    submit(&mut client, ws, conversation, "after-stop").await;
    let third_workspace = root.join("fresh");
    fs::create_dir(&third_workspace).unwrap();
    let created=call(&mut client,"project.bot.create",json!({"workspacePath":third_workspace,"displayName":"Fresh Claude","startFamiliarize":false})).await;
    assert_eq!(created["ok"], true, "{created}");
    let third_ws = created["workspaceId"].as_str().unwrap();
    let third_logical = read_db(&data)
        .query_row(
            "SELECT logical_conversation_id FROM logical_conversations WHERE workspace_id=?",
            [third_ws],
            |r| r.get::<_, String>(0),
        )
        .unwrap();
    let third = third_logical.as_str();
    assert_ne!(third, conversation);
    assert_ne!(third, second_conversation);
    submit(&mut client, third_ws, third, "fresh-session").await;
    assert_eq!(
        activity(&mut client, &data, "fresh-session", "done").await["replyText"],
        "fresh-session"
    );
    assert_eq!(trace(&third_workspace, "fresh-session")["mode"], "new");
    assert_cleanup(&trace(&third_workspace, "fresh-session"));
    assert!(!home.join(".claude").exists());

    for (level, id, revision, expected) in [
        ("restricted_local", "readonly", 1, "denied"),
        ("session_local", "auto", 2, "allowed"),
    ] {
        let policy = call(
            &mut client,
            "project.access.update",
            json!({
                "workspaceId":third_ws,"expectedRevision":revision,"accessLevel":level,
            }),
        )
        .await;
        assert_eq!(policy["ok"], true, "{policy}");
        submit(&mut client, third_ws, third, id).await;
        assert_eq!(
            activity(&mut client, &data, id, "done").await["replyText"],
            expected
        );
        assert_eq!(
            third_workspace.join(format!("{id}.txt")).exists(),
            expected == "allowed"
        );
        assert_cleanup(&trace(&third_workspace, id));
        if level == "restricted_local" {
            submit(&mut client, third_ws, third, "shell-readonly").await;
            assert_eq!(
                activity(&mut client, &data, "shell-readonly", "done").await["replyText"],
                "shell-rejected"
            );
            assert!(!third_workspace.join("shell-readonly.txt").exists());
            assert_cleanup(&trace(&third_workspace, "shell-readonly"));
        }
    }

    check_fences();
    assert!(!workspace.join("trace-after-stop.json").exists());
    assert!(
        read_db(&data)
            .prepare(
                "SELECT 1 FROM turn_attempts WHERE input_id='after-stop' AND model_turn_id IS NULL"
            )
            .unwrap()
            .exists([])
            .unwrap()
    );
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
    assert_eq!(rows.len(), 12);
    assert_eq!(
        rows.iter()
            .filter(|row| row["conversationId"] == conversation)
            .count(),
        3
    );
    assert_eq!(
        rows.iter()
            .filter(|row| row["conversationId"] == third)
            .count(),
        4
    );
    assert_eq!(
        rows.iter()
            .filter(|row| row["conversationId"] == second_conversation)
            .count(),
        5
    );
    for row in rows {
        assert_eq!(row["runtimeKind"], "claude_code");
        assert_eq!(
            row["botId"],
            if row["conversationId"] == conversation {
                ws
            } else if row["conversationId"] == third {
                third_ws
            } else {
                second_ws
            }
        );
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

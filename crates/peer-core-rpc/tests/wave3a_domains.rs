use peer_core_rpc::{CoreServerConfig, PROTOCOL_VERSION, serve_io};
use peer_project_agent::{InteractiveResultStore, ValidatedPublicationRequest};
use peer_protocol::interactive_result::{
    InteractiveOwner, InteractiveResultReference, InteractiveResultSource,
};
use peer_runtime::CancellationToken;
use rusqlite::Connection;
use serde_json::{Value, json};
use std::{fs, path::Path, process::Command, time::Duration};
use tempfile::TempDir;
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader, DuplexStream},
    time::timeout,
};

struct Wave3aClient {
    reader: BufReader<tokio::io::ReadHalf<DuplexStream>>,
    writer: tokio::io::WriteHalf<DuplexStream>,
    next_id: u64,
    notifications: Vec<(String, Value)>,
    reverse_requests: Vec<(String, Value)>,
}

impl Wave3aClient {
    async fn call(&mut self, method: &str, params: Value) -> Value {
        let id = self.next_id;
        self.next_id += 1;
        let mut line = serde_json::to_vec(&json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params,
        }))
        .expect("serialize request");
        line.push(b'\n');
        self.writer.write_all(&line).await.expect("write line");
        self.writer.flush().await.expect("flush line");

        loop {
            let mut raw = String::new();
            let n = timeout(Duration::from_secs(10), self.reader.read_line(&mut raw))
                .await
                .unwrap_or_else(|_| panic!("timeout waiting for reply to {method}"))
                .expect("read line");
            assert!(n > 0, "unexpected EOF waiting for reply to {method}");
            let msg: Value = serde_json::from_str(&raw).expect("parse rpc frame");
            if let Some(notif_method) = msg.get("method").and_then(Value::as_str) {
                if msg.get("id").is_some() {
                    // Server sent a reverse RPC request! Record it and fail it so we can assert zero reverse callbacks.
                    self.reverse_requests.push((
                        notif_method.to_owned(),
                        msg.get("params").cloned().unwrap_or(Value::Null),
                    ));
                    let err_reply = serde_json::to_vec(&json!({
                        "jsonrpc": "2.0",
                        "id": msg["id"],
                        "error": { "code": -32601, "message": "reverse callback forbidden in Wave 3A" },
                    }))
                    .unwrap();
                    self.writer.write_all(&err_reply).await.unwrap();
                    self.writer.write_all(b"\n").await.unwrap();
                    self.writer.flush().await.unwrap();
                } else {
                    self.notifications.push((
                        notif_method.to_owned(),
                        msg.get("params").cloned().unwrap_or(Value::Null),
                    ));
                }
                continue;
            }
            if msg.get("id").and_then(Value::as_u64) == Some(id) {
                return msg;
            }
        }
    }

    async fn wait_for_notification(&mut self, method: &str, wait: Duration) -> Option<Value> {
        if let Some(pos) = self.notifications.iter().position(|(m, _)| m == method) {
            return Some(self.notifications.remove(pos).1);
        }
        let deadline = tokio::time::Instant::now() + wait;
        loop {
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            if remaining.is_zero() {
                return None;
            }
            let mut raw = String::new();
            let read_res = timeout(remaining, self.reader.read_line(&mut raw)).await;
            let Ok(Ok(n)) = read_res else {
                return None;
            };
            if n == 0 {
                return None;
            }
            let msg: Value = serde_json::from_str(&raw).expect("parse rpc frame");
            if let Some(notif_method) = msg.get("method").and_then(Value::as_str) {
                let params = msg.get("params").cloned().unwrap_or(Value::Null);
                if notif_method == method && msg.get("id").is_none() {
                    return Some(params);
                }
                if msg.get("id").is_none() {
                    self.notifications.push((notif_method.to_owned(), params));
                }
            }
        }
    }
}

async fn spawn_server(
    data_home: &Path,
) -> (
    Wave3aClient,
    CancellationToken,
    tokio::task::JoinHandle<std::io::Result<()>>,
) {
    let (client_stream, server_stream) = tokio::io::duplex(512 * 1024);
    let (server_read, server_write) = tokio::io::split(server_stream);
    let (client_read, client_write) = tokio::io::split(client_stream);
    let shutdown = CancellationToken::new();
    let config = CoreServerConfig {
        reverse_request_timeout: Duration::from_secs(5),
        ..CoreServerConfig::new("0.1.0-test", data_home.to_path_buf())
    };
    let handle = tokio::spawn(serve_io(
        server_read,
        server_write,
        config,
        shutdown.clone(),
    ));
    let mut client = Wave3aClient {
        reader: BufReader::new(client_read),
        writer: client_write,
        next_id: 1,
        notifications: Vec::new(),
        reverse_requests: Vec::new(),
    };
    let init = client
        .call(
            "core.initialize",
            json!({
                "protocolVersion": PROTOCOL_VERSION,
                "client": { "name": "wave3a-test", "version": "0.1.0" },
            }),
        )
        .await;
    assert!(init["error"].is_null(), "init failed: {init}");
    (client, shutdown, handle)
}

fn run_git(dir: &Path, args: &[&str]) {
    let status = Command::new("git")
        .args(args)
        .current_dir(dir)
        .env("GIT_AUTHOR_NAME", "Wave3A Test")
        .env("GIT_AUTHOR_EMAIL", "wave3a@example.test")
        .env("GIT_COMMITTER_NAME", "Wave3A Test")
        .env("GIT_COMMITTER_EMAIL", "wave3a@example.test")
        .status()
        .expect("spawn git");
    assert!(status.success(), "git {args:?} failed in {}", dir.display());
}

// 1x1 transparent PNG
const TINY_PNG: &[u8] = &[
    0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48, 0x44, 0x52,
    0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1F, 0x15, 0xC4,
    0x89, 0x00, 0x00, 0x00, 0x0A, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9C, 0x63, 0x00, 0x01, 0x00, 0x00,
    0x05, 0x00, 0x01, 0x0D, 0x0A, 0x2D, 0xB4, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4E, 0x44, 0xAE,
    0x42, 0x60, 0x82,
];

#[tokio::test]
async fn wave3a_t1_file_fs_notify_git_and_security() {
    let temp = TempDir::new().unwrap();
    let home = temp.path().join("home");
    let ws = temp.path().join("repo-workspace");
    let outside = temp.path().join("outside-secret");
    fs::create_dir_all(&home).unwrap();
    fs::create_dir_all(&ws).unwrap();
    fs::create_dir_all(&outside).unwrap();
    fs::write(outside.join("secret.txt"), "top-secret-outside-workspace").unwrap();

    // Seed an isolated git repository inside workspace.
    run_git(&ws, &["init", "-b", "main"]);
    fs::write(ws.join("README.md"), "# Wave 3A Repo\n").unwrap();
    fs::write(ws.join("logo.png"), TINY_PNG).unwrap();
    run_git(&ws, &["add", "."]);
    run_git(&ws, &["commit", "-m", "initial commit"]);

    let ws_canon = fs::canonicalize(&ws).unwrap();
    let ws_str = ws_canon.to_string_lossy().into_owned();

    let (mut client, _shutdown, server_handle) = spawn_server(&home).await;

    // Bind a project Bot so project.git.* & documentReference workspace resolution work.
    let created = client
        .call(
            "project.bot.create",
            json!({ "path": ws_str, "name": "Wave3A Bot", "startFamiliarize": false }),
        )
        .await;
    assert!(created["error"].is_null(), "bot create failed: {created}");
    assert_eq!(
        created["result"]["ok"], true,
        "bot create result: {created}"
    );
    let workspace_id = created["result"]["profile"]["workspaceId"]
        .as_str()
        .expect("workspaceId")
        .to_owned();
    let conversation_id = created["result"]["profile"]["agentConversationId"]
        .as_str()
        .expect("conversationId")
        .to_owned();

    // 1. fs.mkdir + file.write + fs.exists + file.read + fs.read_dir
    let sub_dir = ws_canon.join("docs");
    let mk = client
        .call(
            "fs.mkdir",
            json!({ "absPath": sub_dir.to_string_lossy(), "workspaceRoot": ws_str }),
        )
        .await["result"]
        .clone();
    assert_eq!(mk["ok"], true, "fs.mkdir failed: {mk}");

    let note_path = sub_dir.join("hello.md");
    let wr = client
        .call(
            "file.write",
            json!({
                "absPath": note_path.to_string_lossy(),
                "workspaceRoot": ws_str,
                "content": "hello from rust core\n",
            }),
        )
        .await["result"]
        .clone();
    assert_eq!(wr["ok"], true, "file.write failed: {wr}");

    let ex = client
        .call(
            "fs.exists",
            json!({ "absPath": note_path.to_string_lossy(), "workspaceRoot": ws_str }),
        )
        .await["result"]
        .clone();
    assert_eq!(ex["exists"], true, "fs.exists failed: {ex}");

    let rd = client
        .call(
            "file.read",
            json!({ "absPath": note_path.to_string_lossy(), "workspaceRoot": ws_str }),
        )
        .await["result"]
        .clone();
    assert_eq!(rd["ok"], true, "file.read failed: {rd}");
    assert_eq!(rd["content"], "hello from rust core\n");

    let listing = client
        .call(
            "fs.read_dir",
            json!({ "absPath": sub_dir.to_string_lossy(), "workspaceRoot": ws_str }),
        )
        .await["result"]
        .clone();
    assert_eq!(listing["ok"], true, "fs.read_dir failed: {listing}");
    assert!(
        listing["entries"]
            .as_array()
            .unwrap()
            .iter()
            .any(|e| e["name"] == "hello.md"),
        "expected hello.md in listing: {listing}"
    );

    // 2. file.request_preview + file.read_image_data_url + resource_window.read
    // For workspace files, file.request_preview expects { senderId, conversationId, reference }
    // (returns ok: true with previewToken for verified external preview or workspace-scoped status).
    let preview = client
        .call(
            "file.request_preview",
            json!({
                "senderId": "test-sender-1",
                "conversationId": conversation_id,
                "reference": {
                    "workspaceId": workspace_id,
                    "path": note_path.to_string_lossy(),
                },
            }),
        )
        .await["result"]
        .clone();
    assert!(
        preview.get("ok").is_some() && preview["status"] != "scope_denied",
        "file.request_preview must resolve Bot scope (not scope_denied): {preview}"
    );

    let img = client
        .call(
            "file.read_image_data_url",
            json!({
                "absPath": ws_canon.join("logo.png").to_string_lossy(),
                "workspaceRoot": ws_str,
            }),
        )
        .await["result"]
        .clone();
    assert_eq!(img["ok"], true, "file.read_image_data_url failed: {img}");
    assert!(
        img["dataUrl"]
            .as_str()
            .unwrap_or("")
            .starts_with("data:image/png;base64,"),
        "unexpected image dataUrl: {img}"
    );

    let rw = client
        .call(
            "resource_window.read",
            json!({
                "captured": {
                    "owner": { "workspaceId": workspace_id },
                    "resource": {
                        "kind": "document",
                        "reference": {
                            "workspaceId": workspace_id,
                            "path": "README.md",
                        },
                    },
                },
                "request": { "operation": "content" },
            }),
        )
        .await["result"]
        .clone();
    assert_eq!(rw["ok"], true, "resource_window.read failed: {rw}");
    assert!(
        rw["document"]["content"]
            .as_str()
            .unwrap_or("")
            .contains("Wave 3A Repo"),
        "unexpected resource_window.read content: {rw}"
    );

    // 3. Negative security tests: path traversal `../` & symlink escape outside workspace MUST be denied.
    let traversal_path = format!("{}/../outside-secret/secret.txt", ws_str);
    let trav = client
        .call(
            "file.read",
            json!({ "absPath": traversal_path, "workspaceRoot": ws_str }),
        )
        .await["result"]
        .clone();
    assert_eq!(trav["ok"], false, "path traversal must be rejected: {trav}");

    #[cfg(unix)]
    {
        let escape_link = ws_canon.join("escape-link.txt");
        std::os::unix::fs::symlink(outside.join("secret.txt"), &escape_link).unwrap();
        let sym_read = client
            .call(
                "file.read",
                json!({ "absPath": escape_link.to_string_lossy(), "workspaceRoot": ws_str }),
            )
            .await["result"]
            .clone();
        assert_eq!(
            sym_read["ok"], false,
            "symlink escape read must be rejected: {sym_read}"
        );
        let sym_write = client
            .call(
                "file.write",
                json!({
                    "absPath": escape_link.to_string_lossy(),
                    "workspaceRoot": ws_str,
                    "content": "pwned",
                }),
            )
            .await["result"]
            .clone();
        assert_eq!(
            sym_write["ok"], false,
            "symlink escape write must be rejected: {sym_write}"
        );
        assert_eq!(
            fs::read_to_string(outside.join("secret.txt")).unwrap(),
            "top-secret-outside-workspace"
        );
    }

    // 4. fs.watch_dirs (Rust `notify`) -> write real file -> receive `fs.dir_changed` notification!
    let watch_res = client
        .call(
            "fs.watch_dirs",
            json!({ "paths": [sub_dir.to_string_lossy()], "workspaceRoot": ws_str }),
        )
        .await["result"]
        .clone();
    assert_eq!(watch_res["ok"], true, "fs.watch_dirs failed: {watch_res}");

    // Trigger a real filesystem modification inside watched directory.
    fs::write(sub_dir.join("watched-event.txt"), "trigger notify").unwrap();
    let notif = client
        .wait_for_notification("fs.dir_changed", Duration::from_secs(5))
        .await
        .expect("expected fs.dir_changed notification from Rust notify watcher");
    assert!(
        notif["dirPath"]
            .as_str()
            .is_some_and(|p| p.contains("docs")),
        "unexpected fs.dir_changed payload: {notif}"
    );

    // Cleanly stop watching.
    let unwatch = client.call("fs.watch_dirs", json!({ "paths": [] })).await["result"].clone();
    assert_eq!(unwatch["ok"], true, "unwatch failed: {unwatch}");

    // 5. Git & Project-Git RPCs + negative flag-injection tests!
    fs::write(ws_canon.join("README.md"), "# Wave 3A Repo\nupdated line\n").unwrap();

    let diff = client
        .call(
            "git.diff",
            json!({
                "absPath": ws_canon.join("README.md").to_string_lossy(),
                "workspaceRoot": ws_str,
            }),
        )
        .await["result"]
        .clone();
    assert_eq!(diff["ok"], true, "git.diff failed: {diff}");
    assert!(
        diff["diffText"]
            .as_str()
            .unwrap_or("")
            .contains("+updated line"),
        "unexpected git.diff: {diff}"
    );

    // Desktop sends the exact task scope, never the open document.
    let plans = home.join("goal-plans");
    fs::create_dir_all(&plans).unwrap();
    let oid = std::process::Command::new("git")
        .current_dir(&ws_canon)
        .args(["rev-parse", "HEAD"])
        .output()
        .unwrap();
    let baseline = String::from_utf8(oid.stdout).unwrap();
    fs::write(plans.join("test-plan.json"),json!({"planId":"test-plan","delegationOrigin":{"workspaceId":workspace_id,"sessionId":"review"},"deliveryBinding":{"baselineCommit":baseline.trim(),"executionIsolation":"worktree","worktreePath":ws_canon}}).to_string()).unwrap();
    let mut task_file = json!({"documentReference":{"workspaceId":workspace_id,"task":{"planId":"test-plan","sessionId":"review"},"path":ws_canon.join("README.md"),"kind":"file"}});
    let exact = client.call("git.diff", task_file.clone()).await["result"].clone();
    assert_eq!(
        exact["resolvedPath"], task_file["documentReference"]["path"],
        "{exact}"
    );
    assert!(
        exact["diffText"]
            .as_str()
            .unwrap()
            .contains("+updated line")
    );
    task_file["documentReference"]["task"]["sessionId"] = json!("different");
    assert_ne!(
        client.call("git.diff", task_file).await["result"]["ok"],
        true
    );
    // Commit change so git.diff_range HEAD~1..HEAD has real diff.
    run_git(&ws_canon, &["add", "README.md"]);
    run_git(&ws_canon, &["commit", "-m", "second commit"]);

    let diff_range = client
        .call(
            "git.diff_range",
            json!({
                "workspaceRoot": ws_str,
                "fromRef": "HEAD~1",
                "toRef": "HEAD",
            }),
        )
        .await["result"]
        .clone();
    assert_eq!(
        diff_range["ok"], true,
        "git.diff_range failed: {diff_range}"
    );
    assert!(
        diff_range["diffText"]
            .as_str()
            .unwrap_or("")
            .contains("+updated line"),
        "unexpected git.diff_range: {diff_range}"
    );

    let branches = client
        .call("git.list_branches", json!({ "workspaceRoot": ws_str }))
        .await["result"]
        .clone();
    assert_eq!(branches["ok"], true, "git.list_branches failed: {branches}");
    assert_eq!(branches["current"], "main");

    let created_br = client
        .call(
            "git.create_branch",
            json!({ "workspaceRoot": ws_str, "name": "feat/wave3a-ok" }),
        )
        .await["result"]
        .clone();
    assert_eq!(
        created_br["ok"], true,
        "git.create_branch failed: {created_br}"
    );
    assert_eq!(created_br["status"], "created");
    assert_eq!(created_br["name"], "feat/wave3a-ok");

    // Negative Git flag-injection checks (`-evil`, `--upload-pack=x`).
    for evil in ["-evil", "--upload-pack=id", "-c", "bad..ref"] {
        let bad_git = client
            .call(
                "git.create_branch",
                json!({ "workspaceRoot": ws_str, "name": evil }),
            )
            .await["result"]
            .clone();
        assert_eq!(
            bad_git["ok"], false,
            "git.create_branch must reject flag-injection branch {evil}: {bad_git}"
        );

        let bad_proj = client
            .call(
                "project.git.create_branch",
                json!({
                    "workspaceId": workspace_id,
                    "repoKey": ".",
                    "name": evil,
                }),
            )
            .await["result"]
            .clone();
        assert_eq!(
            bad_proj["ok"], false,
            "project.git.create_branch must reject flag-injection branch {evil}: {bad_proj}"
        );
    }

    // Project-Git status / overview / branches / create_branch / switch_branch / set_default_base
    let pg_status = client
        .call("project.git.status", json!({ "workspaceId": workspace_id }))
        .await["result"]
        .clone();
    assert_eq!(
        pg_status["isGitRepo"], true,
        "project.git.status: {pg_status}"
    );

    let pg_overview = client
        .call(
            "project.git.overview",
            json!({ "workspaceId": workspace_id }),
        )
        .await["result"]
        .clone();
    assert_eq!(
        pg_overview["ok"], true,
        "project.git.overview: {pg_overview}"
    );

    let pg_branches = client
        .call(
            "project.git.branches",
            json!({ "workspaceId": workspace_id, "repoKey": "." }),
        )
        .await["result"]
        .clone();
    assert_eq!(
        pg_branches["ok"], true,
        "project.git.branches: {pg_branches}"
    );

    let pg_create = client
        .call(
            "project.git.create_branch",
            json!({
                "workspaceId": workspace_id,
                "repoKey": ".",
                "name": "feat/project-git-test",
                "startPoint": "main",
            }),
        )
        .await["result"]
        .clone();
    assert_eq!(
        pg_create["ok"], true,
        "project.git.create_branch: {pg_create}"
    );

    let pg_switch = client
        .call(
            "project.git.switch_branch",
            json!({
                "workspaceId": workspace_id,
                "repoKey": ".",
                "branch": "main",
            }),
        )
        .await["result"]
        .clone();
    assert_eq!(
        pg_switch["ok"], true,
        "project.git.switch_branch: {pg_switch}"
    );

    let pg_base = client
        .call(
            "project.git.set_default_base",
            json!({
                "workspaceId": workspace_id,
                "repoKey": ".",
                "baseRef": "main",
            }),
        )
        .await["result"]
        .clone();
    assert_eq!(
        pg_base["ok"], true,
        "project.git.set_default_base: {pg_base}"
    );

    // Clean shutdown
    let sd = client.call("core.shutdown", json!({})).await;
    assert!(sd["error"].is_null(), "shutdown failed: {sd}");
    drop(client);
    let _ = timeout(Duration::from_secs(5), server_handle).await;
}

#[tokio::test]
async fn wave3a_t2_resource_edit_full_lifecycle_sqlite_and_notifications() {
    let temp = TempDir::new().unwrap();
    let home = temp.path().join("home");
    let ws = temp.path().join("edit-workspace");
    fs::create_dir_all(&home).unwrap();
    fs::create_dir_all(&ws).unwrap();
    let target_file = ws.join("notes.md");
    fs::write(&target_file, "line one\nline two\n").unwrap();
    let ws_canon = fs::canonicalize(&ws).unwrap();

    let (mut client, _shutdown, server_handle) = spawn_server(&home).await;

    let created = client
        .call(
            "project.bot.create",
            json!({ "path": ws_canon.to_string_lossy(), "name": "Edit Bot", "startFamiliarize": false }),
        )
        .await["result"]
        .clone();
    assert_eq!(created["ok"], true, "bot create failed: {created}");
    let workspace_id = created["profile"]["workspaceId"]
        .as_str()
        .unwrap()
        .to_owned();
    let conversation_id = created["profile"]["agentConversationId"]
        .as_str()
        .expect("conversationId")
        .to_owned();

    // Update access policy via project.access.update (verify permission challenge/decision flow!).
    let pol = client
        .call(
            "project.access.update",
            json!({
                "workspaceId": workspace_id,
                "expectedRevision": 0,
                "accessLevel": "ask_before_local",
            }),
        )
        .await;
    assert!(
        pol["error"].is_null(),
        "project.access.update failed: {pol}"
    );

    // First read file via file.read with documentReference to obtain exact observation fields.
    let doc_ref = json!({
        "kind": "file",
        "workspaceId": workspace_id,
        "path": "notes.md",
    });
    let file_obs = client
        .call("file.read", json!({ "documentReference": doc_ref }))
        .await["result"]
        .clone();
    assert_eq!(
        file_obs["ok"], true,
        "file.read observation failed: {file_obs}"
    );
    let resource_id = file_obs["observation"]["resourceId"]
        .as_str()
        .expect("resourceId")
        .to_owned();
    let content_version = file_obs["observation"]["contentVersion"]
        .as_str()
        .expect("contentVersion")
        .to_owned();

    let source = json!({
        "kind": "document",
        "reference": {
            "workspaceId": workspace_id,
            "path": "notes.md",
            "expectedObservation": {
                "resourceId": resource_id,
                "contentVersion": content_version,
            },
        },
        "observed": {
            "resourceId": resource_id,
            "contentVersion": content_version,
        },
    });
    let _ = conversation_id;

    // 1. Open view A & acquire writer
    let open_a = client
        .call(
            "resource_edit.open",
            json!({
                "senderId": "view-a",
                "senderRole": "main",
                "request": { "requestId": "req-open-a", "source": source },
            }),
        )
        .await["result"]
        .clone();
    assert_eq!(open_a["ok"], true, "resource_edit.open A failed: {open_a}");
    let handle_a = open_a["handle"].clone();
    let draft_id = open_a["draft"]["id"].as_str().unwrap().to_owned();

    let acq_a = client
        .call(
            "resource_edit.acquire",
            json!({
                "senderId": "view-a",
                "senderRole": "main",
                "request": { "handle": handle_a },
            }),
        )
        .await["result"]
        .clone();
    assert_eq!(acq_a["ok"], true, "acquire A failed: {acq_a}");
    let writer_a = acq_a["writer"].clone();

    // 2. Concurrent second view B: acquire without takeover MUST fail with busy, succeed with takeover: true!
    let open_b = client
        .call(
            "resource_edit.open",
            json!({
                "senderId": "view-b",
                "senderRole": "main",
                "request": { "requestId": "req-open-b", "source": source },
            }),
        )
        .await["result"]
        .clone();
    assert_eq!(open_b["ok"], true, "resource_edit.open B failed: {open_b}");
    let handle_b = open_b["handle"].clone();

    let busy = client
        .call(
            "resource_edit.acquire",
            json!({
                "senderId": "view-b",
                "senderRole": "main",
                "request": { "handle": handle_b, "takeover": false },
            }),
        )
        .await["result"]
        .clone();
    assert_eq!(
        busy["ok"], false,
        "concurrent acquire without takeover must fail: {busy}"
    );

    let takeover_b = client
        .call(
            "resource_edit.acquire",
            json!({
                "senderId": "view-b",
                "senderRole": "main",
                "request": { "handle": handle_b, "takeover": true },
            }),
        )
        .await["result"]
        .clone();
    assert_eq!(takeover_b["ok"], true, "takeover B failed: {takeover_b}");
    let writer_b = takeover_b["writer"].clone();

    // 3. Save draft via view B (check SQLite persistence & resource_edit.changed notification)
    let saved = client
        .call(
            "resource_edit.save",
            json!({
                "senderId": "view-b",
                "senderRole": "main",
                "request": {
                    "handle": handle_b,
                    "writer": writer_b,
                    "revision": 0,
                    "text": "line one\nline two edited by rust core\n",
                },
            }),
        )
        .await["result"]
        .clone();
    assert_eq!(saved["ok"], true, "resource_edit.save failed: {saved}");
    assert_eq!(saved["saved"]["revision"], 1);

    let read_b = client
        .call(
            "resource_edit.read",
            json!({
                "senderId": "view-b",
                "senderRole": "main",
                "request": { "handle": handle_b },
            }),
        )
        .await["result"]
        .clone();
    assert_eq!(read_b["ok"], true, "resource_edit.read failed: {read_b}");
    assert_eq!(
        read_b["draft"]["text"],
        "line one\nline two edited by rust core\n"
    );

    let listed = client
        .call(
            "resource_edit.list",
            json!({
                "senderId": "view-b",
                "senderRole": "main",
                "request": { "workspaceId": workspace_id },
            }),
        )
        .await["result"]
        .clone();
    assert_eq!(listed["ok"], true, "resource_edit.list failed: {listed}");
    assert!(
        listed["drafts"]
            .as_array()
            .unwrap()
            .iter()
            .any(|d| d["id"] == draft_id),
        "draft missing from list: {listed}"
    );

    // 4. Submit with ask_before_local -> receive permission challenge -> approve -> verify real file updated on disk!
    let submit_res = client
        .call(
            "resource_edit.submit",
            json!({
                "senderId": "view-b",
                "senderRole": "main",
                "request": {
                    "handle": handle_b,
                    "writer": writer_b,
                    "revision": 1,
                    "requestId": "req-submit-1",
                },
            }),
        )
        .await["result"]
        .clone();
    assert_eq!(
        submit_res["ok"], true,
        "resource_edit.submit failed: {submit_res}"
    );

    // Wait for either permission challenge (approve it!) or execution completion.
    let mut approved_challenge = false;
    let mut op_status = submit_res.clone();
    for _ in 0..120 {
        op_status = client
            .call(
                "resource_edit.operation_status",
                json!({
                    "senderId": "view-b",
                    "senderRole": "main",
                    "request": { "handle": handle_b, "requestId": "req-submit-1" },
                }),
            )
            .await["result"]
            .clone();
        assert_eq!(
            op_status["ok"], true,
            "operation_status failed: {op_status}"
        );
        if !approved_challenge && op_status["permission"].is_object() {
            let challenge = op_status["permission"].clone();
            let dec = client
                .call(
                    "resource_edit.decide_submission_permission",
                    json!({
                        "senderId": "view-b",
                        "senderRole": "main",
                        "request": {
                            "handle": handle_b,
                            "requestId": "req-submit-1",
                            "challengeId": challenge["challengeId"],
                            "argsDigest": challenge["argsDigest"],
                            "allow": true,
                        },
                    }),
                )
                .await["result"]
                .clone();
            assert_eq!(
                dec["ok"], true,
                "decide_submission_permission failed: {dec}"
            );
            approved_challenge = true;
        }
        if op_status["hasActualResult"] == true && op_status["live"] == false {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert_eq!(
        op_status["hasActualResult"], true,
        "submission did not finish in time: {op_status}"
    );

    let exec_res = client
        .call(
            "resource_edit.execution",
            json!({
                "senderId": "view-b",
                "senderRole": "main",
                "request": { "handle": handle_b, "requestId": "req-submit-1" },
            }),
        )
        .await["result"]
        .clone();
    assert_eq!(exec_res["ok"], true, "execution failed: {exec_res}");

    let sub_res = client
        .call(
            "resource_edit.submission",
            json!({
                "senderId": "view-b",
                "senderRole": "main",
                "request": { "handle": handle_b, "requestId": "req-submit-1" },
            }),
        )
        .await["result"]
        .clone();
    assert_eq!(sub_res["ok"], true, "submission failed: {sub_res}");

    // Confirm real file mutation happened on disk!
    assert_eq!(
        fs::read_to_string(&target_file).unwrap(),
        "line one\nline two edited by rust core\n"
    );

    // 5. History, delivery snapshot (if emitted), archive, cleanup, close + check resource_edit.changed notification & SQLite user_version = 2
    let hist = client
        .call(
            "resource_edit.history",
            json!({
                "senderId": "view-b",
                "senderRole": "main",
                "request": { "workspaceId": workspace_id },
            }),
        )
        .await["result"]
        .clone();
    assert_eq!(hist["ok"], true, "history failed: {hist}");
    if let Some(snap_id) = hist["items"]
        .as_array()
        .and_then(|arr| arr.first())
        .and_then(|item| item["snapshotId"].as_str())
    {
        let snap = client
            .call(
                "resource_edit.snapshot",
                json!({
                    "senderId": "view-b",
                    "senderRole": "main",
                    "request": { "workspaceId": workspace_id, "id": snap_id },
                }),
            )
            .await["result"]
            .clone();
        assert_eq!(snap["ok"], true, "resource_edit.snapshot failed: {snap}");
    }

    let archived = client
        .call(
            "resource_edit.archive",
            json!({
                "senderId": "view-b",
                "senderRole": "main",
                "request": { "workspaceId": workspace_id, "requestId": "req-submit-1" },
            }),
        )
        .await["result"]
        .clone();
    assert_eq!(archived["ok"], true, "archive failed: {archived}");

    let cleaned = client
        .call(
            "resource_edit.cleanup",
            json!({
                "senderId": "view-b",
                "senderRole": "main",
                "request": { "workspaceId": workspace_id, "requestIds": ["req-submit-1"] },
            }),
        )
        .await["result"]
        .clone();
    assert_eq!(cleaned["ok"], true, "cleanup failed: {cleaned}");

    let closed_a = client
        .call(
            "resource_edit.close",
            json!({
                "senderId": "view-a",
                "senderRole": "main",
                "request": { "handle": handle_a },
            }),
        )
        .await["result"]
        .clone();
    assert_eq!(closed_a["ok"], true, "close A failed: {closed_a}");
    let _ = writer_a;

    // Verify `resource_edit.changed` notification was pushed by Rust Core!
    let changed_notif = client
        .wait_for_notification("resource_edit.changed", Duration::from_secs(2))
        .await;
    assert!(
        changed_notif.is_some(),
        "expected resource_edit.changed notification from Rust Core"
    );

    // Verify SQLite on-disk schema version == 2 in isolated project-runtime!
    let db_path = home
        .join("project-runtime")
        .join(&workspace_id)
        .join("resource-edits")
        .join("store.sqlite");
    assert!(
        db_path.is_file(),
        "expected resource-edits SQLite at {}",
        db_path.display()
    );
    let conn = Connection::open(&db_path).unwrap();
    let user_version: u32 = conn
        .query_row("PRAGMA user_version", [], |r| r.get(0))
        .unwrap();
    assert_eq!(
        user_version, 2,
        "resource-edits SQLite user_version must stay 2"
    );

    let sd = client.call("core.shutdown", json!({})).await;
    assert!(sd["error"].is_null());
    drop(client);
    let _ = timeout(Duration::from_secs(5), server_handle).await;
}

#[tokio::test]
async fn wave3a_t3_interactive_results_openui_without_reverse_callback() {
    let temp = TempDir::new().unwrap();
    let home = temp.path().join("home");
    let ws = temp.path().join("interactive-workspace");
    fs::create_dir_all(&home).unwrap();
    fs::create_dir_all(&ws).unwrap();
    let ws_canon = fs::canonicalize(&ws).unwrap();

    let (mut client, _shutdown, server_handle) = spawn_server(&home).await;

    let created = client
        .call(
            "project.bot.create",
            json!({ "path": ws_canon.to_string_lossy(), "name": "OpenUI Bot", "startFamiliarize": false }),
        )
        .await["result"]
        .clone();
    assert_eq!(created["ok"], true, "bot create failed: {created}");
    let workspace_id = created["profile"]["workspaceId"]
        .as_str()
        .unwrap()
        .to_owned();
    let conversation_id = created["profile"]["agentConversationId"]
        .as_str()
        .expect("conversationId")
        .to_owned();

    // 1. Validate valid OpenUI DSL purely inside Rust Core (zero reverse callbacks!).
    let valid_program = "$x=2\n$name=\"Trial\"\nroot=Col([Title($name),Input(\"name\",\"Trial name\",$name),NumberInput(\"x\",\"Divisor\",$x,0,10,1),Metric(\"Ratio\",10/$x)])";
    let valid_draft = json!({
        "title": "Budget Trial",
        "textFallback": "Unverified saved trial.",
        "program": valid_program,
    });
    let validated = client
        .call(
            "interactive_results.validate_draft",
            json!({ "draft": valid_draft, "bindings": {} }),
        )
        .await["result"]
        .clone();
    assert_eq!(
        validated["ok"], true,
        "valid OpenUI draft must pass: {validated}"
    );
    let content = validated["result"].clone();
    assert_eq!(
        content["specHash"],
        "sha256:37505cc28779ca4e18facf09edb86db7a01a64d58b0acc22841b168707dc3d24"
    );

    // 2. Negative OpenUI ADR 118 security tests: disallowed component, script/proto key, governance state, deep nesting, div-by-zero!
    let deep_nesting = format!(
        "root={}{}{}",
        "Col([".repeat(30),
        "Text(\"deep\")",
        "])".repeat(30)
    );
    let malicious_programs = [
        (
            "disallowed component",
            "root=HtmlView(\"<script>alert(1)</script>\")",
        ),
        ("disallowed Query", "root=Query(\"SELECT * FROM secrets\")"),
        (
            "governance state name",
            "$permission=true\nroot=Text(\"bad\")",
        ),
        (
            "governance grant state",
            "$grant=\"allow\"\nroot=Text(\"bad\")",
        ),
        (
            "governance approval state",
            "$approval=1\nroot=Text(\"bad\")",
        ),
        ("excessive AST depth", deep_nesting.as_str()),
        ("division by zero", "$x=0\nroot=Metric(\"Bad\",10/$x)"),
    ];
    for (label, bad_program) in malicious_programs {
        let rej = client
            .call(
                "interactive_results.validate_draft",
                json!({
                    "draft": {
                        "title": "Bad Trial",
                        "textFallback": "fallback",
                        "program": bad_program,
                    },
                    "bindings": {},
                }),
            )
            .await["result"]
            .clone();
        assert_eq!(
            rej["ok"], false,
            "malicious OpenUI case '{label}' must be rejected: {rej}"
        );
    }

    // 3. Publish validated result into InteractiveResultStore and reconcile pending -> published.
    let store = InteractiveResultStore::new(&home);
    let owner = InteractiveOwner {
        workspace_id: workspace_id.clone(),
        conversation_id: conversation_id.clone(),
    };
    let published = store
        .commit_validated_publication(
            &ValidatedPublicationRequest {
                owner: owner.clone(),
                source: InteractiveResultSource {
                    conversation_id: "worker-1".into(),
                    plan_id: "plan-1".into(),
                    session_id: "sess-1".into(),
                    tool_call_id: "call-pub-wave3a".into(),
                    execution_epoch: Some("epoch-1".into()),
                },
                publication_kind: "create".into(),
                base: None,
                normalized_draft: valid_draft,
                validated_content: content,
                provenance: vec![],
                data_level: "D3_private".into(),
                grant_id: "grant-wave3a".into(),
                stream_id: None,
            },
            true,
        )
        .expect("commit_validated_publication");
    store.reconcile_pending(&owner).expect("reconcile_pending");
    let reference: InteractiveResultReference =
        serde_json::from_value(published["reference"].clone()).unwrap();
    let ref_json = serde_json::to_value(&reference).unwrap();

    // 4. Full 12-channel InteractiveResults + ResourcePresentation lifecycle over pure Rust RPC!
    let opened = client
        .call(
            "interactive_results.open",
            json!({
                "senderId": "main-win-1",
                "senderRole": "main",
                "request": { "reference": ref_json, "requestId": "open-req-1" },
            }),
        )
        .await["result"]
        .clone();
    assert_eq!(
        opened["ok"], true,
        "interactive_results.open failed: {opened}"
    );
    let handle = opened["handle"].clone();

    let state_0 = client
        .call(
            "interactive_results.read_state",
            json!({
                "senderId": "main-win-1",
                "senderRole": "main",
                "request": { "handle": handle },
            }),
        )
        .await["result"]
        .clone();
    assert_eq!(state_0["ok"], true, "read_state failed: {state_0}");
    assert_eq!(state_0["state"]["values"]["$x"], 2);

    let versions = client
        .call(
            "interactive_results.read_versions",
            json!({
                "senderId": "main-win-1",
                "senderRole": "main",
                "request": { "handle": handle },
            }),
        )
        .await["result"]
        .clone();
    assert_eq!(versions["ok"], true, "read_versions failed: {versions}");
    assert_eq!(versions["versions"]["reference"], ref_json);
    assert_eq!(versions["versions"]["head"], ref_json);

    let acq = client
        .call(
            "interactive_results.acquire",
            json!({
                "senderId": "main-win-1",
                "senderRole": "main",
                "request": { "handle": handle, "expectedRevision": 0 },
            }),
        )
        .await["result"]
        .clone();
    assert_eq!(acq["ok"], true, "acquire failed: {acq}");
    let writer = acq["writer"].clone();

    // Negative state admission test: credential secret MUST be blocked!
    let secret_save = client
        .call(
            "interactive_results.save",
            json!({
                "senderId": "main-win-1",
                "senderRole": "main",
                "request": {
                    "handle": handle,
                    "writer": writer,
                    "expectedRevision": 0,
                    "requestId": "save-secret-blocked",
                    "values": { "$x": 2, "$name": "sk-examplecredential012345678901234567890" },
                    "inputDrafts": {},
                },
            }),
        )
        .await["result"]
        .clone();
    assert_eq!(
        secret_save["ok"], false,
        "credential secret in interactive state must be rejected: {secret_save}"
    );

    // Valid save -> stateRevision 1
    let saved = client
        .call(
            "interactive_results.save",
            json!({
                "senderId": "main-win-1",
                "senderRole": "main",
                "request": {
                    "handle": handle,
                    "writer": writer,
                    "expectedRevision": 0,
                    "requestId": "save-ok-1",
                    "values": { "$x": 5, "$name": "Updated Trial" },
                    "inputDrafts": {},
                },
            }),
        )
        .await["result"]
        .clone();
    assert_eq!(
        saved["ok"], true,
        "interactive_results.save failed: {saved}"
    );
    assert_eq!(saved["state"]["stateRevision"], 1);
    assert_eq!(saved["state"]["values"]["$x"], 5);
    let state_digest = saved["state"]["stateDigest"].as_str().unwrap().to_owned();

    // prepare_followup (runs pure Rust describe_state — zero Electron callbacks!)
    let followup = client
        .call(
            "interactive_results.prepare_followup",
            json!({
                "senderId": "main-win-1",
                "senderRole": "main",
                "request": {
                    "handle": handle,
                    "stateRevision": 1,
                    "stateDigest": state_digest,
                    "fields": ["$x", "$name"],
                    "requestId": "followup-req-1",
                },
            }),
        )
        .await["result"]
        .clone();
    assert_eq!(followup["ok"], true, "prepare_followup failed: {followup}");
    assert!(
        followup["followup"]["excerpt"]
            .as_str()
            .unwrap_or("")
            .contains("Divisor: 5"),
        "unexpected followup excerpt: {followup}"
    );

    let draft_prep = client
        .call(
            "interactive_results.prepare_draft",
            json!({
                "senderId": "main-win-1",
                "senderRole": "main",
                "request": {
                    "handle": handle,
                    "followupId": "followup-req-1",
                },
            }),
        )
        .await["result"]
        .clone();
    assert_eq!(draft_prep["ok"], true, "prepare_draft failed: {draft_prep}");

    let released = client
        .call(
            "interactive_results.release",
            json!({
                "senderId": "main-win-1",
                "senderRole": "main",
                "request": { "handle": handle },
            }),
        )
        .await["result"]
        .clone();
    assert_eq!(released["ok"], true, "release failed: {released}");

    // resource_presentation.{write_layout, read_layout}
    let owner_json = json!({ "workspaceId": workspace_id, "conversationId": conversation_id });
    let write_layout = client
        .call(
            "resource_presentation.write_layout",
            json!({
                "senderId": "main-win-1",
                "senderRole": "main",
                "request": {
                    "owner": owner_json,
                    "expectedRevision": 0,
                    "order": [],
                    "recent": [],
                    "interactive": {
                        "activeTabId": "tab-1",
                        "tabs": [{
                            "id": "tab-1",
                            "reference": ref_json,
                            "title": "Budget Trial",
                            "navigation": { "top": 240, "left": 0 },
                        }],
                    },
                },
            }),
        )
        .await["result"]
        .clone();
    assert_eq!(
        write_layout["ok"], true,
        "resource_presentation.write_layout failed: {write_layout}"
    );
    assert_eq!(write_layout["snapshot"]["revision"], 1);

    let read_layout = client
        .call(
            "resource_presentation.read_layout",
            json!({
                "senderId": "main-win-1",
                "senderRole": "main",
                "request": { "owner": owner_json },
            }),
        )
        .await["result"]
        .clone();
    assert_eq!(
        read_layout["ok"], true,
        "resource_presentation.read_layout failed: {read_layout}"
    );
    assert_eq!(
        read_layout["snapshot"]["interactive"]["tabs"][0]["navigation"]["top"],
        240
    );

    // CRITICAL ADR 165 §3.2 ASSERTION: ZERO reverse callbacks sent by Rust Core!
    assert!(
        client.reverse_requests.is_empty(),
        "expected ZERO reverse interactive validation callbacks, got: {:?}",
        client.reverse_requests
    );

    let sd = client.call("core.shutdown", json!({})).await;
    assert!(sd["error"].is_null());
    drop(client);
    let _ = timeout(Duration::from_secs(5), server_handle).await;
}

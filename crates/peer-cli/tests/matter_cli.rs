use peer_project_agent::{NativeProjectHost, matter::MatterService};
use serde_json::{Value, json};
use std::{
    io::{BufRead, BufReader},
    path::Path,
    process::{Child, Command, Stdio},
    time::{Duration, Instant},
};

#[path = "matter_cli/rc55.rs"]
mod rc55;

struct TestDaemon(Child);
impl Drop for TestDaemon {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}
fn start_daemon(home: &Path) -> TestDaemon {
    daemon_with_model(home, None)
}
fn daemon_with_model(home: &Path, endpoint: Option<String>) -> TestDaemon {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_peer-native"));
    cmd.env_remove("PEER_MODEL_API_KEY");
    if let Some(url) = endpoint {
        cmd.env("PEER_MODEL_API_KEY", "fixture")
            .env("PEER_MODEL_ID", "fixture")
            .env("PEER_MODEL_BASE_URL", url);
    }
    let child = cmd
        .args(["core", "--daemon"])
        .env("PEER_AGENT_HOME", home)
        .env("PEER_DATA_HOME", home)
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut daemon = TestDaemon(child);
    let mut line = String::new();
    BufReader::new(daemon.0.stdout.take().unwrap())
        .read_line(&mut line)
        .unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(&line).unwrap()["daemon"],
        true
    );
    rpc(home, "project.bot.hostConfigure", json!({"enabled":true}));
    daemon
}

fn rpc(home: &Path, method: &str, params: Value) -> Value {
    let result = rpc_result(home, method, params);
    assert_eq!(result["ok"], true, "{result}");
    result
}
fn rpc_result(home: &Path, method: &str, params: Value) -> Value {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(async {
            let mut client =
                peer_core_rpc::DaemonClient::connect_data_home(home, "phase3-test", "1", vec![])
                    .await
                    .unwrap();
            let result = client
                .request_with_timeout(method, params, std::time::Duration::from_secs(5))
                .await
                .unwrap()
                .unwrap();

            client.disconnect().await.unwrap();
            result
        })
}

fn command(home: &Path, project: &Path, args: &[&str]) -> (bool, Value) {
    let result = native(home, project, &[&["bots", "matter"], args].concat());
    println!(
        "peer bots matter {args:?} success={} {}",
        result.0, result.1
    );
    result
}
fn native(home: &Path, project: &Path, args: &[&str]) -> (bool, Value) {
    let output = Command::new(env!("CARGO_BIN_EXE_peer-native"))
        .env("PEER_AGENT_HOME", home)
        .env("PEER_DATA_HOME", home)
        .env_remove("PEER_MODEL_API_KEY")
        .current_dir(project)
        .args(args)
        .arg("--json")
        .output()
        .unwrap();
    assert!(
        !output.stdout.is_empty(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    (
        output.status.success(),
        serde_json::from_slice(&output.stdout).unwrap(),
    )
}

#[test]
fn native_matter_commands_resolve_by_number_and_deduplicate_comments() {
    let root = tempfile::tempdir().unwrap();
    let home = root.path().join("data");
    let project = root.path().join("project");
    std::fs::create_dir(&project).unwrap();
    let host = NativeProjectHost::new(&home, "test", None).unwrap();
    let (entry, _) = host.bind_workspace(&project, Some("Matter Bot")).unwrap();
    host.close();
    drop(host);
    let pending = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let _daemon = daemon_with_model(
        &home,
        Some(format!("http://{}/v1", pending.local_addr().unwrap())),
    );
    let created = rpc(
        &home,
        "project.matter.create",
        json!({"workspaceId":entry.workspace_id,"operationId":"seed","brief":{"title":"Verify rollout","goal":"Preserve settings","doneMeans":"Restart retains settings"}}),
    );
    let id = created["matterId"].as_str().unwrap();
    let blocked = Command::new(env!("CARGO_BIN_EXE_peer-native"))
        .env("PEER_AGENT_HOME", &home)
        .args([
            "doctor",
            "migrate-v10",
            "--confirm-offline-isolation",
            "--json",
        ])
        .output()
        .unwrap();
    assert_eq!(
        serde_json::from_slice::<Value>(&blocked.stdout).unwrap()["code"],
        "daemon_active"
    );
    let (ok, list) = command(&home, &project, &["list"]);
    assert!(ok, "{list}");
    assert_eq!(list["active"][0]["matterId"], id);
    let (ok, item) = command(
        &home,
        &project,
        &["show", "#1", "--workspace", &entry.workspace_id],
    );
    assert!(ok, "{item}");
    assert_eq!(item["matter"]["matterId"], id);

    let args = [
        "comment",
        "1",
        "--text",
        "Verify macOS first",
        "--operation-id",
        "native-comment-1",
    ];
    let (ok, comment) = command(&home, &project, &args);
    assert!(ok, "{comment}");
    assert_eq!(command(&home, &project, &args), (true, comment));
    let (_, detail) = command(&home, &project, &["show", id]);
    assert_eq!(detail["activities"].as_array().unwrap().len(), 2);
    assert_eq!(detail["activities"][1]["body"], "Verify macOS first");

    let (ok, missing) = command(&home, &project, &["show", "43"]);
    assert!(!ok);
    assert_eq!(missing["code"], "NOT_FOUND");
    let (ok, conflict) = command(
        &home,
        &project,
        &[
            "comment",
            id,
            "--text",
            "Changed body",
            "--operation-id",
            "native-comment-1",
        ],
    );
    assert!(!ok);
    assert_eq!(conflict["code"], "OPERATION_CONFLICT");
    let before = rpc(
        &home,
        "project.matter.get",
        json!({"workspaceId":entry.workspace_id,"matterId":id}),
    );
    rpc(
        &home,
        "project.matter.update",
        json!({"workspaceId":entry.workspace_id,"matterId":id,
        "operationId":"ask-five","revision":before["matter"]["revision"],"patch":{"decision":{
            "context":"Choose the delivery platform","question":"Which platform first?",
            "options":[{"id":"mac","label":"macOS"},{"id":"win","label":"Windows"}]}}}),
    );
    let (_, detail) = command(&home, &project, &["show", "#1"]);
    let decision = &detail["matter"]["needsYouDecision"];
    let request = decision["requestId"].as_str().unwrap();
    let answer = [
        "answer",
        "#1",
        "--decision-id",
        request,
        "--revision",
        "1",
        "--input-id",
        "reuse",
        "--option-id",
        "mac",
    ];
    let mut stale = answer;
    stale[5] = "2";
    let (accepted, stale_diagnostic) = command(&home, &project, &stale);
    assert!(!accepted);
    assert_eq!(stale_diagnostic["code"], "DECISION_CLOSED");
    assert_eq!(stale_diagnostic["currentDecision"]["requestId"], request);
    let (ok, receipt) = command(&home, &project, &answer);
    assert!(ok, "{receipt}");
    assert_eq!(receipt["inputId"], "reuse");
    assert!(receipt["answerReceiptId"].is_string());
    let (ok, comment) = command(
        &home,
        &project,
        &["comment", id, "--text", "A later revision"],
    );
    assert!(ok && comment["revision"].as_u64() > receipt["revision"].as_u64());
    assert_eq!(command(&home, &project, &answer), (true, receipt));
    let mut conflict = answer;
    conflict[9] = "win";
    let (ok, error) = command(&home, &project, &conflict);
    assert!(!ok);
    assert_eq!(error["code"], "OPERATION_CONFLICT");

    let (ok, stale) = command(
        &home,
        &project,
        &[
            "send",
            id,
            "--text",
            "Stale",
            "--operation-id",
            "stale",
            "--expected-version",
            "999",
        ],
    );
    assert!(!ok, "{stale}");
    assert_eq!(stale["code"], "MATTER_VERSION_CONFLICT", "{stale}");
    let (ok, sent) = command(&home, &project, &["send", id, "--text", "Review rollout"]);
    assert!(ok, "{sent}");
    let input = sent["inputId"].as_str().unwrap();
    assert!(uuid::Uuid::parse_str(input).is_ok());
    let (ok, retry) = native(
        &home,
        &project,
        &[
            "matter",
            "send",
            id,
            "--text",
            "Review rollout",
            "--input-id",
            input,
        ],
    );
    assert!(ok, "{retry}");
    assert_eq!(retry["inputId"], input);
    assert_eq!(retry["operationId"], input);
    assert_eq!(
        command(
            &home,
            &project,
            &[
                "send",
                id,
                "--text",
                "Review rollout",
                "--operation-id",
                input
            ]
        )
        .1["inputId"],
        input
    );
    // Submit accepts the input before the project host commits its history row.
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let history = rpc(
            &home,
            "project.bot.readConversation",
            json!({"workspaceId": entry.workspace_id}),
        );
        let count = history["messages"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|m| m["kind"] == "user_input" && m["content"] == "Review rollout")
            .count();
        assert!(count <= 1, "the retry duplicated the input: {history}");
        if count == 1 {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "the input was not committed: {history}"
        );
        std::thread::sleep(Duration::from_millis(25));
    }
    let (ok, error) = command(&home, &project, &["open", "#1"]);
    assert!(!ok);
    assert_eq!(error["code"], "TTY_REQUIRED");
    assert!(
        error["message"]
            .as_str()
            .unwrap()
            .contains("peer matter show")
    );
}

#[test]
fn workspace_actions_use_device_daemon_and_report_host_failures() {
    let root = tempfile::tempdir().unwrap();
    let home = root.path().join("data");
    let a = root.path().join("a");
    let b = root.path().join("b");
    std::fs::create_dir(&a).unwrap();
    std::fs::create_dir(&b).unwrap();
    let host = NativeProjectHost::new(&home, "test", None).unwrap();
    let (first, _) = host.bind_workspace(&a, Some("Core")).unwrap();
    let (second, _) = host.bind_workspace(&b, Some("Docs")).unwrap();
    host.close();
    let legacy = home.join("automations");
    std::fs::create_dir_all(&legacy).unwrap();
    let now = "2026-12-01T10:00:00.000Z";
    let old = json!({"automationId":"daily","version":1,"name":"Daily","prompt":"Report",
        "workspacePath":a,"schedule":{"kind":"daily","hour":9,"minute":30,"timezone":"Asia/Shanghai"},
        "grant":{"preset":"observe","allowedCapabilityIds":["local.file.read"],"askCapabilityIds":[],
        "blockedCapabilityIds":[],"workspacePath":a,"confirmedAt":now,"version":1},
        "notifications":{"needsAttention":"badge_only","failed":false,"succeeded":false},"budget":{"timeoutMs":60000},
        "missedRunPolicy":"run_latest","overlapPolicy":"queue_latest","status":"active","consecutiveFailures":0,
        "createdAt":now,"updatedAt":now});
    std::fs::write(
        legacy.join("definitions.json"),
        json!({"schemaVersion":1,"definitions":[old]}).to_string(),
    )
    .unwrap();
    let _daemon = start_daemon(&home);
    let cli = |args: &[&str]| {
        let result = native(&home, &a, args);
        println!("{args:?} success={} {}", result.0, result.1);
        result
    };
    let ok = |args: &[&str]| {
        let (ok, value) = cli(args);
        assert!(ok, "{value}");
        value
    };
    let list = ok(&["matter", "list"]);
    assert_eq!(list["schemaVersion"], 1);
    let legacy = ok(&["bots", "matter", "list"]);
    assert_eq!(list["data"]["active"], legacy["active"]);
    assert_eq!(list["data"]["workspaceId"], legacy["workspaceId"]);
    assert_eq!(legacy, ok(&["bot", "matter", "list"]));
    for format in ["json", "html_canvas", "pdf"] {
        let (ok, error) = cli(&[
            "page",
            "create",
            "--format",
            format,
            "--content",
            "{}",
            "--title",
            "Draft",
        ]);
        assert!(!ok);
        assert_eq!(error["code"], "UNSUPPORTED_PAGE_FORMAT");
        assert!(
            error["message"]
                .as_str()
                .unwrap()
                .contains("markdown or html")
        );
    }
    let group = ok(&[
        "group",
        "create",
        "--name",
        "Delivery",
        "--member",
        &first.workspace_id,
        "--member",
        &second.workspace_id,
        "--operation-id",
        "create-group",
    ]);
    let gid = group["meta"]["id"].as_str().unwrap();
    let group = ok(&["group", "get", gid]);
    let revision = group["meta"]["revision"].to_string();
    ok(&[
        "group",
        "update",
        gid,
        "--expected-revision",
        &revision,
        "--name",
        "Delivery team",
    ]);
    ok(&["group", "list", "--limit", "1"]);
    ok(&["group", "window", gid]);
    let boundary_args = [
        "group",
        "new-conversation",
        gid,
        "--operation-id",
        "same-boundary",
    ];
    let boundary = ok(&boundary_args);
    assert_eq!(ok(&boundary_args), boundary);
    let page = ok(&[
        "page",
        "create",
        "--title",
        "Release notes",
        "--content",
        "Version one",
        "--format",
        "markdown",
        "--pinned",
        "--operation-id",
        "create-page",
    ]);
    let id = page["record"]["id"].as_str().unwrap();
    ok(&[
        "page",
        "update",
        id,
        "--expected-revision",
        "1",
        "--content",
        "Version two",
    ]);
    ok(&[
        "page",
        "update",
        id,
        "--expected-revision",
        "2",
        "--restore-revision",
        "1",
    ]);
    assert_eq!(
        ok(&["page", "get", id, "--revision", "1"])["content"],
        "Version one"
    );
    ok(&["page", "revisions", id]);
    ok(&["page", "list", "--pinned"]);
    let (changed, error) = cli(&[
        "page",
        "update",
        id,
        "--expected-revision",
        "1",
        "--title",
        "Stale",
    ]);
    assert!(!changed);
    assert_eq!(error["code"], "REVISION_CONFLICT");
    ok(&[
        "page",
        "pin",
        id,
        "--expected-revision",
        "1",
        "--pinned",
        "false",
    ]);
    let canvas = ok(&[
        "page",
        "create",
        "--title",
        "Canvas",
        "--format",
        "html",
        "--content",
        "<p>Preview</p>",
    ]);
    let docs = ok(&["page", "list", "--kind", "doc", "--limit", "1"]);
    assert_eq!(docs["items"][0]["id"], id);
    let canvases = ok(&["page", "list", "--kind", "canvas", "--limit", "1"]);
    assert_eq!(canvases["items"][0]["id"], canvas["record"]["id"]);
    ok(&["page", "archive", id, "--expected-revision", "3"]);
    ok(&["vault", "summary"]);
    ok(&[
        "vault",
        "templates",
        "set",
        "notes",
        "--content",
        "Keep the sources.",
    ]);
    let template = ok(&["vault", "templates", "get", "notes"]);
    ok(&["vault", "templates", "list"]);
    ok(&[
        "vault",
        "templates",
        "delete",
        "notes",
        "--expected-revision",
        template["template"]["revision"].as_str().unwrap(),
    ]);
    let rules = ok(&["vault", "global-rules", "get"]);
    let saved_rules = ok(&[
        "vault",
        "global-rules",
        "set",
        "--expected-revision",
        rules["revision"].as_str().unwrap(),
        "--content",
        "Respect the workspace.",
    ]);
    let content_file = root.path().join("rejected-rules.md");
    let marker = ["sk-", "Phase3ExampleKey012345678901"].concat();
    std::fs::write(&content_file, format!("Instructions\n{marker}\n")).unwrap();
    let (accepted, rejected) = cli(&[
        "vault",
        "global-rules",
        "set",
        "--expected-revision",
        saved_rules["revision"].as_str().unwrap(),
        "--content-file",
        content_file.to_str().unwrap(),
    ]);
    assert!(!accepted);
    assert_eq!(rejected["code"], "VAULT_SECRET_REJECTED");
    assert_eq!(rejected["diagnostic"]["line"], 2);
    assert!(!rejected.to_string().contains(&marker));
    ok(&["vault", "rules", "list"]);
    let routines = ok(&["routine", "list"]);
    assert!(
        routines["items"]
            .as_array()
            .unwrap()
            .iter()
            .any(|r| r["diagnostic"] == "LEGACY_WRITER_CUTOVER_REQUIRED")
    );
    let (changed, error) = cli(&["routine", "cutover-legacy", "--mode", "offline"]);
    assert!(!changed);
    assert_eq!(error["code"], "CONFIRMATION_REQUIRED");
    ok(&[
        "routine",
        "cutover-legacy",
        "--mode",
        "offline",
        "--confirmed",
    ]);
    let routine = ok(&[
        "routine",
        "create",
        "--name",
        "Report",
        "--target-kind",
        "bot",
        "--target-id",
        &first.workspace_id,
        "--interval-seconds",
        "86400",
        "--prompt",
        "Report changes.",
    ]);
    let id = routine["routine"]["id"].as_str().unwrap();
    ok(&[
        "routine",
        "toggle",
        id,
        "--expected-revision",
        "1",
        "--enabled",
        "false",
    ]);
    ok(&[
        "routine",
        "update",
        id,
        "--expected-revision",
        "2",
        "--name",
        "Report changes",
    ]);
    ok(&["routine", "runs", id]);
    ok(&["routine", "delete", id, "--expected-revision", "3"]);
    let manual = ok(&[
        "routine",
        "create",
        "--name",
        "Manual test",
        "--target-kind",
        "bot",
        "--target-id",
        &first.workspace_id,
        "--interval-seconds",
        "86400",
        "--prompt",
        "Check status.",
    ]);
    let manual_id = manual["routine"]["id"].as_str().unwrap();
    let run_args = [
        "routine",
        "run-now",
        manual_id,
        "--expected-revision",
        "1",
        "--operation-id",
        "same-manual-run",
    ];
    let run = ok(&run_args);
    assert_eq!(run, ok(&run_args));
    let runs = ok(&["routine", "runs", manual_id]);
    assert_eq!(runs["items"][0]["runId"], run["runId"]);
    let group = ok(&["group", "get", gid]);
    ok(&[
        "group",
        "archive",
        gid,
        "--expected-revision",
        &group["meta"]["revision"].to_string(),
    ]);
    let (changed, error) = cli(&[
        "skills",
        "save-from-prompt",
        "--name",
        "notes",
        "--description",
        "Summarize",
        "--prompt",
        "Summarize the discussion.",
        "--destination",
        "workspace",
        "--conversation-id",
        "missing",
        "--message-id",
        "missing",
    ]);
    assert!(!changed, "{error}");
    assert!(error["code"].is_string());
}

fn control(home: &Path, project: &Path, args: &str, body: Value, expected: i32) -> Value {
    control_with_exits(home, project, args, body, &[expected])
}
fn control_with_exits(
    home: &Path,
    project: &Path,
    args: &str,
    body: Value,
    exits: &[i32],
) -> Value {
    use std::io::Write;
    let mut child = Command::new(env!("CARGO_BIN_EXE_peer-native"))
        .env("PEER_AGENT_HOME", home)
        .env("PEER_DATA_HOME", home)
        .env_remove("PEER_MODEL_API_KEY")
        .current_dir(project)
        .arg("--json")
        .args(args.split_whitespace())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    if !body.is_null() {
        child
            .stdin
            .take()
            .unwrap()
            .write_all(body.to_string().as_bytes())
            .unwrap();
    }
    let out = child.wait_with_output().unwrap();
    assert_eq!(
        out.stdout.last(),
        Some(&b'\n'),
        "{args} {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(out.stdout.iter().filter(|b| **b == b'\n').count(), 1);
    assert!(!out.stdout.contains(&27));
    let v: Value = serde_json::from_slice(&out.stdout).unwrap();
    let expected = out.status.code().unwrap();
    assert!(exits.contains(&expected), "{args}: {v}, exit {expected}");
    assert_eq!(v["schemaVersion"], 1);
    assert_eq!(v["ok"], expected == 0);
    v
}

#[test]
fn adr160_matter_control_distinguishes_previews_from_writes_under_another_lease() {
    let root = tempfile::tempdir().unwrap();
    let home = root.path().join("data");
    let project = root.path().join("project");
    std::fs::create_dir(&project).unwrap();
    let host = NativeProjectHost::new(&home, "writer", None).unwrap();
    let (entry, _) = host.bind_workspace(&project, None).unwrap();
    let ws = &entry.workspace_id;
    host.ensure_lease(ws).unwrap();
    assert!(host.holds_lease(ws));
    let brief =
        serde_json::from_value(json!({"title":"Check","goal":"Read","doneMeans":"Preview"}))
            .unwrap();
    let opened = MatterService::new(&home)
        .create_user(ws, "seed", brief)
        .unwrap();
    let params = json!({"workspaceId":ws,"version":1,"matterId":opened.receipt["matterId"]});
    let _daemon = start_daemon(&home);
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(async {
            let mut client = peer_core_rpc::DaemonClient::connect_data_home(
                &home,
                "peer-control-cli",
                "1",
                vec![],
            )
            .await
            .unwrap();
            for (method, expected) in [
                ("get", Value::Null),
                ("close_preview", Value::Null),
                ("handoff_runtime_preview", json!("INVALID_INPUT")), // no targetRuntime
                ("resolve_deliverable", json!("LEASE_HELD_BY_OTHER")),
                ("cancel", json!("LEASE_HELD_BY_OTHER")),
            ] {
                let result = client
                    .request_with_timeout(
                        &format!("project.matter.{method}"),
                        params.clone(),
                        Duration::from_secs(5),
                    )
                    .await
                    .unwrap()
                    .unwrap();
                assert_eq!(result["code"], expected, "{method}: {result}");
                assert_eq!(result["ok"], expected.is_null(), "{method}: {result}");
            }
            client.disconnect().await.unwrap();
        });
    host.close();
}

#[test]
fn terminal_matter_updates_report_state_conflicts_through_daemon() {
    let (_dir, home, root) = workbench_repo();
    let host = NativeProjectHost::new(&home, "test", None).unwrap();
    let (workspace, _) = host.bind_workspace(&root, None).unwrap();
    let ws = &workspace.workspace_id;
    host.ensure_lease(ws).unwrap();
    let service = MatterService::new(&home);
    let ledger = home.join("usage/runtime-usage.sqlite");
    std::fs::create_dir_all(&ledger).unwrap();
    let delivered=service.matter_dispatch(ws,&json!({
        "operationId":"dispatch-done","title":"Verify","goal":"Verify a report",
        "doneMeans":["Report submitted"],"specBody":"Check the result.","workspaceMode":"read_only"
    })).unwrap();
    assert!(ledger.is_dir());
    let id = &delivered["matterId"];
    service.matter_submit(ws,&json!({"matterId":id,"operationId":"submit","runId":delivered["runId"],"shortSummary":"Verified","reportBody":"Passed."}),false).unwrap();
    let current = service.matter_read(ws, &json!({"matterId":id})).unwrap();
    service.matter_resolve(ws,&json!({"matterId":id,"operationId":"done","outcome":"done","expectedRevision":current["revision"],"summary":"Verified"})).unwrap();
    host.close();
    drop(host);
    let _daemon = start_daemon(&home);
    for action in ["report", "diff", "events"] {
        let (ok, v) = command(&home, &root, &[action, "#1"]);
        assert!(ok && v["matterId"] == *id, "{action}: {v}");
    }
    let run = |cmd: &str, body, exit| control(&home, &root, cmd, body, exit);
    run(
        "matter create --input -",
        json!({"title":"Cancel","goal":"Stop","doneMeans":"Stopped"}),
        0,
    );
    run(
        "matter cancel #2 --expected-version 1 --input -",
        json!({"reason":"Stop"}),
        0,
    );
    for (selector, state) in [("#1", "done"), ("#2", "cancelled")] {
        let shown = run(&format!("matter show {selector}"), Value::Null, 0);
        let matter = &shown["data"]["matter"];
        assert_eq!(matter["lifecycleState"], state, "{shown}");
        let revision = &matter["revision"];
        let error = run(
            &format!("matter update {selector} --expected-version {revision} --input -"),
            json!({"status":"in_progress"}),
            3,
        );
        assert_eq!(error["code"], "VERSION_CONFLICT");
        assert_eq!(error["details"]["causeCode"], "MATTER_CLOSED");
        assert_eq!(error["retryable"], false);
    }
}

#[test]
fn adr160_control_plane_real_daemon() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("data");
    let a = dir.path().join("alpha");
    let b = dir.path().join("beta");
    for p in [&a, &b] {
        std::fs::create_dir(p).unwrap();
    }
    let run = |cmd: &str, body, exit| control(&home, &a, cmd, body, exit);
    let context = run("agent-context", Value::Null, 0);
    assert_eq!(context["data"]["binaryVersion"], peer_cli::VERSION.trim());
    assert!(!home.exists());
    assert_eq!(run("mail inbox", Value::Null, 5)["code"], "DAEMON_REQUIRED");
    for cmd in [
        "matter show worker:X",
        "matter show 1",
        "matter create --expected-version 2 --input -",
        "matter answer M --gate G --decision-id D",
        "search q --limit 101",
        "matter list --json",
        "matter list --standalone",
        "worker bogus",
    ] {
        assert_eq!(run(cmd, Value::Null, 2)["code"], "INVALID_INPUT");
    }
    let host = NativeProjectHost::new(&home, "control", None).unwrap();
    let (one, _) = host.bind_workspace(&a, Some("Alpha")).unwrap();
    let (two, _) = host.bind_workspace(&b, Some("Beta")).unwrap();
    host.close();
    let _daemon = start_daemon(&home);
    let create = "matter create --input - --idempotency-key sample";
    let brief =
        json!({"title":"Verify","goal":"Preserve settings","doneMeans":"Settings survive restart"});
    let first = run(create, brief.clone(), 0);
    let id = first["data"]["matterId"].as_str().unwrap();
    assert_eq!(first["data"]["replayed"], false);
    let again = run(create, brief.clone(), 0);
    assert_eq!(again["data"]["replayed"], true);
    assert_eq!(again["data"]["matterId"], id);
    let mut other = brief.clone();
    other["title"] = "Another".into();
    assert_eq!(run(create, other, 3)["code"], "IDEMPOTENCY_CONFLICT");
    assert_eq!(
        run("matter list", Value::Null, 0)["data"]["active"][0]["matterId"],
        id
    );
    assert_eq!(
        run(&format!("matter show matter:{id}"), Value::Null, 0)["data"]["matter"]["matterId"],
        id
    );
    assert_eq!(
        control(&home, &b, &format!("matter show {id}"), Value::Null, 1)["code"],
        "NOT_FOUND"
    );
    for bad in [
        json!({"role":"owner"}),
        json!({"token":"bad"}),
        json!({"brief":brief,"extra":true}),
    ] {
        assert_eq!(run(create, bad, 2)["code"], "INVALID_INPUT");
    }
    let stale = run(
        "matter cancel #1 --expected-version 99 --input -",
        json!({"reason":"test"}),
        3,
    );
    assert_eq!(stale["code"], "VERSION_CONFLICT");
    assert_eq!(stale["details"]["currentVersion"], 1);
    assert_eq!(stale["details"]["handle"], format!("matter:{id}"));
    let updated = run(
        "matter update #1 --expected-version 1 --input -",
        json!({"decision":{"context":"Next step","question":"Which system?","options":[{"id":"mac","label":"Mac"},{"id":"win","label":"Windows"}]}}),
        0,
    );
    assert_eq!(updated["data"]["revision"], 2);
    let detail = run("matter show #1", Value::Null, 0);
    let decision = detail["data"]["matter"]["needsYouDecision"]["requestId"]
        .as_str()
        .unwrap();
    let answer = run(
        &format!(
            "matter answer #1 --decision-id {decision} --revision 1 --option-id mac --input-id answer-1"
        ),
        Value::Null,
        0,
    );
    assert_eq!(answer["data"]["operationId"], "answer-1");
    run(
        "matter resolve #1 --expected-version 99 --input -",
        json!({"summary":"done"}),
        3,
    );
    run(
        "matter handoff #1 --expected-version 99 --input -",
        json!({"targetRuntime":{"instanceId":"test"}}),
        3,
    );
    let rev = run("matter show #1", Value::Null, 0)["data"]["matter"]["revision"].clone();
    run(
        &format!("matter cancel #1 --expected-version {rev} --input -"),
        json!({"reason":"complete test"}),
        0,
    );
    std::fs::write(a.join("symbol.rs"), "struct BotProcess;").unwrap();
    let hits = run("search BotProcess", Value::Null, 0);
    assert_eq!(hits["data"]["items"][0]["path"], "symbol.rs", "{hits}");
    assert_eq!(hits["data"]["items"][0]["line"], 1);
    assert_eq!(hits["data"]["items"][0]["text"], "struct BotProcess;");
    assert_eq!(hits["data"]["hits"], hits["data"]["items"]);
    let peers = run("bus list-bots --status idle", Value::Null, 0);
    assert!(
        peers["data"]["items"]
            .as_array()
            .unwrap()
            .iter()
            .any(|p| p["botId"] == two.workspace_id)
    );
    let search = run("search Beta", Value::Null, 0);
    assert!(
        search["data"]["items"]
            .as_array()
            .unwrap()
            .iter()
            .all(|i| i["workspaceId"] == one.workspace_id)
    );
    assert!(
        run("search Beta --scope all", Value::Null, 0)["data"]["items"]
            .as_array()
            .unwrap()
            .iter()
            .any(|i| i["workspaceId"] == two.workspace_id)
    );
    let send = "mail send --input - --idempotency-key mail";
    let mail =
        json!({"recipientBotId":two.workspace_id,"kind":"status","title":"Status","summary":"ok"});
    let sent = run(send, mail.clone(), 0);
    assert!(sent["data"]["deliveryId"].is_string());
    assert_eq!(run(send, mail.clone(), 0)["data"]["replayed"], true);
    let mut changed = mail;
    changed["title"] = "New".into();
    assert_eq!(run(send, changed, 3)["code"], "IDEMPOTENCY_CONFLICT");
    let inbox = control(&home, &b, "mail inbox", Value::Null, 0);
    assert!(
        inbox["data"]["items"]
            .as_array()
            .unwrap()
            .iter()
            .any(|i| i["deliveryId"] == sent["data"]["deliveryId"])
    );
    let reply = format!(
        "mail reply delivery:{} --input -",
        sent["data"]["deliveryId"].as_str().unwrap()
    );
    assert_eq!(
        run(&reply, json!({"disposition":"answered","summary":"ok"}), 4)["code"],
        "PERMISSION_DENIED"
    );
    assert_eq!(
        control(
            &home,
            &b,
            &reply,
            json!({"disposition":"answered","summary":"ok"}),
            3
        )["code"],
        "ALREADY_TERMINAL"
    );
    let question = run(
        "mail send --input -",
        json!({"kind":"question","recipientBotId":two.workspace_id,"title":"Ready?","summary":"Confirm"}),
        0,
    );
    let bus = peer_store::bot_bus_store::BotBusStore::open(&home).unwrap();
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as i64;
    // Complete delivery without an immediate reply, leaving a durable async
    // reply target even if the daemon has already started a delivery attempt.
    let delivery = question["data"]["deliveryId"].as_str().unwrap();
    let state = bus
        .transaction(|tx| {
            tx.claim(&two.workspace_id, now + 1000)?;
            tx.finish(delivery, now + 1000, false, None)?;
            Ok(tx.delivery(delivery)?.2)
        })
        .unwrap();
    assert_eq!(state, "awaiting_async_reply");
    let cmd = format!(
        "mail reply delivery:{} --input - --idempotency-key response",
        question["data"]["deliveryId"].as_str().unwrap()
    );
    for replay in [false, true] {
        let ack = control(
            &home,
            &b,
            &cmd,
            json!({"disposition":"answered","summary":"ready"}),
            0,
        );
        assert_eq!(ack["data"]["replayed"], replay);
    }
    {
        let created = run(
            "matter create --input - --idempotency-key gate-new",
            json!({"title":"Release","goal":"Publish","doneMeans":"Tests pass"}),
            0,
        );
        let matter = created["data"]["matterId"].as_str().unwrap();
        let ask = format!(
            "matter ask {matter} --expected-version 1 --input - --idempotency-key gate-ask"
        );
        let q = json!({"contextMd":"Release","questions":[{"questionId":"q","prompt":"Which version?",
            "options":[{"id":"a","label":"Stable","recommended":true},{"id":"b","label":"Preview"}]}]});
        assert_eq!(
            run(&ask, json!({"contextMd":"","questions":[]}), 2)["code"],
            "INVALID_INPUT"
        );
        let asked = run(&ask, q.clone(), 0);
        assert_eq!(run(&ask, q, 0)["data"]["replayed"], true);
        let gate = asked["data"]["gate"]["gateId"].as_str().unwrap();
        assert_eq!(
            run(&format!("matter show {matter}"), Value::Null, 0)["data"]["matter"]["openGate"]["gateId"],
            gate
        );
        let answer = format!(
            "matter answer {matter} --gate gate:{gate} --expected-version 1 --expected-matter-version 2 --input -"
        );
        let answers = json!({"answers":[{"questionId":"q","text":"Later"}]});
        for replay in [false, true] {
            let reply = run(
                &format!("{answer} --idempotency-key gate-reply"),
                answers.clone(),
                0,
            );
            assert_eq!(reply["data"]["replayed"], replay);
            assert_eq!(reply["data"]["gate"]["status"], "answered");
        }
        let stale = run(
            &format!("{answer} --idempotency-key gate-stale"),
            answers,
            3,
        );
        assert_eq!(stale["code"], "VERSION_CONFLICT");
        assert_eq!(stale["details"]["handle"], format!("gate:{gate}"));
        assert_eq!(stale["details"]["status"], "answered");
        let cancel = format!("matter cancel {matter} --expected-version 3 --input -");
        run(&cancel, json!({"reason":"complete test"}), 0);
        for (revision, code) in [(3, "VERSION_CONFLICT"), (4, "ALREADY_TERMINAL")] {
            let cmd = format!(
                "matter ask {matter} --expected-version {revision} --input - --idempotency-key closed-ask"
            );
            assert_eq!(
                run(
                    &cmd,
                    json!({"contextMd":"Release","questions":asked["data"]["gate"]["questions"]}),
                    3
                )["code"],
                code
            );
            let cmd = format!(
                "matter answer {matter} --gate {gate} --expected-version 2 --expected-matter-version {revision} --input - --idempotency-key closed-answer"
            );
            assert_eq!(
                run(
                    &cmd,
                    json!({"answers":[{"questionId":"q","optionId":"a"}]}),
                    3
                )["code"],
                code
            );
        }
    }
    {
        let created = run(
            "matter create --input - --idempotency-key race-new",
            json!({"title":"Race","goal":"Verify","doneMeans":"One receipt"}),
            0,
        );
        let id = created["data"]["matterId"].as_str().unwrap();
        let q = json!({"contextMd":"Release","questions":[{"questionId":"q","prompt":"Which version?",
            "options":[{"id":"a","label":"Stable","recommended":true},{"id":"b","label":"Preview"}]}]});
        let ask =
            format!("matter ask {id} --expected-version 1 --input - --idempotency-key race-ask");
        let asked = run(&ask, q, 0);
        let gate = asked["data"]["gate"]["gateId"].as_str().unwrap();
        let barrier = std::sync::Barrier::new(3);
        let send = |n| {
            barrier.wait();
            if n == 2 {
                return control_with_exits(
                    &home,
                    &a,
                    &format!(
                        "matter answer {id} --gate {gate} --expected-version 1 --expected-matter-version 2 --input - --idempotency-key race-cli"
                    ),
                    json!({"answers":[{"questionId":"q","text":"Later"}]}),
                    &[0, 3],
                );
            }
            rpc_result(
                &home,
                "project.matter.answer_gate",
                json!({"version":1,"workspaceId":one.workspace_id,
                "operationId":format!("race-window-{n}"),"matterId":id,"gateId":gate,"expectedVersion":1,
                "expectedMatterVersion":2,"answers":[{"questionId":"q","optionId":if n==0 {"a"}else{"b"}}]}),
            )
        };
        let results = std::thread::scope(|scope| {
            let left = scope.spawn(|| send(0));
            let right = scope.spawn(|| send(1));
            [send(2), left.join().unwrap(), right.join().unwrap()]
        });
        assert_eq!(
            results.iter().filter(|r| r["ok"] == true).count(),
            1,
            "{results:?}"
        );
        assert_eq!(
            results
                .iter()
                .filter(|r| r["code"] == "VERSION_CONFLICT")
                .count(),
            2,
            "{results:?}"
        );
        let snapshot = run(&format!("matter show {id}"), Value::Null, 0);
        assert_eq!(snapshot["data"]["matter"]["lastGate"]["status"], "answered");
        assert_eq!(
            snapshot["data"]["activities"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|a| a["kind"] == "decision_answered")
                .count(),
            1
        );
    }
    let create_wait =
        "wait create --kind timer_once --by 2099-01-01T00:00:00Z --idempotency-key w1";
    let created = run(create_wait, Value::Null, 0);
    let wait = created["data"]["wait"]["waitId"].as_str().unwrap();
    assert_eq!(created["data"]["wait"]["status"], "armed");
    assert_eq!(run(create_wait, Value::Null, 0)["data"]["replayed"], true);
    assert_eq!(
        run("wait list --status armed", Value::Null, 0)["data"]["items"][0]["waitId"],
        wait
    );
    let show = format!("wait show wait:{wait}");
    assert_eq!(run(&show, Value::Null, 0)["data"]["wait"]["version"], 1);
    assert_eq!(
        control(&home, &b, &show, Value::Null, 1)["code"],
        "NOT_FOUND"
    );
    let cancel = format!("wait cancel wait:{wait} --expected-version 1 --idempotency-key cancel-w");
    assert_eq!(
        run(&cancel, Value::Null, 0)["data"]["wait"]["status"],
        "cancelled"
    );
    assert_eq!(run(&cancel, Value::Null, 0)["data"]["replayed"], true);
    assert_eq!(run(&show, Value::Null, 0)["data"]["wait"]["version"], 2);
    assert_eq!(
        run(
            "wait create --kind webhook --input -",
            json!({"sourceId":"ci","eventType":"build","subjectId":"r24"}),
            1
        )["code"],
        "SOURCE_UNAVAILABLE"
    );
    for cmd in [
        "wait watch-pr --repo demo/core --pr 21 --events merged",
        "wait watch-run --repo demo/core --run-id 123 --attempt 1",
    ] {
        assert_eq!(run(cmd, Value::Null, 1)["code"], "SOURCE_UNAVAILABLE");
    }
    assert_eq!(
        run(
            "wait create --kind timer_once --by 2030-01-01",
            Value::Null,
            2
        )["code"],
        "INVALID_INPUT"
    );
    assert_eq!(
        run(
            "wait create --kind process_exit --input -",
            json!({"pid":123}),
            2
        )["code"],
        "INVALID_INPUT"
    );
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as i64;
    let due = peer_project_agent::orchestration::services::event_waits::clock::iso(now + 1000);
    let clock = run(
        &format!("wait create --kind timer_once --by {due}"),
        Value::Null,
        0,
    );
    let timer = clock["data"]["wait"]["waitId"].as_str().unwrap();
    std::thread::sleep(Duration::from_millis(1550));
    let expired = run(&format!("wait show {timer}"), Value::Null, 0);
    assert_eq!(expired["data"]["wait"]["status"], "expired");
    assert_eq!(
        expired["data"]["wait"]["outcomeJson"]["reason"],
        "timer_elapsed"
    );
    let file = home.join("core-daemon.json");
    let mut descriptor: Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
    descriptor["authToken"] = "incorrect".into();
    std::fs::write(file, descriptor.to_string()).unwrap();
    assert_eq!(
        run("matter list", Value::Null, 4)["code"],
        "PERMISSION_DENIED"
    );
}
fn workbench_repo() -> (tempfile::TempDir, std::path::PathBuf, std::path::PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("data");
    let root = dir.path().join("repo");
    std::fs::create_dir_all(&root).unwrap();
    let git = |args: &[&str]| {
        let output = Command::new("git")
            .current_dir(&root)
            .args(args)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    };
    git(&["init", "-b", "main"]);
    std::fs::write(root.join("file"), "initial").unwrap();
    std::fs::write(root.join(".gitignore"), "target/\ndist/\n").unwrap();
    git(&["add", "file", ".gitignore"]);
    git(&[
        "-c",
        "user.name=Worktree Test",
        "-c",
        "user.email=worktree@example.test",
        "-c",
        "commit.gpgsign=false",
        "commit",
        "-m",
        "baseline",
    ]);
    (dir, home, root)
}

fn assert_unused_operation(home: &Path, ws: &str, op: &str) {
    // The daemon owns the writer lease. Check the durable receipt without
    // trying to acquire or abort an operation from a different process.
    let db = rusqlite::Connection::open_with_flags(
        home.join(peer_store::matter::MATTER_DATABASE),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .unwrap();
    assert!(!db.prepare("SELECT 1 FROM control_operations WHERE scope=? AND principal='owner' AND operation_id=?").unwrap().exists([ws,op]).unwrap(),"rejected request consumed {op}");
}

#[test]
fn adr160_worker_and_worktree_daemon_g04() {
    let (_dir, home, root) = workbench_repo();
    let host = NativeProjectHost::new(&home, "test", Some(1)).unwrap();
    let (entry, _) = host.bind_workspace(&root, Some("Worktree")).unwrap();
    host.close();
    drop(host);
    // Hold the request locally until cancellation. No account or provider is needed.
    let pending = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let daemon = daemon_with_model(
        &home,
        Some(format!("http://{}/v1", pending.local_addr().unwrap())),
    );
    let run = |cmd: &str, body, exit| control(&home, &root, cmd, body, exit);
    for cmd in ["worker list", "worktree list", "worktree ps"] {
        assert_eq!(run(cmd, Value::Null, 0)["data"]["items"], json!([]));
    }
    let opened = run(
        "matter create --input - --idempotency-key create",
        json!({"title":"Check worktree","goal":"Check the existing specification","doneMeans":"Report the check"}),
        0,
    );
    let id = opened["data"]["matterId"].as_str().unwrap();
    let revision = opened["data"]["revision"].as_u64().unwrap();
    let start = format!(
        "worker start --matter {id} --expected-version {revision} --idempotency-key worker1 --input -"
    );
    let spec = json!({"specRef":"spec/v1.md"});
    assert_eq!(
        run(&start, json!({"specRef":"spec/v99.md"}), 2)["code"],
        "INVALID_INPUT"
    );
    let started = run(&start, spec.clone(), 0);
    assert_eq!(run(&start, spec, 0)["data"]["replayed"], true);
    let worker = &started["data"]["worker"];
    let session = worker["runId"].as_str().unwrap();
    let tree = worker["worktreeId"].as_str().unwrap();
    assert_eq!(worker["matterId"], id);
    let workers = run(&format!("worker list --matter {id}"), Value::Null, 0);
    assert_eq!(workers["data"]["items"].as_array().unwrap().len(), 1);
    let shown = run(&format!("worker show worker:{session}"), Value::Null, 0);
    assert_eq!(shown["data"]["worker"]["generation"], worker["generation"]);
    let events = run(
        &format!("worker read {session} --after-seq 0 --limit 1"),
        Value::Null,
        0,
    );
    assert!(events["data"]["items"].is_array());
    assert!(!events.to_string().contains("delegationOrigin"));
    let marker = run(&format!("worktree show {tree}"), Value::Null, 0);
    let v = marker["data"]["worktree"]["version"].as_u64().unwrap();
    let add = |expected: u64, op: &str, url: &str| {
        run(
            &format!(
                "worktree ref-add {tree} --expected-version {expected} --input - --idempotency-key {op}"
            ),
            json!({"kind":"url","url":url}),
            0,
        )
    };
    let added = add(v, "ref1", "https://GitHub.com:443/org/repo/pull/7/#files");
    let repeated = add(v + 1, "ref2", "https://github.com/Org/Repo/pull/7");
    assert_eq!(added["data"]["ref"], repeated["data"]["ref"]);
    let ps = run("worktree ps", Value::Null, 0);
    let item = &ps["data"]["items"][0];
    assert_eq!(item["worktreeId"], tree);
    assert_eq!(item["refs"].as_array().unwrap().len(), 1);
    assert_eq!(item["workers"][0]["runId"], session);
    assert!(item["ports"].is_array());
    assert!(run(&format!("worktree ports {tree}"), Value::Null, 0)["data"]["ports"].is_array());
    let rm = run(
        &format!(
            "worktree ref-rm {tree} --expected-version {} --input - --idempotency-key rm",
            v + 1
        ),
        json!({"normalizedKey":added["data"]["ref"]["normalizedKey"]}),
        0,
    );
    assert_eq!(rm["data"]["changed"], true);
    let latest = run(&format!("worker show {session}"), Value::Null, 0);
    assert_eq!(
        latest["data"]["worker"]["disposition"], "active",
        "{latest}"
    );
    let stopped = run(
        &format!(
            "worker stop worker:{session} --expected-version 1 --input - --idempotency-key stop"
        ),
        json!({"reason":"owner_requested"}),
        0,
    );
    let after = &stopped["data"]["worker"];
    assert_eq!(after["disposition"], "abandoned");
    assert_eq!(after["fenced"], true);
    let version = after["version"].as_u64().unwrap();
    for (v, code) in [(1, "VERSION_CONFLICT"), (version, "WORKTREE_FENCED")] {
        assert_eq!(
            run(
                &format!(
                    "worker abandon {session} --expected-version {v} --input - --idempotency-key abandon"
                ),
                json!({"reason":"owner_confirmed"}),
                3
            )["code"],
            code
        );
    }
    assert_eq!(
        run(
            &format!(
                "worker stop worker:{session} --expected-version 1 --input - --idempotency-key stop"
            ),
            json!({"reason":"owner_requested"}),
            0
        )["data"]["replayed"],
        true
    );
    assert_unused_operation(&home, &entry.workspace_id, "abandon");
    let current = peer_store::matter::MatterStore::new(&home)
        .require(
            &entry.workspace_id,
            peer_store::matter::MatterQuery::get(id),
        )
        .unwrap();
    for (v, code) in [
        (revision, "VERSION_CONFLICT"),
        (current["revision"].as_u64().unwrap(), "WORKTREE_FENCED"),
    ] {
        assert_eq!(
            run(
                &format!(
                    "worker start --matter {id} --expected-version {v} --idempotency-key denied --input -"
                ),
                json!({"specRef":"spec/v1.md"}),
                3
            )["code"],
            code
        );
    }
    assert_unused_operation(&home, &entry.workspace_id, "denied");
    let another = run(
        "matter create --input - --idempotency-key create2",
        json!({"title":"Second tree","goal":"Run an independent check","doneMeans":"Report"}),
        0,
    );
    let second = run(
        &format!(
            "worker start --matter {} --expected-version {} --idempotency-key worker2 --input -",
            another["data"]["matterId"].as_str().unwrap(),
            another["data"]["revision"]
        ),
        json!({"specRef":"spec/v1.md"}),
        0,
    );
    let explicit = run(
        &format!(
            "worker abandon {} --expected-version 1 --input - --idempotency-key abandon",
            second["data"]["worker"]["runId"].as_str().unwrap()
        ),
        json!({"reason":"explicit"}),
        0,
    );
    assert_eq!(explicit["data"]["worker"]["disposition"], "abandoned");
    assert_eq!(explicit["data"]["worker"]["fenced"], true);
    rpc(&home, "project.bot.hostConfigure", json!({"enabled":false}));
    drop(daemon);
    let _again = start_daemon(&home);
    let fence = run(&format!("worker show {session}"), Value::Null, 0);
    assert_eq!(fence["data"]["worker"]["fenced"], true);
    // A read-only worker view can be served before the restarted host owns
    // the lease and coordination snapshot. Only retry the pre-mutation refusal.
    let deadline = Instant::now() + Duration::from_secs(20);
    let closure = loop {
        let reply = rpc_result(
            &home,
            "project.bot.requestClaimClosure",
            json!({"workspaceId":entry.workspace_id,"sessionId":session}),
        );
        if reply["code"] != "obligation_unavailable" || Instant::now() >= deadline {
            break reply;
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    assert_eq!(closure["code"], "OUTCOME_UNKNOWN", "{closure}");
    let preview = run(
        &format!("worktree cleanup preview --worktree {tree}"),
        Value::Null,
        0,
    );
    let target = &preview["data"]["targets"][0];
    assert_eq!(target["decision"], "blocked");
    let preview_id = preview["data"]["previewId"].as_str().unwrap();
    let expected = target["version"].as_u64().unwrap();
    let denied = run(
        &format!(
            "worktree cleanup run --worktree {tree} --expected-version {expected} --preview-id {preview_id} --force --idempotency-key force"
        ),
        Value::Null,
        3,
    );
    assert_eq!(denied["code"], "WORKTREE_FENCED");
    assert_unused_operation(&home, &entry.workspace_id, "force");
    assert_eq!(
        std::fs::read_to_string(root.join("file")).unwrap(),
        "initial"
    );
}

#[test]
fn adr160_daemon_terminal_refusal_drift_and_branch_retention() {
    let (_dir, home, root) = workbench_repo();
    let host = NativeProjectHost::new(&home, "test", Some(2)).unwrap();
    let (ws, plan_id, session) = seed_worktree(&host, &root, None);
    let ws = &ws;
    let sup = host.supervisor();
    sup.control_session(ws, &session, "cancel", "fixture", true)
        .unwrap();
    let plan = sup.read_plan(&plan_id).unwrap();
    let binding = &plan["deliveryBinding"];
    let path = Path::new(binding["worktreePath"].as_str().unwrap());
    let branch = binding["branch"].as_str().unwrap();
    host.close();
    drop(host);
    let _daemon = start_daemon(&home);
    let run = |cmd: &str, body, exit| control(&home, &root, cmd, body, exit);
    for (v, code) in [(2, "VERSION_CONFLICT"), (1, "ALREADY_TERMINAL")] {
        assert_eq!(
            run(
                &format!(
                    "worker stop {session} --expected-version {v} --input - --idempotency-key refusal"
                ),
                json!({"reason":"test"}),
                3
            )["code"],
            code
        );
        assert_unused_operation(&home, ws, "refusal");
    }
    let shown = run(&format!("worker show {session}"), Value::Null, 0);
    let tree = shown["data"]["worker"]["worktreeId"].as_str().unwrap();
    let preview = |keep: bool| {
        let r = run(
            &format!("worktree cleanup preview --worktree {tree}"),
            Value::Null,
            0,
        );
        let id = r["data"]["previewId"].as_str().unwrap();
        let target = &r["data"]["targets"][0];
        assert_eq!(target["decision"], "remove", "{r}");
        assert_eq!(target["branchWillBeRetained"], keep);
        if keep {
            assert_eq!(target["branchReason"], "branch_has_commits");
        }
        format!(
            "worktree cleanup run --worktree {tree} --expected-version {} --preview-id {id} --idempotency-key cleanup",
            target["version"]
        )
    };
    let old = preview(false);
    std::fs::write(path.join("file"), "keep on branch").unwrap();
    assert_eq!(run(&old, Value::Null, 3)["code"], "VERSION_CONFLICT");
    assert_unused_operation(&home, ws, "cleanup");
    assert!(
        Command::new("git")
            .current_dir(path)
            .args([
                "-c",
                "user.name=Fixture",
                "-c",
                "user.email=test@example.test",
                "-c",
                "commit.gpgsign=false",
                "commit",
                "-am",
                "keep"
            ])
            .status()
            .unwrap()
            .success()
    );
    let unmerged = run(
        &format!("worktree cleanup preview --worktree {tree}"),
        Value::Null,
        0,
    );
    assert_eq!(
        unmerged["data"]["targets"][0]["reasons"],
        json!(["unmerged_commits"])
    );
    assert!(
        Command::new("git")
            .current_dir(&root)
            .args([
                "-c",
                "user.name=Fixture",
                "-c",
                "user.email=test@example.test",
                "-c",
                "commit.gpgsign=false",
                "merge",
                "--no-ff",
                "-s",
                "ours",
                "-m",
                "retain target",
                branch
            ])
            .status()
            .unwrap()
            .success()
    );
    std::fs::create_dir_all(path.join("target/debug")).unwrap();
    std::fs::write(path.join("target/debug/build.out"), "cache").unwrap();
    let strict = run(
        &format!("worktree cleanup preview --worktree {tree} --policy strict_no_ignored"),
        Value::Null,
        0,
    );
    assert_eq!(strict["data"]["targets"][0]["suggestedPolicy"], "safe");
    let fresh = preview(true);
    let removed = run(&fresh, Value::Null, 0);
    let target = &removed["data"]["targets"][0];
    assert_eq!(target["status"], "removed");
    assert_eq!(target["branchDeleted"], false);
    assert_eq!(run(&fresh, Value::Null, 0)["data"]["replayed"], true);
    assert!(!path.exists());
    let contents = Command::new("git")
        .current_dir(&root)
        .args(["show", &format!("{branch}:file")])
        .output()
        .unwrap();
    assert_eq!(contents.stdout, b"keep on branch");
    assert_eq!(
        std::fs::read_to_string(root.join("file")).unwrap(),
        "initial"
    );
}

#[cfg(unix)]
#[test]
fn adr160_trusted_webhook_daemon_verifies_and_rejects_replays() {
    use std::{
        io::{Read, Write},
        net::{TcpListener, TcpStream},
        os::unix::fs::PermissionsExt,
    };
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("data");
    let root = dir.path().join("project");
    std::fs::create_dir(&root).unwrap();
    let host = NativeProjectHost::new(&home, "test", None).unwrap();
    let (entry, _) = host.bind_workspace(&root, Some("Webhook")).unwrap();
    host.close();
    drop(host);
    let port = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let path = home.join("project-runtime/webhook-sources.json");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let key = "01234567890123456789012345678901";
    std::fs::write(&path,json!([{"workspaceId":entry.workspace_id,"sourceId":"ci","generation":uuid::Uuid::new_v4().to_string(),"port":port,"secret":key}]).to_string()).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
    let _daemon = start_daemon(&home);
    let create = |source: &str, exit| {
        control(
            &home,
            &root,
            "wait create --kind webhook --input -",
            json!({"sourceId":source,"eventType":"build","subjectId":"r24"}),
            exit,
        )
    };
    assert_eq!(create("unregistered", 1)["code"], "SOURCE_UNAVAILABLE");
    let wait = create("ci", 0);
    assert!(!wait.to_string().contains(key));
    let id = wait["data"]["wait"]["waitId"].as_str().unwrap();
    let show = || {
        control(
            &home,
            &root,
            &format!("wait show wait:{id}"),
            Value::Null,
            0,
        )["data"]["wait"]
            .clone()
    };
    let ts = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let body = r#"{"eventType":"build","subjectId":"r24"}"#;
    let input = format!("v1\nci\n{ts}\nnonce-0123456789\n{body}");
    let output = Command::new("python3").args(["-c","import hmac,sys; print(hmac.digest(sys.argv[1].encode(),sys.argv[2].encode(),'sha256').hex())",key,&input]).output().unwrap();
    assert!(output.status.success());
    let sig = String::from_utf8(output.stdout).unwrap();
    let post = |signature: &str| {
        let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        write!(stream,"POST / HTTP/1.1\r\nContent-Type: application/json\r\nContent-Length: {}\r\nX-Peer-Source: ci\r\nX-Peer-Timestamp: {ts}\r\nX-Peer-Nonce: nonce-0123456789\r\nX-Peer-Signature-256: sha256={signature}\r\n\r\n{body}",body.len()).unwrap();
        let mut response = String::new();
        stream.read_to_string(&mut response).unwrap();
        response
    };
    assert!(post(&"0".repeat(64)).starts_with("HTTP/1.1 403"));
    assert_eq!(show()["status"], "armed");
    assert!(post(sig.trim()).starts_with("HTTP/1.1 204"));
    assert_eq!(show()["status"], "fired");
    assert!(post(sig.trim()).starts_with("HTTP/1.1 409"));
    let wakes = peer_store::matter::MatterStore::new(&home)
        .require(
            &entry.workspace_id,
            peer_store::matter::MatterQuery::bot_wakes(),
        )
        .unwrap();
    assert_eq!(wakes.len(), 1);
    assert_eq!(wakes[0]["kind"], "wait_fired");
    assert_eq!(wakes[0]["payload"]["waitId"], id, "{wakes:?}");
}

fn seed_worktree(
    host: &NativeProjectHost,
    root: &Path,
    base: Option<&str>,
) -> (String, String, String) {
    use peer_project_agent::{SpawnCriterion, SpawnSessionRequest};

    let (entry, profile) = host.bind_workspace(root, Some("Cleanup")).unwrap();
    let ws = &entry.workspace_id;
    host.ensure_lease(ws).unwrap();
    let sup = host.supervisor();
    let summary = sup
        .spawn_session(
            SpawnSessionRequest {
                workspace_id: ws.to_owned(),
                workspace_path: root.to_path_buf(),
                parent_conversation_id: profile.agent_conversation_id.unwrap(),
                anchor_message_ids: vec!["anchor".into()],
                input_id: "input".into(),
                surface: "tui".into(),
                title: "Check branch".into(),
                brief: "Check the file".into(),
                kind: "code".into(),
                read_only: false,
                resource_tags: vec![],
                required_capabilities: vec!["local.file.write".into()],
                success_criteria: vec![SpawnCriterion {
                    id: None,
                    kind: "file_exists".into(),
                    description: "File exists".into(),
                    command: None,
                    path: Some("file".into()),
                    expect: None,
                }],
                priority: "normal".into(),
                depends_on: vec![],
                supersedes: None,
                objective_id: None,
                isolation: "worktree".into(),
                target_repo: None,
                base_ref: base.map(str::to_owned),
                runtime_spec: None,
                worker_model_selection: json!({}),
            },
            true,
        )
        .unwrap();
    (ws.clone(), summary.plan_id, summary.session_id)
}

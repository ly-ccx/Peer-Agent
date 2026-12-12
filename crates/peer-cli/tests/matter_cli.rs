use peer_project_agent::{
    NativeProjectHost,
    matter::{Brief, MatterService},
};
use serde_json::{Value, json};
use std::{
    io::{BufRead, BufReader},
    path::Path,
    process::{Child, Command, Stdio},
    time::{Duration, Instant},
};

struct TestDaemon(Child);
impl Drop for TestDaemon {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}
fn start_daemon(home: &Path) -> TestDaemon {
    let child = Command::new(env!("CARGO_BIN_EXE_peer-native"))
        .args(["core", "--daemon"])
        .env("PEER_AGENT_HOME", home)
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
            assert_eq!(result["ok"], true, "{result}");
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
    let service = MatterService::new(&home);
    let brief: Brief = serde_json::from_value(json!({
        "title":"Verify rollout","goal":"Preserve settings","doneMeans":"Restart retains settings",
    }))
    .unwrap();
    let created = service
        .create_user(&entry.workspace_id, "seed", brief)
        .unwrap();
    let id = created.receipt["matterId"].as_str().unwrap();

    let _daemon = start_daemon(&home);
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
    // Submit accepts the input before the project host commits its history row.
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let history = rpc(
            &home,
            "project.bot.readConversation",
            json!({"workspaceId": entry.workspace_id, "matterId": id}),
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
    use std::io::Write;
    let mut child = Command::new(env!("CARGO_BIN_EXE_peer-native"))
        .env("PEER_AGENT_HOME", home)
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
    assert_eq!(out.status.code(), Some(expected), "{args}: {v}");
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
    for (cmd, body) in [
        (
            "matter ask M --expected-version 1 --input -",
            json!({"contextMd":"q","questions":[]}),
        ),
        (
            "matter answer M --gate gate:G --expected-version 1 --expected-matter-version 1 --input -",
            json!({"answers":[]}),
        ),
        (
            "worker start --matter M --expected-version 1 --input -",
            json!({"specRef":"spec.md"}),
        ),
        (
            "worker stop worker:R --expected-version 1 --input -",
            json!({"reason":"done"}),
        ),
        (
            "worker abandon R --expected-version 1 --input -",
            json!({"reason":"done"}),
        ),
        (
            "worktree ref-add T --expected-version 1 --input -",
            json!({"kind":"url","url":"https://example.org"}),
        ),
        (
            "worktree ref-rm T --expected-version 1 --input -",
            json!({"normalizedKey":"url"}),
        ),
    ] {
        assert_eq!(run(cmd, body, 1)["code"], "UNSUPPORTED_METHOD", "{cmd}");
    }
    for cmd in [
        "worker list",
        "worker read R",
        "worker show R",
        "worktree list",
        "worktree show T",
        "worktree ps",
        "worktree ports T",
        "worktree cleanup preview --worktree T",
        "worktree cleanup run --policy test --preview-id P",
    ] {
        assert_eq!(
            run(cmd, Value::Null, 1)["code"],
            "UNSUPPORTED_METHOD",
            "{cmd}"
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

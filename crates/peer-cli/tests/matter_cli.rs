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
    assert_eq!(list, ok(&["bots", "matter", "list"]));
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

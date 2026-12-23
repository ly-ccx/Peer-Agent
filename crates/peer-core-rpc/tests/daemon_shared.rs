use peer_core_rpc::{
    CoreServerConfig, DaemonClient, DaemonDescriptor, DaemonOptions, ExternalCapabilityManifest,
    PROTOCOL_VERSION, RawDaemonConnection, daemon_descriptor_path, serve_daemon,
};
use peer_runtime::CancellationToken;
use serde_json::{Value, json};
use std::{fs, io, path::Path, time::Duration};
use tempfile::tempdir;

async fn start_test_daemon(
    data_home: &Path,
) -> (
    DaemonDescriptor,
    CancellationToken,
    tokio::task::JoinHandle<io::Result<()>>,
) {
    let config = CoreServerConfig::new("0.1.0-test", data_home.to_path_buf());
    let shutdown = CancellationToken::new();
    let (tx, rx) = tokio::sync::oneshot::channel();
    let server_cancel = shutdown.clone();
    let handle = tokio::spawn(serve_daemon(
        config,
        DaemonOptions::default(),
        server_cancel,
        Some(Box::new(move |desc| {
            let _ = tx.send(desc.clone());
        })),
    ));
    let descriptor = tokio::time::timeout(Duration::from_secs(5), rx)
        .await
        .expect("daemon ready timeout")
        .expect("daemon exited before ready");
    (descriptor, shutdown, handle)
}

#[tokio::test]
async fn daemon_permissions_and_auth_enforcement() {
    let home = tempdir().expect("tempdir");
    let (desc, _shutdown, handle) = start_test_daemon(home.path()).await;

    let desc_path = daemon_descriptor_path(home.path());
    assert!(desc_path.is_file(), "core-daemon.json should exist");

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let desc_mode = fs::metadata(&desc_path).unwrap().permissions().mode() & 0o777;
        assert_eq!(desc_mode, 0o600, "core-daemon.json must be 0600");
        let sock_mode = fs::metadata(&desc.endpoint).unwrap().permissions().mode() & 0o777;
        assert_eq!(sock_mode, 0o600, "daemon unix socket must be 0600");
    }

    let mut raw = RawDaemonConnection::connect(&desc.endpoint, &desc.transport)
        .await
        .expect("raw connect");

    let uninit_ping = raw
        .send_raw_request("core.ping", json!({}), Duration::from_secs(2))
        .await
        .expect("frame ok")
        .unwrap_err();
    assert_eq!(uninit_ping.code, -32001);

    let uninit_shutdown = raw
        .send_raw_request(
            "core.shutdown",
            json!({ "shutdownDaemon": true }),
            Duration::from_secs(2),
        )
        .await
        .expect("frame ok")
        .unwrap_err();
    assert_eq!(uninit_shutdown.code, -32001);

    let missing_auth = raw
        .send_raw_request(
            "core.initialize",
            json!({
                "protocolVersion": PROTOCOL_VERSION,
                "client": { "name": "rogue", "version": "1.0.0" },
            }),
            Duration::from_secs(2),
        )
        .await
        .expect("frame ok")
        .unwrap_err();
    assert_eq!(missing_auth.code, -32005);

    let wrong_auth = raw
        .send_raw_request(
            "core.initialize",
            json!({
                "protocolVersion": PROTOCOL_VERSION,
                "client": { "name": "rogue", "version": "1.0.0" },
                "authToken": "definitely-wrong-token",
            }),
            Duration::from_secs(2),
        )
        .await
        .expect("frame ok")
        .unwrap_err();
    assert_eq!(wrong_auth.code, -32005);
    raw.finish().await;

    let client = DaemonClient::connect_data_home(home.path(), "peer-cli", "0.1.0-test", vec![])
        .await
        .expect("authorized client connect");
    let stop_res = client.shutdown_daemon().await.expect("shutdown daemon");
    assert_eq!(stop_res["daemonShutdown"], true);

    tokio::time::timeout(Duration::from_secs(5), handle)
        .await
        .expect("daemon join timeout")
        .expect("daemon task ok")
        .expect("daemon serve ok");

    assert!(!desc_path.exists(), "core-daemon.json should be removed");
    #[cfg(unix)]
    assert!(
        !Path::new(&desc.endpoint).exists(),
        "unix socket should be removed on clean shutdown"
    );
}

#[tokio::test]
async fn daemon_shared_project_host_capability_scoping_and_shutdown_if_last() {
    let home = tempdir().expect("temp home");
    std::fs::write(home.path().join("llm-providers.json"),r#"{"version":2,"channels":[{"id":"openai","provider":"openai","channelId":"openai-compatible","authMethod":"api_key","apiKeyConfigured":true,"baseUrl":"http://127.0.0.1:1/v1"}],"models":[{"id":"mock-entry","model":"mock-e2e-model","groupId":"openai","enabled":true,"apiKeyConfigured":true}]}"#).unwrap();
    let ws_dir = tempdir().expect("temp ws");
    fs::write(ws_dir.path().join("README.md"), "# Shared Daemon Repo\n").unwrap();

    let (desc, _shutdown, handle) = start_test_daemon(home.path()).await;

    let desktop_caps = vec![ExternalCapabilityManifest {
        alias: "desktop_echo".to_owned(),
        capability_id: "local.web.control.echo".to_owned(),
        manifest: json!({
            "capabilityId": "local.web.control.echo",
            "description": "Echo from desktop",
            "riskLevel": "read_only",
            "inputSchema": { "type": "object", "properties": {} },
        }),
    }];
    let mut desktop =
        DaemonClient::connect_descriptor(&desc, "peer-desktop", "0.1.0-test", desktop_caps)
            .await
            .expect("desktop connect");

    let created = desktop
        .request(
            "project.bot.create",
            json!({
                "workspacePath": ws_dir.path().to_string_lossy(),
                "startFamiliarize": false,
            }),
        )
        .await
        .unwrap()
        .expect("project.bot.create");
    assert_eq!(created["ok"], true);
    let workspace_id = created["profile"]["workspaceId"]
        .as_str()
        .expect("workspaceId")
        .to_owned();

    let cfg = desktop
        .request("project.bot.hostConfigure", json!({ "enabled": true }))
        .await
        .unwrap()
        .expect("project.bot.hostConfigure");
    assert_eq!(cfg["enabled"], true);
    assert!(
        cfg["ownedWorkspaces"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v.as_str() == Some(workspace_id.as_str())),
        "expected daemon to own workspace lease: {cfg}"
    );
    let lease_path = home
        .path()
        .join("project-runtime")
        .join(&workspace_id)
        .join("host.lease");
    assert!(
        lease_path.is_file(),
        "daemon owns a persisted lease before shutdown"
    );

    let mut cli = DaemonClient::connect_data_home(home.path(), "peer-cli", "0.1.0-test", vec![])
        .await
        .expect("cli connect");

    let daemon_status = cli
        .request("core.daemon.status", json!({}))
        .await
        .unwrap()
        .expect("core.daemon.status");
    assert_eq!(daemon_status["daemon"], true);
    assert_eq!(daemon_status["connectedClients"], 2);
    assert_eq!(daemon_status["initializedClients"], 2);
    assert_eq!(daemon_status["projectBotHostEnabled"], true);

    let bot_list = cli
        .request("project.bot.list", json!({}))
        .await
        .unwrap()
        .expect("project.bot.list");
    assert_eq!(bot_list["ok"], true);
    assert_eq!(bot_list["items"].as_array().unwrap().len(), 1);

    let host_status = cli
        .request("project.bot.hostStatus", json!({}))
        .await
        .unwrap()
        .expect("project.bot.hostStatus");
    assert_eq!(host_status["enabled"], true);

    let wake_res = cli
        .request("project.bot.wake", json!({ "workspaceId": workspace_id }))
        .await
        .unwrap()
        .expect("project.bot.wake");
    assert_eq!(wake_res["ok"], true);
    assert_eq!(wake_res["woken"], true);

    let caps_with_desktop = cli
        .request("core.capabilities.list", json!({}))
        .await
        .unwrap()
        .expect("core.capabilities.list");
    assert!(
        caps_with_desktop["externalCapabilities"]
            .as_array()
            .unwrap()
            .iter()
            .any(|c| c["alias"] == "desktop_echo"),
        "expected desktop_echo while desktop is connected: {caps_with_desktop}"
    );

    let submitted = desktop
        .request(
            "project.bot.submitInput",
            json!({
                "workspaceId": workspace_id,
                "surface": "desktop",
                "text": "hello shared daemon",
            }),
        )
        .await
        .unwrap()
        .expect("project.bot.submitInput");
    assert_eq!(submitted["ok"], true);

    let cli_notice = cli
        .next_notification(Duration::from_secs(2))
        .await
        .expect("poll cli notification");
    assert!(
        cli_notice.is_some(),
        "expected CLI client to receive pushed project.bot.* notification"
    );

    // Desktop leaves with shutdownIfLast: true -> CLI still connected, so daemon stays alive.
    let desktop_leave = desktop
        .shutdown_if_last()
        .await
        .expect("desktop shutdownIfLast");
    assert_eq!(desktop_leave["disconnected"], true);
    assert_eq!(desktop_leave["daemonShutdown"], false);
    assert_eq!(desktop_leave["remainingClients"], 1);

    // Give disconnect unregister a moment to finish cleanly.
    tokio::time::sleep(Duration::from_millis(50)).await;

    let ping_after = cli
        .request("core.ping", json!({}))
        .await
        .unwrap()
        .expect("cli ping");
    assert_eq!(ping_after["ok"], true);

    // Desktop-only capability auto-unloaded when Desktop disconnected.
    let caps_after = cli
        .request("core.capabilities.list", json!({}))
        .await
        .unwrap()
        .expect("core.capabilities.list");
    assert_eq!(
        caps_after["externalCapabilities"].as_array().unwrap().len(),
        0,
        "desktop capabilities should unload on disconnect: {caps_after}"
    );

    // Last client leaves with shutdownIfLast: true -> daemon shuts down and releases leases.
    let cli_leave = cli.shutdown_if_last().await.expect("cli shutdownIfLast");
    assert_eq!(cli_leave["disconnected"], true);
    assert_eq!(cli_leave["daemonShutdown"], true);
    assert_eq!(cli_leave["remainingClients"], 0);

    tokio::time::timeout(Duration::from_secs(5), handle)
        .await
        .expect("daemon join")
        .expect("join ok")
        .expect("daemon exit ok");

    if lease_path.is_file() {
        let raw_lease = fs::read_to_string(&lease_path).unwrap_or_default();
        let parsed: Value = serde_json::from_str(&raw_lease).unwrap_or(Value::Null);
        assert!(
            parsed.is_null() || parsed.get("hostId").is_none(),
            "lease should be released on daemon shutdown: {raw_lease}"
        );
    }
    assert!(!daemon_descriptor_path(home.path()).exists());
}

#[tokio::test]
async fn daemon_lifetime_lock_and_cleanup_protect_successor_identity() {
    for change_pid in [true, false] {
        let home = tempdir().expect("tempdir");
        let (descriptor, shutdown, handle) = start_test_daemon(home.path()).await;
        let second = serve_daemon(
            CoreServerConfig::new("0.1.0-next", home.path().to_path_buf()),
            DaemonOptions::default(),
            CancellationToken::new(),
            None,
        )
        .await
        .expect_err("a second daemon cannot publish a descriptor while the first owns the lock");
        assert_eq!(second.kind(), io::ErrorKind::AddrInUse);

        let mut successor = descriptor.clone();
        if change_pid {
            successor.pid += 1;
        } else {
            successor.auth_token = "successor-token".into();
        }
        let desc_path = daemon_descriptor_path(home.path());
        fs::write(&desc_path, serde_json::to_vec(&successor).unwrap()).unwrap();
        shutdown.cancel();
        tokio::time::timeout(Duration::from_secs(5), handle)
            .await
            .expect("daemon shutdown timed out")
            .unwrap()
            .unwrap();

        let observed: DaemonDescriptor =
            serde_json::from_slice(&fs::read(&desc_path).unwrap()).unwrap();
        assert_eq!(observed, successor);
        #[cfg(unix)]
        {
            assert!(
                Path::new(&successor.endpoint).exists(),
                "the old generation must not unlink the successor endpoint"
            );
            fs::remove_file(&successor.endpoint).unwrap();
        }
    }
}

#[tokio::test]
async fn daemon_recovers_from_stale_descriptor() {
    let home = tempdir().expect("temp home");
    let stale_desc = json!({
        "version": 1,
        "pid": 99_999_999_u32,
        "serverVersion": "0.0.0-stale",
        "transport": if cfg!(windows) { "named_pipe" } else { "unix" },
        "endpoint": if cfg!(windows) { r"\\.\pipe\peer-stale-nonexistent" } else { "/tmp/peer-stale-nonexistent.sock" },
        "authToken": "stale-token",
        "startedAt": "2020-01-01T00:00:00.000Z"
    });
    fs::write(
        daemon_descriptor_path(home.path()),
        serde_json::to_vec(&stale_desc).unwrap(),
    )
    .unwrap();

    let (desc, _shutdown, handle) = start_test_daemon(home.path()).await;
    assert_ne!(desc.auth_token, "stale-token");
    assert_eq!(desc.pid, std::process::id());

    let mut client = DaemonClient::connect_descriptor(&desc, "peer-cli", "0.1.0-test", vec![])
        .await
        .expect("connect recovered daemon");
    let pong = client
        .request("core.ping", json!({}))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(pong["ok"], true);
    client.shutdown_daemon().await.unwrap();

    tokio::time::timeout(Duration::from_secs(5), handle)
        .await
        .expect("join")
        .expect("task")
        .expect("serve ok");
}

#[cfg(unix)]
#[tokio::test]
async fn runtime_reprobe_discovers_cli_installed_after_shared_daemon_initializes() {
    use std::os::unix::fs::PermissionsExt;

    let home = tempdir().unwrap();
    let data = tempdir().unwrap();
    let mut daemon = tokio::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "runtime_reprobe_daemon_child"])
        .env_clear()
        .env("HOME", home.path())
        .env("SHELL", "/bin/sh")
        .env("PATH", "/usr/bin:/bin:/usr/sbin:/sbin")
        .env("PEER_REPROBE_TEST_DATA_HOME", data.path())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let desc = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let Ok(Some(desc)) = peer_core_rpc::read_daemon_descriptor(data.path()) {
                break desc;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    let mut client = DaemonClient::connect_descriptor(&desc, "peer-desktop", "0.1.0-test", vec![])
        .await
        .unwrap();
    let initial = client
        .request("runtime.probe", json!({"kind":"codex"}))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(initial["diagnostic"], "runtime_not_installed");
    assert_eq!(initial["admitted"], false);

    let bin = home.path().join(".local/bin");
    fs::create_dir_all(&bin).unwrap();
    let codex = bin.join("codex");
    fs::write(&codex, include_bytes!("fixtures/runtime-probe-codex.sh")).unwrap();
    fs::set_permissions(&codex, fs::Permissions::from_mode(0o700)).unwrap();

    let recovered = client
        .request("runtime.probe", json!({"kind":"codex"}))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(recovered["version"], "0.174.0", "{recovered}");
    assert_eq!(
        recovered["diagnostic"], "runtime_account_unverified",
        "{recovered}"
    );
    assert_eq!(recovered["admitted"], false);
    assert!(recovered["capabilities"].is_null());
    // Account-backed probing starts only after the owner saves the instance.
    client
        .request(
            "runtime.instances.upsert",
            json!({"instance": {
                "instanceId":"codex-default", "manifestId":"codex","authMode":"byos",
                "displayName":"Offline Codex","enabled":true,"binaryPath":codex
            }}),
        )
        .await
        .unwrap()
        .unwrap();
    let recovered = client
        .request("runtime.probe", json!({"kind":"codex"}))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(recovered["protocol"], "codex_app_server", "{recovered}");
    assert_eq!(recovered["diagnostic"], Value::Null);
    assert_eq!(recovered["admitted"], false);
    assert!(
        recovered["admissionBlockers"]
            .as_array()
            .unwrap()
            .iter()
            .any(|row| row["missingCapability"] == "approval_bridge")
    );
    assert_eq!(desc.pid, daemon.id().unwrap());
    assert!(daemon.try_wait().unwrap().is_none());

    client.shutdown_daemon().await.unwrap();
    assert!(
        tokio::time::timeout(Duration::from_secs(5), daemon.wait())
            .await
            .unwrap()
            .unwrap()
            .success()
    );
}

#[cfg(unix)]
#[tokio::test]
async fn runtime_reprobe_daemon_child() {
    let Some(data) = std::env::var_os("PEER_REPROBE_TEST_DATA_HOME") else {
        return;
    };
    serve_daemon(
        CoreServerConfig::new("0.1.0-test", data.into()),
        DaemonOptions::default(),
        CancellationToken::new(),
        None,
    )
    .await
    .unwrap();
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
#[tokio::test]
async fn codex_direct_rpc_stream_resume_approval_and_usage() {
    codex_fixture("clean").await;
}
#[cfg(unix)]
#[tokio::test]
async fn codex_direct_rpc_stop_fences_execution_and_pending_approval() {
    codex_fixture("approval-stop").await;
    codex_fixture("disconnect").await;
    codex_fixture("stop").await;
}
#[cfg(unix)]
#[tokio::test]
async fn codex_direct_rpc_cold_start_and_switch() {
    codex_fixture("switch").await;
}
#[cfg(unix)]
#[tokio::test]
async fn codex_long_observation_preserves_the_original_attempt() {
    codex_fixture("interrupt-test-slow").await;
}
#[cfg(unix)]
#[tokio::test]
async fn codex_interruption_projects_redacted_cause() {
    for case in ["exit", "disconnect", "invalid", "limit", "engine"] {
        codex_fixture(&format!("interrupt-test-{case}")).await;
    }
}
#[cfg(unix)]
#[tokio::test]
async fn codex_direct_rpc_unauthorized_diagnostic_is_private() {
    codex_fixture("unauth").await;
}
#[cfg(unix)]
#[path = "support/external_approval.rs"]
mod external_approval;

#[cfg(unix)]
async fn codex_fixture(case: &str) {
    use std::os::unix::fs::PermissionsExt;
    let home = tempdir().unwrap();
    let cwd = tempdir().unwrap();
    let data = tempfile::tempdir_in(cwd.path()).unwrap();
    fs::create_dir(cwd.path().join("nested")).unwrap();
    let offline_codex = home.path().join(".local/bin/codex");
    fs::create_dir_all(offline_codex.parent().unwrap()).unwrap();
    fs::write(&offline_codex, include_bytes!("fixtures/codex-direct.py")).unwrap();
    fs::set_permissions(&offline_codex, fs::Permissions::from_mode(0o700)).unwrap();
    let path = std::env::var_os("PATH").unwrap();
    let portable_path = std::env::join_paths(
        std::iter::once(offline_codex.parent().unwrap().to_path_buf())
            .chain(std::env::split_paths(&path)),
    )
    .unwrap();
    let mut daemon = tokio::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "runtime_reprobe_daemon_child"])
        .env_clear()
        .env("HOME", home.path())
        .env("SHELL", "/bin/sh")
        .env("PATH", portable_path)
        .env("PEER_REPROBE_TEST_DATA_HOME", data.path())
        .env("PEER_MODEL_API_KEY", "synthetic-peer-secret")
        .env("OPENAI_API_KEY", "synthetic-openai-secret")
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let desc = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if let Ok(Some(desc)) = peer_core_rpc::read_daemon_descriptor(data.path()) {
                break desc;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    let mut client = DaemonClient::connect_descriptor(&desc, "peer-desktop", "0.1.0-test", vec![])
        .await
        .unwrap();
    async fn call(client: &mut DaemonClient, method: &str, params: Value) -> Value {
        client.request(method, params).await.unwrap().unwrap()
    }
    async fn next_activity(client: &mut DaemonClient, anchor: &str, phase: &str) -> Value {
        tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                if let Some((method, value)) = client
                    .next_notification(Duration::from_secs(1))
                    .await
                    .unwrap()
                    && method == "project.bot.activity"
                    && value["activity"]["phase"] == phase
                    && value["activity"]["replyTo"] == json!([anchor])
                {
                    return value["activity"].clone();
                }
            }
        })
        .await
        .unwrap_or_else(|_| panic!("matching project activity {anchor}: {phase}"))
    }

    let discovered = call(&mut client, "runtime.probe", json!({"kind":"codex"})).await;
    assert_eq!(discovered["admitted"], false, "{discovered}");
    assert_eq!(discovered["diagnostic"], "runtime_account_unverified");
    let saved = call(
        &mut client,
        "runtime.instances.upsert",
        json!({"instance": {
            "instanceId":"codex-default","manifestId":"codex","authMode":"byos",
            "displayName":"Offline Codex","enabled":true,"binaryPath":offline_codex
        }}),
    )
    .await;
    assert!(saved["revision"].is_number(), "{saved}");
    let result = call(&mut client, "runtime.probe", json!({"kind":"codex"})).await;
    assert_eq!(result["admitted"], true, "{result}");
    assert_eq!(result["capabilities"]["models"], json!(["gpt-5.5"]));
    let bot = call(
        &mut client,
        "project.bot.create",
        json!({
            "workspacePath": cwd.path(), "displayName": "Offline Codex", "startFamiliarize": false,
        }),
    )
    .await;
    assert_eq!(bot["ok"], true, "{bot}");
    let ws = bot["workspaceId"].as_str().unwrap();
    let bot_id = peer_project_agent::BotProfileStore::new(data.path())
        .read(ws)
        .unwrap()
        .registration_id
        .unwrap();
    let conversation = peer_store::matter::v10::MatterKernelV10::open_live(data.path())
        .unwrap()
        .logical_for_bot(ws, &bot_id)
        .unwrap()
        .unwrap();
    let db =
        rusqlite::Connection::open(data.path().join(peer_store::matter::MATTER_DATABASE)).unwrap();
    let anchor_for = |id: &str| {
        db.query_row(
            "SELECT input_ref FROM input_admissions WHERE input_id=?",
            [id],
            |r| r.get::<_, String>(0),
        )
        .unwrap()
    };
    let created = call(
        &mut client,
        "project.profile.update",
        json!({"workspaceId":ws,"runtimeBinding":{"kind":"codex","instanceId":"codex-default","model":"gpt-5.5","effort":"high"}}),
    )
    .await;
    assert_eq!(
        created["profile"]["runtimeBinding"]["kind"], "codex",
        "{created}"
    );
    assert_eq!(
        call(
            &mut client,
            "project.bot.hostConfigure",
            json!({"enabled":true})
        )
        .await["enabled"],
        true
    );

    if let Some(mode) = case.strip_prefix("interrupt-test-") {
        let started = std::time::Instant::now();
        let sent = call(
            &mut client,
            "project.bot.submitInput",
            json!({"workspaceId":ws,"inputId":"sample","text":case}),
        )
        .await;
        assert_eq!(sent["ok"], true, "{sent}");
        let state = loop {
            let state = db
                .query_row(
                    "SELECT state FROM turn_attempts WHERE input_id='sample'",
                    [],
                    |r| r.get::<_, String>(0),
                )
                .unwrap();
            if !matches!(state.as_str(), "queued" | "preparing" | "running") {
                break state;
            }
            assert!(
                started.elapsed() < Duration::from_secs(55),
                "{mode} {state}"
            );
            tokio::time::sleep(Duration::from_millis(100)).await;
        };
        if mode == "slow" {
            assert_eq!(state, "answered");
            assert!(started.elapsed() >= Duration::from_secs(36));
        } else {
            assert_eq!(state, "effect_unknown");
            let (stage,code,message,diagnostic,retry):(String,String,String,String,bool)=db.query_row("SELECT failure_stage,failure_cause_code,user_safe_message,diagnostic_json,retryable FROM turn_attempts WHERE input_id='sample'",[],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?))).unwrap();
            assert_eq!(stage, "codex_turn");
            assert_eq!(
                code,
                match mode {
                    "exit" => "PROCESS_EXITED",
                    "disconnect" => "STREAM_DISCONNECTED",
                    "limit" => "FRAME_LIMIT",
                    "invalid" => "INVALID_FRAME",
                    _ => "ENGINE_ERROR",
                }
            );
            assert!(
                !retry
                    && !message.is_empty()
                    && !diagnostic.contains("CANARY")
                    && !diagnostic.contains("/private")
            );
            for _ in 0..2 {
                let view=call(&mut client,"project.bot.readProjectionV1",json!({"workspaceId":ws,"botId":bot_id,"logicalConversationId":conversation,"locale":"zh","limit":50})).await;
                let row = &view["attempts"][0];
                assert_eq!(row["state"], state, "{view}");
                assert_eq!(row["retryable"], false);
                assert_eq!(
                    row["failure"],
                    serde_json::from_str::<Value>(&diagnostic).unwrap()
                );
                assert!(!view.to_string().contains("retry_attempt"));
            }
        }
        assert_eq!(
            fs::read_to_string(cwd.path().join("starts"))
                .unwrap()
                .lines()
                .count(),
            1
        );
    }
    if matches!(case, "clean" | "switch") {
        for (id, prompt) in [
            ("first", "FIRST_CODEX_REPLY"),
            ("resume", "RESUMED_CODEX_REPLY"),
        ] {
            let mut params = json!({"workspaceId":ws, "inputId":id, "text":prompt});
            if id == "resume" {
                params["runtimeOverride"] = json!({
                    "kind":"codex","instanceId":"codex-default","model":"gpt-5.5","effort":"high"
                });
            }
            let result = call(&mut client, "project.bot.submitInput", params).await;
            assert_eq!(result["ok"], true, "{result}");
            let anchor = anchor_for(id);
            let first = next_activity(&mut client, &anchor, "responding").await;
            assert_eq!(first["replyText"], &prompt[..5]);
            let mut activity = first;
            while activity["usage"].is_null() {
                activity = next_activity(&mut client, &anchor, "responding").await;
            }
            assert_eq!(
                activity["runtimeContextUsage"],
                json!({"used":17,"size":258400})
            );
            assert_eq!(activity["usage"]["cacheReadTokens"], 5);
            assert_eq!(activity["usage"]["inputTokens"], 8);
            assert_eq!(activity["usage"]["outputTokens"], 4);
            assert!(activity["elapsedMs"].is_u64());
            let done = next_activity(&mut client, &anchor, "done").await;
            assert_eq!(done["replyText"], prompt);
            let row = tokio::time::timeout(Duration::from_secs(8), async {
                loop {
                    let page = call(
                        &mut client,
                        "project.bot.readConversation",
                        json!({"workspaceId":ws,"view":"interactions","latest":true}),
                    )
                    .await;
                    if let Some(row) = page["messages"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .find(|m| m["kind"] == "agent_reply" && m["content"] == prompt)
                    {
                        break row.clone();
                    }
                    tokio::time::sleep(Duration::from_millis(30)).await;
                }
            })
            .await
            .expect("durable reply");
            assert_eq!(row["meta"]["usage"]["cacheReadTokens"], 5, "{row}");
            assert_eq!(row["meta"]["usage"]["inputTokens"], 8);
            assert_eq!(row["meta"]["usage"]["outputTokens"], 4);
            assert!(
                row["meta"]["durationMs"]
                    .as_u64()
                    .or_else(|| row["meta"]["diagnosticTiming"]["durationMs"].as_u64())
                    .is_some_and(|ms| ms > 0),
                "{row}"
            );
        }
        let trace = fs::read_to_string(cwd.path().join("fixture-thread-requests")).unwrap();
        let methods: Vec<_> = trace
            .lines()
            .map(|line| line.split(' ').next().unwrap())
            .collect();
        assert_eq!(methods, ["thread/start", "thread/resume"]);
        let ledger = pending::pending_rows(data.path());
        let rows: Vec<Value> = ledger
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        assert_eq!(rows.len(), 2);
        for row in rows {
            assert_eq!(row["runtimeKind"], "codex");
            assert_eq!(row["conversationId"], conversation);
            assert_eq!(row["botId"], ws);
            assert_eq!(row["inputTokens"], 8);
            assert_eq!(row["cacheReadTokens"], 5);
            assert_eq!(row["outputTokens"], 4);
            assert_eq!(row["costBasis"], "subscription_equivalent");
        }
    }
    let vault_file = format!(
        "fixture file vault {}",
        data.path()
            .canonicalize()
            .unwrap()
            .join("blocked.txt")
            .display(),
    );
    for (id, prompt, decision, expected) in [
        (
            "approval-allow",
            "fixture approval",
            "allow_once",
            "APPROVAL_ACCEPT",
        ),
        (
            "approval-deny",
            "fixture approval",
            "deny",
            "APPROVAL_DECLINE",
        ),
        (
            "disconnect",
            "fixture approval disconnect",
            "disconnect",
            "",
        ),
        ("approval-stop", "fixture approval stop", "stop", ""),
        (
            "file-readonly",
            "fixture file readonly",
            "automatic_decline",
            "APPROVAL_DECLINE",
        ),
        (
            "file-outside",
            "fixture file outside",
            "automatic_decline",
            "APPROVAL_DECLINE",
        ),
        (
            "file-vault",
            &vault_file,
            "automatic_decline",
            "APPROVAL_DECLINE",
        ),
        (
            "file-allow",
            "fixture file workspace",
            "automatic_accept",
            "APPROVAL_ACCEPT",
        ),
    ] {
        if !(case == "clean" && !matches!(id, "approval-stop" | "disconnect") || case == id) {
            continue;
        }
        if id == "file-outside" {
            let policy = call(
                &mut client,
                "project.access.update",
                json!({
                    "workspaceId":ws, "expectedRevision":1, "accessLevel":"session_local",
                }),
            )
            .await;
            assert_eq!(policy["ok"], true, "{policy}");
            fs::write(cwd.path().join("fixture-policy-reset"), "").unwrap();
        }
        let sent = call(
            &mut client,
            "project.bot.submitInput",
            json!({"workspaceId":ws,"inputId":id,"text":prompt}),
        )
        .await;
        assert_eq!(sent["ok"], true, "{sent}");
        let anchor = anchor_for(id);
        let activity = next_activity(&mut client, &anchor, "thinking").await;
        let turn = activity["turnId"].as_str().unwrap();
        if matches!(decision, "automatic_decline" | "automatic_accept") {
            let done = next_activity(&mut client, &anchor, "done").await;
            assert_eq!(done["replyText"], expected);
            assert!(
                !db.prepare("SELECT 1 FROM external_protocol_approvals WHERE turn_id=?")
                    .unwrap()
                    .exists([turn])
                    .unwrap()
            );
            let reviewed = cwd.path().canonicalize().unwrap().join("reviewed.txt");
            if decision == "automatic_accept" {
                // ADR 154 auto_workspace permits a scoped write without a second prompt.
                assert_eq!(fs::read_to_string(&reviewed).unwrap(), "fixture content");
                assert!(
                    done["segments"]
                        .to_string()
                        .contains(reviewed.to_str().unwrap()),
                    "{done}"
                );
            } else {
                assert!(!reviewed.exists());
            }
            let cards = call(&mut client, "project.bot.listApprovals", json!({
                "directTurn":true,"workspaceId":ws,"conversationId":conversation,"streamId":turn,
            })).await;
            assert!(
                !cards["directCards"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|card| card["resolvedState"] == "open")
            );
            continue;
        }
        let approval = tokio::time::timeout(Duration::from_secs(8), async {
            loop {
                let cards = call(&mut client, "project.bot.listApprovals", json!({
                    "directTurn":true,"workspaceId":ws,"conversationId":conversation,"streamId":turn,
                })).await;
                if let Some(row) = cards["directCards"].as_array().and_then(|rows| rows.iter().find(|row| row["approvalReview"].is_string())) {
                    break row.clone();
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        }).await.unwrap_or_else(|_| panic!("review card for {id}"));
        if decision == "allow_once" {
            external_approval::probe(
                &db,
                data.path(),
                ws,
                &conversation,
                approval["refs"]["approvalId"].as_str().unwrap(),
            );
        }
        assert_eq!(approval["allowedDecisions"], json!(["allow_once", "deny"]));
        let review: Value =
            serde_json::from_str(approval["approvalReview"].as_str().unwrap()).unwrap();
        let workspace = cwd.path().canonicalize().unwrap();
        assert_eq!(
            review["arguments"]["command"],
            "/usr/bin/printf '%s\\n' 'fixture command'"
        );
        assert_eq!(review["arguments"]["cwd"], json!(workspace.join("nested")));
        if decision == "disconnect" {
            fs::write(cwd.path().join("fixture-drop-transport"), "").unwrap();
            next_activity(&mut client, &anchor, "error").await;
            continue;
        }
        if decision == "stop" {
            let started = std::time::Instant::now();
            let stopped = call(
                &mut client,
                "project.bot.stopResponse",
                json!({
                    "workspaceId":ws, "turnId":turn,
                }),
            )
            .await;
            assert_eq!(stopped["ok"], true, "{stopped}");
            next_activity(&mut client, &anchor, "stopped").await;
            let elapsed = started.elapsed();
            println!("codex_rpc_stop_pending_approval_ms={}", elapsed.as_millis());
            assert!(elapsed <= Duration::from_millis(500), "{elapsed:?}");
            assert_eq!(
                fs::read_to_string(cwd.path().join("fixture-approval-stop")).unwrap(),
                "decline"
            );
            continue;
        }
        let action = approval["actions"]
            .as_array()
            .unwrap()
            .iter()
            .find(|action| {
                action["id"]
                    == if decision == "allow_once" {
                        "allow"
                    } else {
                        "reject"
                    }
            })
            .unwrap();
        let mut payload = action["payload"].clone();
        payload["workspaceId"] = json!(ws);
        let decided = call(&mut client, "project.bot.decideApproval", payload).await;
        assert_eq!(decided["ok"], true, "{decided}");
        let done = next_activity(&mut client, &anchor, "done").await;
        assert_eq!(done["replyText"], expected);
    }

    if case == "stop" {
        let sent = call(
            &mut client,
            "project.bot.submitInput",
            json!({"workspaceId":ws, "inputId":"stop", "text":"fixture stop"}),
        )
        .await;
        assert_eq!(sent["ok"], true, "{sent}");
        let live = next_activity(&mut client, &anchor_for("stop"), "responding").await;
        let started = std::time::Instant::now();
        let stopped = call(
            &mut client,
            "project.bot.stopResponse",
            json!({"workspaceId":ws, "turnId":live["turnId"]}),
        )
        .await;
        assert_eq!(stopped["ok"], true, "{stopped}");
        next_activity(&mut client, &anchor_for("stop"), "stopped").await;
        let elapsed = started.elapsed();
        println!("codex_rpc_stop_ms={}", elapsed.as_millis());
        assert!(elapsed <= Duration::from_millis(500), "{elapsed:?}");
    }
    if matches!(case, "stop" | "approval-stop" | "disconnect") {
        tokio::time::timeout(Duration::from_secs(5),async{
            while !db.prepare("SELECT 1 FROM turn_attempts WHERE input_id=? AND state='effect_unknown' AND retryable=0").unwrap().exists([case]).unwrap(){tokio::time::sleep(Duration::from_millis(20)).await;}
        }).await.unwrap();
        assert!(
            !db.prepare("SELECT 1 FROM external_protocol_approvals WHERE phase='open'")
                .unwrap()
                .exists([])
                .unwrap()
        );
        let blocked = call(
            &mut client,
            "project.conversation.setRuntime",
            json!({"workspaceId":ws,"runtimeBinding":{"kind":"peer","instanceId":"peer-builtin"}}),
        )
        .await;
        assert_ne!(blocked["ok"], true);
        assert!(db.prepare("SELECT 1 FROM turn_attempts WHERE input_id=? AND state='effect_unknown' AND retryable=0").unwrap().exists([case]).unwrap());
    }
    if case == "unauth" {
        let sent = call(
            &mut client,
            "project.bot.submitInput",
            json!({"workspaceId":ws, "inputId":"unauth", "text":"fixture unauthorized"}),
        )
        .await;
        assert_eq!(sent["ok"], true, "{sent}");
        let error = next_activity(&mut client, &anchor_for("unauth"), "error").await;
        assert!(!error.to_string().contains("codex login"), "{error}");
        assert!(db.prepare("SELECT 1 FROM foreground_execution_records WHERE record_json LIKE '%codex_unauthorized%' AND record_json LIKE '%codex login%'").unwrap().exists([]).unwrap());
        assert!(
            !data
                .path()
                .join("conversations")
                .join(format!("{conversation}.jsonl"))
                .exists()
        );
    }
    if case == "switch" {
        // Switching in-place to Peer Core succeeds without CONVERSATION_RUNTIME_LOCKED.
        let switched = call(
            &mut client,
            "project.conversation.setRuntime",
            json!({
                "workspaceId": ws,
                "runtimeBinding": {"kind": "peer", "instanceId": "peer-builtin"},
            }),
        )
        .await;
        assert_eq!(switched["ok"], true, "{switched}");
        assert_eq!(
            switched["threadRuntime"]["lockedRuntime"]["instanceId"],
            "peer-builtin"
        );
    }
    if case == "clean" {
        assert!(!cwd.path().join("fixture-policy-reset").exists());
        assert_eq!(db.query_row("SELECT count(*) FROM external_protocol_approvals WHERE protocol='codex' AND phase='closed'",[],|r|r.get::<_,i64>(0)).unwrap(),2);
    }
    client.shutdown_daemon().await.unwrap();
    assert!(
        tokio::time::timeout(Duration::from_secs(5), daemon.wait())
            .await
            .unwrap()
            .unwrap()
            .success()
    );
}

#[path = "../../peer-store/tests/support/pending.rs"]
mod pending;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn answered_gate_invalidates_a_second_clients_full_detail() {
    async fn call(c: &mut DaemonClient, method: &str, p: Value) -> Value {
        c.request(method, p).await.unwrap().unwrap()
    }
    let home = tempdir().unwrap();
    let (desc, stop, server) = start_test_daemon(home.path()).await;
    let connect = || DaemonClient::connect_descriptor(&desc, "peer-desktop", "0.1.0-test", vec![]);
    let mut a = connect().await.unwrap();
    let mut b = connect().await.unwrap();
    let made = call(
        &mut a,
        "project.bot.create",
        json!({"kind":"managed","displayName":"Gate regression"}),
    )
    .await;
    let ws = made["workspaceId"].as_str().unwrap();
    call(&mut a, "project.bot.hostConfigure", json!({"enabled":true})).await;
    let created=call(&mut a,"project.matter.create",json!({"workspaceId":ws,"operationId":"make","brief":{"title":"Report","goal":"Choose","doneMeans":"Deliver"}})).await;
    let mid = created["matterId"].as_str().unwrap();
    let ask=call(&mut a,"project.matter.ask_gate",json!({"workspaceId":ws,"matterId":mid,"revision":1,"operationId":"ask","version":1,"contextMd":"Choose","questions":[{"questionId":"q","prompt":"Language?","options":[{"id":"cn","label":"Chinese","recommended":true},{"id":"en","label":"English"}]}]})).await;
    assert_eq!(ask["ok"], true, "{ask}");
    let get = json!({"workspaceId":ws,"matterId":mid,"version":1,"page":{"activityLimit":50,"runLimit":20}});
    let before = call(&mut b, "project.matter.get", get.clone()).await;
    assert_eq!(
        before["matter"]["openGate"]["gateId"],
        ask["gate"]["gateId"]
    );
    let bot = peer_project_agent::BotProfileStore::new(home.path())
        .read(ws)
        .unwrap()
        .registration_id
        .unwrap();
    let logical = peer_store::matter::v10::MatterKernelV10::open_live(home.path())
        .unwrap()
        .logical_for_bot(ws, &bot)
        .unwrap()
        .unwrap();
    let projection=call(&mut a,"project.bot.readProjectionV1",json!({"workspaceId":ws,"botId":bot,"logicalConversationId":logical,"locale":"zh","limit":20})).await;
    let action = projection["actions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|v| v["kind"] == "decision_gate")
        .unwrap();
    let reply=call(&mut a,"project.bot.answerDecisionGate",json!({"workspaceId":ws,"botId":bot,"logicalConversationId":logical,"operationId":"answer","actionId":action["actionId"],"expectedVersion":action["version"],"answers":[{"questionId":"q","optionId":"cn"}]})).await;
    assert_eq!(reply["status"], "committed");
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let Some((method, p)) = b.next_notification(Duration::from_secs(1)).await.unwrap()
                && method == "project.matter.changed"
                && p["workspaceId"] == ws
                && p["matterId"] == mid
                && p["revision"] == 3
            {
                break;
            }
        }
    })
    .await
    .expect("no committed gate notification");
    let after = call(&mut b, "project.matter.get", get).await;
    assert!(after["matter"]["openGate"].is_null());
    assert_eq!(after["matter"]["lastGate"]["status"], "answered");
    stop.cancel();
    server.await.unwrap().unwrap();
}

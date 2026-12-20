//! ADR 165 §7 G6 Zero-Electron full-lifecycle E2E test suite for pure-Rust `LocalCoreClient`.
//!
//! Runs against the real compiled `peer-native` binary inside isolated `TempDir`
//! data homes with zero Electron processes, zero mock RPC servers, and zero
//! leftover daemon processes.
//!
//! - T1: G6 zero-Electron multi-domain end-to-end lifecycle (`TransportMode::Daemon`
//!   auto-spawn, `core.ping`, `settings`, `classic.llm`, `classic.mcp`, `workspace`,
//!   `project.bot.{create,list,readProjectionV1}`, `project.matter.create`, `fs` + live
//!   `fs.dir_changed`, `project.git.overview`, `task_overview.list`,
//!   `diagnostics.prompt_snapshots.list`, `resource_edit.list`, `shutdown(true)`).
//! - T2: 16-way concurrent request multiplexing on one cloned `LocalCoreClient` +
//!   `request_cancellable` (`$/cancelRequest`) + stream integrity after cancellation.
//! - T3: Real `peer-native core --stdio` (`TransportMode::Stdio`) with bidirectional
//!   `ReverseHostHandler` (`host.ping`) + zero-zombie child exit.
//! - T4: Scenario A (`retire_daemon` authenticated version handoff from older daemon
//!   to current `peer-native`) + Scenario B (unexpected daemon stop ->
//!   `StateChanged(Reconnecting)` -> `StateChanged(Connected)` -> live RPC).
//! - T5: Multi-client shared daemon `shutdownIfLast` safety boundary + concurrent startup race.
//! - T6: Live `core.rebindBundle` fail-closed contract against real `peer-native` daemon.

use peer_core_rpc::{
    BundleIdentity, ConnectionState, CoreServerConfig, DaemonClient, DaemonOptions,
    DefaultReverseHostHandler, LocalCoreClient, LocalCoreClientConfig, LocalCoreError,
    LocalCoreEvent, TransportMode, daemon_descriptor_path, serve_daemon,
};
use peer_runtime::CancellationToken;
use serde_json::{Value, json};
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
    sync::OnceLock,
    time::{Duration, Instant},
};
use tempfile::TempDir;
use tokio::{sync::broadcast, task::JoinSet};

fn resolve_peer_native_binary() -> PathBuf {
    static BINARY: OnceLock<PathBuf> = OnceLock::new();
    BINARY
        .get_or_init(|| {
            let bin_name = format!("peer-native{}", std::env::consts::EXE_SUFFIX);

            if let Ok(explicit) = std::env::var("PEER_CORE_BINARY_PATH") {
                let candidate = PathBuf::from(explicit.trim());
                if candidate.is_file() {
                    return candidate;
                }
            }

            if let Ok(current_exe) = std::env::current_exe()
                && let Some(profile_dir) = current_exe.parent().and_then(Path::parent)
            {
                let sibling = profile_dir.join(&bin_name);
                if sibling.is_file() {
                    return sibling;
                }
            }

            let workspace_root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .parent()
                .and_then(Path::parent)
                .map(Path::to_path_buf)
                .expect("workspace root");
            for profile in ["debug", "release"] {
                let candidate = workspace_root.join("target").join(profile).join(&bin_name);
                if candidate.is_file() {
                    return candidate;
                }
            }

            // Fallback: build `peer-native` once if the test target was invoked directly.
            let mut args = vec![
                "build",
                "--locked",
                "-p",
                "peer-cli",
                "--bin",
                "peer-native",
            ];
            if !cfg!(debug_assertions) {
                args.push("--release");
            }
            let status = Command::new(env!("CARGO"))
                .args(&args)
                .current_dir(&workspace_root)
                .env("NO_PROXY", "127.0.0.1,localhost")
                .status()
                .expect("invoke cargo build for peer-native");
            assert!(
                status.success(),
                "failed building peer-native binary for E2E tests"
            );

            if let Ok(current_exe) = std::env::current_exe()
                && let Some(profile_dir) = current_exe.parent().and_then(Path::parent)
            {
                let sibling = profile_dir.join(&bin_name);
                if sibling.is_file() {
                    return sibling;
                }
            }
            let profile = if cfg!(debug_assertions) {
                "debug"
            } else {
                "release"
            };
            let built = workspace_root.join("target").join(profile).join(&bin_name);
            assert!(
                built.is_file(),
                "peer-native binary missing at {}",
                built.display()
            );
            built
        })
        .clone()
}

fn base_config(home: &Path, transport: TransportMode) -> LocalCoreClientConfig {
    let mut cfg = LocalCoreClientConfig::new(home)
        .with_binary_path(resolve_peer_native_binary())
        .with_transport(transport)
        .with_client_info("peer-nsh-e2e", env!("CARGO_PKG_VERSION"));
    cfg.extra_env
        .push(("NO_PROXY".to_owned(), "127.0.0.1,localhost".to_owned()));
    cfg.extra_env
        .push(("no_proxy".to_owned(), "127.0.0.1,localhost".to_owned()));
    cfg
}

fn run_git(dir: &Path, args: &[&str]) {
    let status = Command::new("git")
        .args(args)
        .current_dir(dir)
        .env("GIT_AUTHOR_NAME", "G6 E2E")
        .env("GIT_AUTHOR_EMAIL", "g6@example.test")
        .env("GIT_COMMITTER_NAME", "G6 E2E")
        .env("GIT_COMMITTER_EMAIL", "g6@example.test")
        .status()
        .expect("spawn git");
    assert!(status.success(), "git {args:?} failed in {}", dir.display());
}

fn is_pid_alive(pid: u32) -> bool {
    #[cfg(target_os = "linux")]
    {
        Path::new("/proc").join(pid.to_string()).exists()
    }
    #[cfg(all(unix, not(target_os = "linux")))]
    {
        use std::process::Stdio;
        Command::new("/bin/kill")
            .args(["-0", &pid.to_string()])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
    }
    #[cfg(windows)]
    {
        let _ = pid;
        false
    }
}

struct TestDaemonGuard {
    pid: u32,
    armed: bool,
}

impl TestDaemonGuard {
    fn new(pid: u32) -> Self {
        Self { pid, armed: true }
    }

    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for TestDaemonGuard {
    fn drop(&mut self) {
        if self.armed && self.pid != 0 && self.pid != std::process::id() {
            #[cfg(unix)]
            {
                use std::process::Stdio;
                let _ = Command::new("/bin/kill")
                    .args(["-TERM", &self.pid.to_string()])
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .status();
            }
        }
    }
}

async fn wait_for_pid_gone(pid: u32, home: &Path, timeout: Duration) {
    let deadline = Instant::now() + timeout;
    loop {
        let desc_gone = !daemon_descriptor_path(home).exists();
        if desc_gone && !is_pid_alive(pid) {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "isolated daemon pid {pid} still alive or core-daemon.json still present after {}ms",
            timeout.as_millis()
        );
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
}

async fn wait_for_notification(
    rx: &mut broadcast::Receiver<LocalCoreEvent>,
    target_method: &str,
    timeout: Duration,
) -> Value {
    let deadline = tokio::time::Instant::now() + timeout;
    loop {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        assert!(
            !remaining.is_zero(),
            "timed out waiting for notification '{target_method}'"
        );
        match tokio::time::timeout(remaining, rx.recv()).await {
            Ok(Ok(LocalCoreEvent::Notification { method, params })) if method == target_method => {
                return params;
            }
            Ok(Ok(_)) => continue,
            Ok(Err(broadcast::error::RecvError::Lagged(_))) => continue,
            Ok(Err(broadcast::error::RecvError::Closed)) => {
                panic!("event channel closed while waiting for '{target_method}'");
            }
            Err(_) => panic!("timed out waiting for notification '{target_method}'"),
        }
    }
}

#[tokio::test]
async fn t1_g6_zero_electron_full_lifecycle_all_domains_over_real_daemon() {
    let temp = TempDir::new().expect("tempdir");
    let home = temp.path().join("home");
    let ws = temp.path().join("g6-repo");
    fs::create_dir_all(&home).expect("mkdir home");
    fs::create_dir_all(&ws).expect("mkdir ws");

    run_git(&ws, &["init", "-b", "main"]);
    fs::write(ws.join("README.md"), "# G6 Zero-Electron Repo\n").expect("write README");
    run_git(&ws, &["add", "."]);
    run_git(&ws, &["commit", "-m", "initial commit"]);

    let ws_canon = fs::canonicalize(&ws).expect("canonicalize ws");
    let ws_str = ws_canon.to_string_lossy().into_owned();

    // 1. Auto-spawn real `peer-native core --daemon` in empty TempDir and initialize.
    let mut cfg = base_config(&home, TransportMode::Daemon);
    cfg.host_handler = Some(std::sync::Arc::new(
        DefaultReverseHostHandler::new().with_surface("g6-native-shell"),
    ));
    let client = LocalCoreClient::connect(cfg)
        .await
        .expect("LocalCoreClient::connect daemon");
    let desc = client
        .daemon_descriptor()
        .expect("daemon descriptor populated");
    let daemon_pid = desc.pid;
    let mut daemon_guard = TestDaemonGuard::new(daemon_pid);
    let init = client
        .initialize_result()
        .expect("initialize_result populated");
    assert_eq!(init.pid, daemon_pid);
    assert!(matches!(
        client.state(),
        ConnectionState::Connected { pid, .. } if pid == daemon_pid
    ));

    let mut events = client.subscribe();

    // 2. core.ping (with bidirectional host.ping probe).
    let ping = client
        .request("core.ping", json!({ "probeHost": true }))
        .await
        .expect("core.ping");
    assert_eq!(ping["ok"], true, "{ping}");
    assert_eq!(ping["hostProbe"]["ok"], true, "{ping}");
    assert_eq!(ping["hostProbe"]["surface"], "g6-native-shell", "{ping}");

    // 3. settings.get + settings.update -> real-time settings.changed broadcast.
    let settings_before = client
        .request("settings.get", json!({}))
        .await
        .expect("settings.get");
    assert!(settings_before.is_object(), "{settings_before}");

    let settings_after = client
        .request(
            "settings.update",
            json!({
                "appearance": { "mode": "dark" },
                "locale": "en-US",
            }),
        )
        .await
        .expect("settings.update");
    assert_eq!(
        settings_after["appearance"]["mode"], "dark",
        "{settings_after}"
    );
    assert_eq!(settings_after["locale"], "en-US", "{settings_after}");

    let settings_changed =
        wait_for_notification(&mut events, "settings.changed", Duration::from_secs(5)).await;
    assert_eq!(
        settings_changed["mirror"]["appearance"]["mode"], "dark",
        "{settings_changed}"
    );
    assert_eq!(
        settings_changed["mirror"]["locale"], "en-US",
        "{settings_changed}"
    );

    // 4. classic.llm.channels.list + classic.llm.providers.list.
    let channels = client
        .request("classic.llm.channels.list", json!({}))
        .await
        .expect("classic.llm.channels.list");
    assert!(channels.is_array() || channels.is_object(), "{channels}");

    let providers = client
        .request("classic.llm.providers.list", json!({}))
        .await
        .expect("classic.llm.providers.list");
    assert!(providers.is_array() || providers.is_object(), "{providers}");

    // 5. classic.mcp.listInstalled.
    let mcp_installed = client
        .request("classic.mcp.listInstalled", json!({}))
        .await
        .expect("classic.mcp.listInstalled");
    assert!(
        mcp_installed.is_array() || mcp_installed.is_object(),
        "{mcp_installed}"
    );

    // 6. workspace.add + workspace.list.
    let ws_added = client
        .request("workspace.add", json!({ "path": ws_str }))
        .await
        .expect("workspace.add");
    assert!(ws_added.is_object(), "{ws_added}");

    let ws_list = client
        .request("workspace.list", json!({}))
        .await
        .expect("workspace.list");
    assert!(
        ws_list.to_string().contains("g6-repo"),
        "expected added workspace in workspace.list: {ws_list}"
    );

    // 7. project.bot.create + project.matter.create + project.bot.submitInput + project.bot.list + project.bot.readProjectionV1.
    let created = client
        .request(
            "project.bot.create",
            json!({
                "path": ws_str,
                "name": "G6 Native Bot",
                "startFamiliarize": false,
            }),
        )
        .await
        .expect("project.bot.create");
    assert_eq!(created["ok"], true, "{created}");
    let workspace_id = created["profile"]["workspaceId"]
        .as_str()
        .expect("workspaceId")
        .to_owned();

    let host_cfg = client
        .request("project.bot.hostConfigure", json!({ "enabled": true }))
        .await
        .expect("project.bot.hostConfigure");
    assert_eq!(host_cfg["ok"], true, "{host_cfg}");

    let matter = client
        .request(
            "project.matter.create",
            json!({
                "workspaceId": workspace_id,
                "version": 1,
                "operationId": "g6-create-matter-1",
                "brief": {
                    "title": "G6 Zero-Electron Smoke",
                    "goal": "Prove pure Rust LocalCoreClient drives v10 matter projection",
                    "doneMeans": "readProjectionV1 returns schemaVersion 1 with bound input",
                },
            }),
        )
        .await
        .expect("project.matter.create");
    let matter_id = matter["matterId"]
        .as_str()
        .unwrap_or_else(|| panic!("expected matterId in project.matter.create: {matter}"))
        .to_owned();

    let bot_list = client
        .request("project.bot.list", json!({}))
        .await
        .expect("project.bot.list");
    assert_eq!(bot_list["ok"], true, "{bot_list}");
    let bot_row = bot_list["items"]
        .as_array()
        .expect("items array")
        .iter()
        .find(|row| row["workspaceId"] == workspace_id)
        .expect("created bot present in project.bot.list");
    let bot_id = bot_row["botId"].as_str().expect("botId").to_owned();
    let logical_id = bot_row["logicalConversationId"]
        .as_str()
        .unwrap_or_else(|| panic!("expected logicalConversationId in project.bot.list: {bot_row}"))
        .to_owned();

    let projection = client
        .request(
            "project.bot.readProjectionV1",
            json!({
                "workspaceId": workspace_id,
                "botId": bot_id,
                "logicalConversationId": logical_id,
                "locale": "en",
                "limit": 50,
            }),
        )
        .await
        .expect("project.bot.readProjectionV1");
    assert_eq!(projection["schemaVersion"], 1, "{projection}");
    assert_eq!(
        projection["logicalConversationId"], logical_id,
        "{projection}"
    );
    assert!(
        projection["items"]
            .as_array()
            .is_some_and(|m| m.iter().any(|item| item["matterId"] == matter_id)),
        "expected created matter in readProjectionV1: {projection}"
    );

    // 8. fs.mkdir + file.write + file.read + fs.watch_dirs -> real-time fs.dir_changed!
    let docs_dir = ws_canon.join("g6-docs");
    let mk = client
        .request(
            "fs.mkdir",
            json!({ "absPath": docs_dir.to_string_lossy(), "workspaceRoot": ws_str }),
        )
        .await
        .expect("fs.mkdir");
    assert_eq!(mk["ok"], true, "{mk}");

    let note_file = docs_dir.join("notes.md");
    let wr = client
        .request(
            "file.write",
            json!({
                "absPath": note_file.to_string_lossy(),
                "workspaceRoot": ws_str,
                "content": "pure rust local_client g6\n",
            }),
        )
        .await
        .expect("file.write");
    assert_eq!(wr["ok"], true, "{wr}");

    let rd = client
        .request(
            "file.read",
            json!({ "absPath": note_file.to_string_lossy(), "workspaceRoot": ws_str }),
        )
        .await
        .expect("file.read");
    assert_eq!(rd["ok"], true, "{rd}");
    assert_eq!(rd["content"], "pure rust local_client g6\n");

    let watch = client
        .request(
            "fs.watch_dirs",
            json!({ "paths": [docs_dir.to_string_lossy()], "workspaceRoot": ws_str }),
        )
        .await
        .expect("fs.watch_dirs");
    assert_eq!(watch["ok"], true, "{watch}");

    fs::write(docs_dir.join("live-change.txt"), "triggered").expect("write watched file");
    let dir_changed =
        wait_for_notification(&mut events, "fs.dir_changed", Duration::from_secs(5)).await;
    assert!(
        dir_changed["dirPath"]
            .as_str()
            .is_some_and(|p| p.contains("g6-docs")),
        "unexpected fs.dir_changed payload: {dir_changed}"
    );
    let _ = client
        .request("fs.watch_dirs", json!({ "paths": [] }))
        .await;

    // 9. project.git.overview.
    let git_overview = client
        .request(
            "project.git.overview",
            json!({ "workspaceId": workspace_id }),
        )
        .await
        .expect("project.git.overview");
    assert_eq!(git_overview["ok"], true, "{git_overview}");

    // 10. task_overview.list.
    let task_overview = client
        .request(
            "task_overview.list",
            json!({ "workspacePath": ws_str, "includeTerminal": true }),
        )
        .await
        .expect("task_overview.list");
    assert!(task_overview.is_array(), "{task_overview}");

    // 11. diagnostics.prompt_snapshots.list.
    let snapshots = client
        .request("diagnostics.prompt_snapshots.list", json!({ "limit": 20 }))
        .await
        .expect("diagnostics.prompt_snapshots.list");
    assert!(snapshots.is_array(), "{snapshots}");

    // 12. resource_edit.list.
    let edits = client
        .request(
            "resource_edit.list",
            json!({
                "senderId": "g6-shell",
                "senderRole": "main",
                "request": { "workspaceId": workspace_id },
            }),
        )
        .await
        .expect("resource_edit.list");
    assert_eq!(edits["ok"], true, "{edits}");

    // 13. Graceful shutdown(true) as last client -> isolated daemon exits cleanly (0 leftover).
    client.shutdown(true).await.expect("shutdown(true)");
    assert_eq!(client.state(), ConnectionState::Shutdown);
    wait_for_pid_gone(daemon_pid, &home, Duration::from_secs(5)).await;
    daemon_guard.disarm();
}

#[tokio::test]
async fn t2_concurrent_16_way_multiplexing_and_cancellable_request_over_real_daemon() {
    let temp = TempDir::new().expect("tempdir");
    let home = temp.path().join("home");
    fs::create_dir_all(&home).expect("mkdir home");

    let client = LocalCoreClient::connect(base_config(&home, TransportMode::Daemon))
        .await
        .expect("connect daemon");
    let daemon_pid = client.daemon_descriptor().expect("descriptor").pid;

    // Fire 16 concurrent RPCs across distinct domains on clones of the same LocalCoreClient.
    let mut set = JoinSet::new();
    for idx in 0..16usize {
        let c = client.clone();
        set.spawn(async move {
            let (method, params) = match idx % 4 {
                0 => ("core.ping", json!({ "probeHost": false })),
                1 => ("settings.get", json!({})),
                2 => ("classic.llm.providers.list", json!({})),
                _ => ("workspace.list", json!({})),
            };
            let res = c.request(method, params).await?;
            Ok::<(usize, Value), LocalCoreError>((idx, res))
        });
    }

    let mut completed = [false; 16];
    while let Some(joined) = set.join_next().await {
        let (idx, val) = joined.expect("task join").expect("rpc ok");
        if idx % 4 == 0 {
            assert_eq!(val["ok"], true, "ping #{idx}: {val}");
        }
        completed[idx] = true;
    }
    assert!(
        completed.iter().all(|ok| *ok),
        "all 16 concurrent calls must complete"
    );

    // Pre-cancelled token immediately returns Cancelled without breaking connection.
    let pre_cancel = CancellationToken::new();
    pre_cancel.cancel();
    let pre_err = client
        .request_cancellable("core.ping", json!({}), pre_cancel)
        .await
        .expect_err("expected Cancelled");
    assert_eq!(pre_err, LocalCoreError::Cancelled);

    // Mid-flight cancellation against real daemon leaves subsequent concurrent RPCs 100% healthy.
    let slow_cancel = CancellationToken::new();
    let trigger = slow_cancel.clone();
    let c_slow = client.clone();
    let cancel_handle = tokio::spawn(async move {
        // Trigger cancellation as soon as the task starts racing.
        tokio::task::yield_now().await;
        trigger.cancel();
    });
    let slow_outcome = c_slow
        .request_cancellable("core.ping", json!({ "probeHost": true }), slow_cancel)
        .await;
    let _ = cancel_handle.await;
    assert!(
        matches!(slow_outcome, Err(LocalCoreError::Cancelled) | Ok(_)),
        "unexpected outcome: {slow_outcome:?}"
    );

    // Post-cancellation concurrent burst must succeed 100%.
    let mut after = JoinSet::new();
    for _ in 0..8 {
        let c = client.clone();
        after.spawn(async move { c.request("core.ping", json!({})).await });
    }
    while let Some(joined) = after.join_next().await {
        let ping = joined.expect("join").expect("post-cancel ping ok");
        assert_eq!(ping["ok"], true);
    }

    client.shutdown(true).await.expect("shutdown(true)");
    wait_for_pid_gone(daemon_pid, &home, Duration::from_secs(5)).await;
}

#[tokio::test]
async fn t3_real_stdio_transport_bidirectional_reverse_host_and_zero_zombie_exit() {
    let temp = TempDir::new().expect("tempdir");
    let home = temp.path().join("home");
    fs::create_dir_all(&home).expect("mkdir home");

    let mut cfg = base_config(&home, TransportMode::Stdio);
    cfg.host_handler = Some(std::sync::Arc::new(
        DefaultReverseHostHandler::new().with_surface("stdio-e2e-shell"),
    ));

    let client = LocalCoreClient::connect(cfg).await.expect("connect stdio");
    let stdio_pid = client.initialize_result().expect("init").pid;
    assert!(client.daemon_descriptor().is_none());

    // Drive concurrent requests including bidirectional host.ping over real --stdio.
    let (ping_a, ping_b, settings) = tokio::join!(
        client.request("core.ping", json!({ "probeHost": true })),
        client.request("core.ping", json!({ "probeHost": true })),
        client.request("settings.get", json!({})),
    );
    let ping_a = ping_a.expect("ping_a");
    let ping_b = ping_b.expect("ping_b");
    let settings = settings.expect("settings");
    assert_eq!(ping_a["hostProbe"]["surface"], "stdio-e2e-shell");
    assert_eq!(ping_b["hostProbe"]["surface"], "stdio-e2e-shell");
    assert!(settings.is_object());

    client.shutdown(false).await.expect("stdio shutdown");
    assert_eq!(client.state(), ConnectionState::Shutdown);

    // Verify child process was reaped cleanly (0 zombies).
    let deadline = Instant::now() + Duration::from_secs(5);
    while is_pid_alive(stdio_pid) {
        assert!(
            Instant::now() < deadline,
            "stdio child pid {stdio_pid} remained alive/zombie after shutdown"
        );
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

#[tokio::test]
async fn t4_retire_daemon_version_handoff_and_unexpected_disconnect_auto_reconnect() {
    // --- Scenario A: Retire older daemon ("0.1.0-rc.54") via authenticated core.shutdown
    //                 and seamlessly spawn & connect to current real peer-native ("0.1.0-rc.55").
    let temp_a = TempDir::new().expect("tempdir a");
    let home_a = temp_a.path().join("home");
    fs::create_dir_all(&home_a).expect("mkdir home a");

    let old_cancel = CancellationToken::new();
    let (ready_tx, ready_rx) = tokio::sync::oneshot::channel();
    let old_daemon_task = tokio::spawn(serve_daemon(
        CoreServerConfig::new("0.1.0-rc.54", home_a.clone()),
        DaemonOptions::default(),
        old_cancel.clone(),
        Some(Box::new(move |desc| {
            let _ = ready_tx.send(desc.clone());
        })),
    ));
    let old_desc = tokio::time::timeout(Duration::from_secs(5), ready_rx)
        .await
        .expect("old daemon ready timeout")
        .expect("old daemon descriptor");
    assert_eq!(old_desc.server_version, "0.1.0-rc.54");

    // Connect LocalCoreClient expecting current version with handoff enabled.
    let cfg_a = base_config(&home_a, TransportMode::Daemon)
        .with_expected_version(env!("CARGO_PKG_VERSION"))
        .with_allow_version_handoff(true);
    let client_a = LocalCoreClient::connect(cfg_a)
        .await
        .expect("connect with version handoff");

    // Old in-process daemon task must have exited cleanly via authenticated shutdownDaemon.
    tokio::time::timeout(Duration::from_secs(5), old_daemon_task)
        .await
        .expect("old daemon join timeout")
        .expect("old daemon task join")
        .expect("old daemon clean exit");

    let new_desc = client_a.daemon_descriptor().expect("new daemon descriptor");
    assert_eq!(new_desc.server_version, env!("CARGO_PKG_VERSION"));
    assert_ne!(new_desc.auth_token, old_desc.auth_token);
    assert_ne!(new_desc.pid, old_desc.pid);

    let ping_a = client_a
        .request("core.ping", json!({}))
        .await
        .expect("ping after handoff");
    assert_eq!(ping_a["ok"], true);
    let new_pid_a = new_desc.pid;
    client_a.shutdown(true).await.expect("shutdown a");
    wait_for_pid_gone(new_pid_a, &home_a, Duration::from_secs(5)).await;

    // --- Scenario B: Actively stop running daemon -> client emits Reconnecting -> Connected
    //                 and resumes RPCs automatically.
    let temp_b = TempDir::new().expect("tempdir b");
    let home_b = temp_b.path().join("home");
    fs::create_dir_all(&home_b).expect("mkdir home b");

    let mut cfg_b = base_config(&home_b, TransportMode::Daemon).with_max_reconnect_attempts(3);
    cfg_b.reconnect_base_delay = Duration::from_millis(120);

    let client_b = LocalCoreClient::connect(cfg_b).await.expect("connect b");
    let first_pid = client_b.daemon_descriptor().expect("desc b1").pid;
    let mut state_rx = client_b.subscribe();

    // Externally stop the running daemon via a separate authorized DaemonClient.
    let killer = DaemonClient::connect_data_home(&home_b, "external-stop", "0.1.0-test", vec![])
        .await
        .expect("killer connect");
    let stop_reply = killer
        .shutdown_daemon()
        .await
        .expect("external shutdownDaemon");
    assert_eq!(stop_reply["daemonShutdown"], true);

    // Observe Reconnecting -> Connected with a brand-new daemon PID and incremented generation.
    let mut saw_reconnecting = false;
    let (reconnected_pid, reconnected_gen) = tokio::time::timeout(Duration::from_secs(12), async {
        loop {
            match state_rx.recv().await {
                Ok(LocalCoreEvent::StateChanged(ConnectionState::Reconnecting { attempt })) => {
                    assert!(attempt >= 1);
                    saw_reconnecting = true;
                }
                Ok(LocalCoreEvent::StateChanged(ConnectionState::Connected {
                    generation,
                    pid,
                    ..
                })) if saw_reconnecting => {
                    return (pid, generation);
                }
                Ok(_) | Err(broadcast::error::RecvError::Lagged(_)) => continue,
                Err(broadcast::error::RecvError::Closed) => {
                    panic!("event stream closed before reconnect");
                }
            }
        }
    })
    .await
    .expect("timed out waiting for Reconnecting -> Connected");

    assert!(saw_reconnecting, "must observe StateChanged(Reconnecting)");
    assert!(
        reconnected_gen >= 2,
        "reconnected generation must increment, got {reconnected_gen}"
    );
    assert_ne!(
        reconnected_pid, first_pid,
        "reconnected daemon must be a newly spawned process"
    );

    let ping_b = client_b
        .request("core.ping", json!({}))
        .await
        .expect("RPC after reconnect");
    assert_eq!(ping_b["ok"], true);
    let settings_b = client_b
        .request("settings.get", json!({}))
        .await
        .expect("settings.get after reconnect");
    assert!(settings_b.is_object());

    client_b.shutdown(true).await.expect("shutdown b");
    wait_for_pid_gone(reconnected_pid, &home_b, Duration::from_secs(5)).await;
}

#[tokio::test]
async fn t5_multi_client_shared_daemon_shutdown_if_last_safety_boundary() {
    let temp = TempDir::new().expect("tempdir");
    let home = temp.path().join("home");
    fs::create_dir_all(&home).expect("mkdir home");

    // Two clients race concurrently to connect on an empty data_home and must
    // converge cleanly onto one shared daemon process without startup errors.
    let (res_1, res_2) = tokio::join!(
        LocalCoreClient::connect(base_config(&home, TransportMode::Daemon)),
        LocalCoreClient::connect(base_config(&home, TransportMode::Daemon)),
    );
    let client_1 = res_1.expect("client 1 connect");
    let client_2 = res_2.expect("client 2 connect");

    let desc_1 = client_1.daemon_descriptor().expect("desc 1");
    let desc_2 = client_2.daemon_descriptor().expect("desc 2");
    assert_eq!(desc_1.pid, desc_2.pid, "both clients must share one daemon");
    assert_eq!(desc_1.auth_token, desc_2.auth_token);
    let daemon_pid = desc_1.pid;

    let status_both = client_2
        .request("core.daemon.status", json!({}))
        .await
        .expect("daemon status with 2 clients");
    assert_eq!(status_both["connectedClients"], 2, "{status_both}");

    // Client 1 shuts down with shutdown_if_last = true -> daemon MUST stay alive for Client 2!
    client_1
        .shutdown(true)
        .await
        .expect("client 1 shutdown(true)");
    assert_eq!(client_1.state(), ConnectionState::Shutdown);

    let ping_2 = client_2
        .request("core.ping", json!({}))
        .await
        .expect("client 2 core.ping must still work");
    assert_eq!(ping_2["ok"], true);
    let settings_2 = client_2
        .request("settings.get", json!({}))
        .await
        .expect("client 2 settings.get must still work");
    assert!(settings_2.is_object());

    // Now Client 2 (the last client) shuts down with shutdown_if_last = true -> daemon exits cleanly!
    client_2
        .shutdown(true)
        .await
        .expect("client 2 shutdown(true)");
    assert_eq!(client_2.state(), ConnectionState::Shutdown);
    wait_for_pid_gone(daemon_pid, &home, Duration::from_secs(5)).await;
}

#[tokio::test]
async fn t6_live_rebind_bundle_rejects_forged_identity_fail_closed_on_real_daemon() {
    let temp = TempDir::new().expect("tempdir");
    let home = temp.path().join("home");
    fs::create_dir_all(&home).expect("mkdir home");

    let client = LocalCoreClient::connect(base_config(&home, TransportMode::Daemon))
        .await
        .expect("connect daemon");
    let daemon_pid = client.daemon_descriptor().expect("descriptor").pid;

    let forged = BundleIdentity {
        executable: PathBuf::from("/tmp/forged/Peer Agent.app/Contents/MacOS/Peer Agent"),
        resources: PathBuf::from("/tmp/forged/Peer Agent.app/Contents/Resources"),
        native_cdhash: "0123456789abcdef0123456789abcdef01234567".to_owned(),
    };
    let err = client
        .rebind_bundle(forged)
        .await
        .expect_err("forged rebindBundle must fail closed");
    assert!(
        matches!(err, LocalCoreError::BundleBindingInvalid { .. }),
        "expected BundleBindingInvalid, got {err:?}"
    );

    // Client connection remains intact after rejected rebindBundle RPC.
    let ping = client
        .request("core.ping", json!({}))
        .await
        .expect("ping still works");
    assert_eq!(ping["ok"], true);

    client.shutdown(true).await.expect("shutdown(true)");
    wait_for_pid_gone(daemon_pid, &home, Duration::from_secs(5)).await;
}

#![cfg(unix)]

use peer_core_rpc::{CoreServerConfig, PROTOCOL_VERSION, serve_io};
use peer_protocol::{LocalAccessLevel, runtime_harness::RuntimeBinding};
use peer_runtime::{CancellationToken, harness::CodexLease, manifest::RuntimeInstanceStore};
use serde_json::{Value, json};
use std::{fs, os::unix::fs::PermissionsExt, path::Path, time::Duration};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, DuplexStream};

struct Client(BufReader<DuplexStream>);

impl Client {
    async fn send(&mut self, id: usize, method: &str, params: Value) {
        let line = format!(
            "{}\n",
            json!({"jsonrpc":"2.0","id":id,"method":method,"params":params})
        );
        self.0.write_all(line.as_bytes()).await.unwrap();
    }

    async fn receive(&mut self) -> Value {
        tokio::time::timeout(Duration::from_secs(20), async {
            loop {
                let mut line = String::new();
                assert_ne!(self.0.read_line(&mut line).await.unwrap(), 0);
                let value: Value = serde_json::from_str(&line).unwrap();
                if value["id"].is_u64() {
                    return value;
                }
            }
        })
        .await
        .expect("RPC response")
    }

    async fn call(&mut self, method: &str, params: Value) -> Value {
        self.send(1, method, params).await;
        let frame = self.receive().await;
        assert_eq!(frame["id"], 1);
        assert!(frame["error"].is_null(), "{frame}");
        frame["result"].clone()
    }
}

async fn server(
    data_home: &Path,
) -> (
    Client,
    CancellationToken,
    tokio::task::JoinHandle<std::io::Result<()>>,
) {
    let (client, transport) = tokio::io::duplex(256 * 1024);
    let (reader, writer) = tokio::io::split(transport);
    let cancel = CancellationToken::new();
    let server = tokio::spawn(serve_io(
        reader,
        writer,
        CoreServerConfig::new("p0-test", data_home.to_path_buf()),
        cancel.clone(),
    ));
    let mut client = Client(BufReader::new(client));
    client
        .call(
            "core.initialize",
            json!({"protocolVersion": PROTOCOL_VERSION,
        "client":{"name":"p0-test","version":"1.0.0"}}),
        )
        .await;
    (client, cancel, server)
}

async fn save_instance(client: &mut Client, binary: &Path) {
    client
        .call(
            "runtime.instances.upsert",
            json!({"instance": {
                "instanceId":"codex-fixture","manifestId":"codex","authMode":"byos",
                "displayName":"Fixture","enabled":true,"binaryPath": binary
            }}),
        )
        .await;
}

const INSTANCE: &str = "codex-fixture";

#[tokio::test]
async fn authenticated_catalog_can_arrive_after_the_old_probe_deadline() {
    let data = tempfile::tempdir().unwrap();
    let (mut client, cancel, handle) = server(data.path()).await;
    let bin = data.path().join("cold-catalog");
    let script = include_str!("fixtures/codex-direct.py").replace(
        "    elif method == \"model/list\":\n",
        "    elif method == \"model/list\":\n        __import__('time').sleep(5)\n",
    );
    write_executable(&bin, &script);
    save_instance(&mut client, &bin).await;
    let reply = client
        .call("runtime.instances.probe", json!({"instanceId": INSTANCE}))
        .await;
    let probe = &reply["probes"][0];
    assert_eq!(probe["admitted"], true, "{probe}");
    assert_eq!(probe["routingModels"][0]["id"], "gpt-5.5", "{probe}");
    assert_eq!(
        probe["routingModels"][0]["reasoningEffortLevels"],
        json!(["high"])
    );
    cancel.cancel();
    handle.await.unwrap().unwrap();
}

async fn burst(client: &mut Client, method: &str, params: Value) -> Vec<Value> {
    for id in 1..=12 {
        client.send(id, method, params.clone()).await;
    }
    let mut results = Vec::new();
    for _ in 0..12 {
        let reply = client.receive().await;
        assert!(reply["error"].is_null(), "{reply}");
        results.push(reply);
    }
    results.sort_by_key(|frame| frame["id"].as_u64());
    assert_eq!(
        results
            .iter()
            .map(|frame| frame["id"].as_u64().unwrap())
            .collect::<Vec<_>>(),
        (1..=12).collect::<Vec<_>>(),
    );
    results
        .into_iter()
        .map(|frame| frame["result"].clone())
        .collect()
}

fn write_executable(path: &Path, script: &str) {
    fs::write(path, script).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
}

#[tokio::test]
async fn twelve_instance_probes_share_one_observation_and_next_refresh_runs_again() {
    let data = tempfile::tempdir().unwrap();
    let bin = data.path().join("codex-fixture");
    let fixture = include_str!("fixtures/codex-direct.py").replace(
        "    print(\"codex-cli 0.174.0\")",
        "    with Path(__file__).with_suffix('.count').open('a') as count:\n        count.write('1\\n')\n    __import__('time').sleep(0.25)\n    print(\"codex-cli 0.174.0\")",
    );
    write_executable(&bin, &fixture);
    let (mut client, cancel, handle) = server(data.path()).await;
    save_instance(&mut client, &bin).await;
    let query = json!({"instanceId": INSTANCE});
    let results = burst(&mut client, "runtime.instances.probe", query.clone()).await;
    let expected = &results[0];
    let probe = &expected["probes"][0];
    assert_eq!(probe["admitted"], true, "{probe}");
    assert_eq!(probe["version"], "0.174.0");
    assert_eq!(probe["capabilities"]["models"], json!(["gpt-5.5"]));
    assert!(probe["diagnostic"].is_null());
    assert_eq!(probe["admissionBlockers"], json!([]));
    assert!(results.iter().all(|row| row == expected));
    let count = bin.with_extension("count");
    assert_eq!(fs::read_to_string(&count).unwrap(), "1\n");
    let refreshed = client.call("runtime.instances.probe", query).await;
    assert_eq!(refreshed["probes"][0]["admitted"], true);
    assert_eq!(fs::read_to_string(count).unwrap(), "1\n1\n");
    cancel.cancel();
    handle.await.unwrap().unwrap();
}

#[tokio::test]
async fn configured_probe_and_profile_denial_preserve_version_and_catalog_failure() {
    let data = tempfile::tempdir().unwrap();
    let (mut client, cancel, handle) = server(data.path()).await;
    let cwd = tempfile::tempdir().unwrap();
    let bot = client
        .call(
            "project.bot.create",
            json!({
                "workspacePath":cwd.path(), "displayName":"Probe", "startFamiliarize":false,
            }),
        )
        .await;
    assert_eq!(bot["ok"], true, "{bot}");
    let workspace = &bot["workspaceId"];
    let bin = data.path().join("forge-private-path");
    let catalog = include_str!("fixtures/codex-direct.py").replace(
        "    elif method == \"model/list\":\n",
        "    elif method == \"model/list\":\n        __import__('time').sleep(60)\n",
    );
    for (script, stage, code, top_code) in [
        (
            "#!/bin/sh\nprintf '%s\\n' 'synthetic-secret /private-user-cwd' >&2\nexit 1\n",
            "version",
            "runtime_nonzero_exit",
            "runtime_nonzero_exit",
        ),
        (
            "#!/bin/sh\nprintf '%s\\n' 'synthetic-secret /private-user-cwd'\nexec /bin/sleep 10\n",
            "version",
            "runtime_probe_timeout",
            "runtime_probe_timeout",
        ),
        (
            "#!/bin/sh\nprintf '%s\\n' 'synthetic-secret /private-user-cwd'\n",
            "version",
            "runtime_version_unparseable",
            "runtime_invalid_version",
        ),
        (
            &catalog,
            "model_catalog",
            "runtime_model_catalog_timeout",
            "runtime_model_catalog_timeout",
        ),
    ] {
        write_executable(&bin, script);
        save_instance(&mut client, &bin).await;
        let result = client
            .call("runtime.instances.probe", json!({"instanceId": INSTANCE}))
            .await;
        let probe = &result["probes"][0];
        assert_eq!(probe["stage"], stage, "{probe}");
        assert_eq!(probe["diagnosticCode"], code, "{probe}");
        assert_eq!(probe["admissionCode"], top_code, "{probe}");
        for field in ["installationPath", "displayPath", "resolvedPath"] {
            assert!(probe[field].is_null(), "{probe}");
        }
        let denied = client
            .call(
                "project.profile.update",
                json!({
                    "workspaceId": workspace, "displayName":"Do not persist",
                    "runtimeBinding":{"kind":"codex","instanceId":INSTANCE},
                }),
            )
            .await;
        assert_eq!(denied["code"], top_code, "{denied}");
        assert_eq!(
            denied["diagnostic"],
            json!({"stage":stage,"diagnosticCode":code})
        );
        assert!(
            denied["diagnostics"]
                .as_array()
                .unwrap()
                .iter()
                .any(|row| row["code"] == code)
        );
        let binding: RuntimeBinding =
            serde_json::from_value(json!({"kind":"codex","instanceId":INSTANCE})).unwrap();
        let instance = RuntimeInstanceStore::new(data.path())
            .freeze(Some(&binding))
            .unwrap();
        let cold = CodexLease::acquire(
            data.path(),
            cwd.path(),
            &instance,
            &binding,
            LocalAccessLevel::RestrictedLocal,
        )
        .await
        .err()
        .expect("cold admission failure");
        assert_eq!(cold.code, top_code);
        assert_eq!(cold.version, probe["version"].as_str().map(str::to_owned));
        assert!(cold.blockers.iter().any(|blocker| blocker.code == code));
        let cold = json!(cold);
        assert_eq!(cold["diagnostic"], denied["diagnostic"]);
        for result in [result, denied, cold] {
            let body = result.to_string();
            for private in ["synthetic-secret", "private-user-cwd", "forge-private-path"] {
                assert!(!body.contains(private), "{body}");
            }
        }
    }
    cancel.cancel();
    handle.await.unwrap().unwrap();
}

#[tokio::test]
async fn global_peer_rejects_external_bindings_before_any_profile_patch_field_is_written() {
    let data = tempfile::tempdir().unwrap();
    let (mut client, cancel, handle) = server(data.path()).await;
    let bot = client.call("project.bot.ensureGlobal", json!({})).await;
    let workspace = bot["workspaceId"].as_str().unwrap();
    let profile_path = data
        .path()
        .join("projects")
        .join(workspace)
        .join("profile.json");
    // Kind-only Codex follows the same freeze+admit path as a project bot.
    // A machine with a probed Codex CLI may persist it; an unprobed one must
    // fail closed without GLOBAL_BOT_BUILTIN_ONLY and without writing the file.
    let before_kind = fs::read(&profile_path).unwrap();
    let kind_only = client
        .call(
            "project.profile.update",
            json!({
                "workspaceId":workspace, "displayName":"Must stay Peer",
                "proactivity":"high", "autoHandoffOnPolicyAccept":true,
                "runtimeBinding": {"kind":"codex"},
            }),
        )
        .await;
    assert_ne!(kind_only["code"], "GLOBAL_BOT_BUILTIN_ONLY", "{kind_only}");
    if kind_only["ok"] == false {
        assert_eq!(fs::read(&profile_path).unwrap(), before_kind);
    } else {
        assert_eq!(kind_only["profile"]["runtimeBinding"]["kind"], "codex");
    }
    for binding in [
        json!({"kind":"codex","instanceId":"codex-unprobed"}),
        json!({"kind":"claude_code","instanceId":"claude-unprobed"}),
        json!({"kind":"acp","instanceId":"acp-unprobed","acpProductId":"opencode"}),
        json!({"kind":"peer","instanceId":"codex-default"}),
    ] {
        let original = fs::read(&profile_path).unwrap();
        let denied = client.call("project.profile.update", json!({
            "workspaceId":workspace, "displayName":"Must stay Peer",
            "proactivity":"high", "autoHandoffOnPolicyAccept":true, "runtimeBinding": binding,
        })).await;
        assert_eq!(denied["ok"], false, "{denied}");
        assert_ne!(denied["code"], "GLOBAL_BOT_BUILTIN_ONLY", "{denied}");
        assert_eq!(fs::read(&profile_path).unwrap(), original);
    }
    let accepted = client
        .call(
            "project.profile.update",
            json!({
                "workspaceId":workspace, "runtimeBinding":{"kind":"peer"},
            }),
        )
        .await;
    assert_eq!(accepted["ok"], true, "{accepted}");
    cancel.cancel();
    handle.await.unwrap().unwrap();
}

// Run this test in a clean process with Finder PATH and an isolated HOME
// containing a trusted .local/bin/codex symlink to the installed executable.
#[cfg(target_os = "macos")]
#[tokio::test]
#[ignore = "requires a locally installed Codex with Finder environment"]
async fn real_finder_codex_admits_twelve_concurrent_requests() {
    assert_eq!(
        std::env::var("PATH").unwrap(),
        "/usr/bin:/bin:/usr/sbin:/sbin"
    );
    let data = tempfile::tempdir().unwrap();
    let (mut client, cancel, handle) = server(data.path()).await;
    for (method, params) in [
        (
            "runtime.instances.probe",
            json!({"instanceId":"codex-default"}),
        ),
        ("runtime.probe", json!({"kind":"codex"})),
    ] {
        let results = burst(&mut client, method, params).await;
        let mut admitted = 0;
        for row in results {
            let probe = if method == "runtime.probe" {
                &row
            } else {
                &row["probes"][0]
            };
            assert_eq!(probe["admitted"], true, "{probe}");
            assert!(probe["version"].is_string(), "{probe}");
            assert!(
                !probe["capabilities"]["models"]
                    .as_array()
                    .unwrap()
                    .is_empty(),
                "{probe}"
            );
            assert!(probe["diagnostic"].is_null(), "{probe}");
            admitted += 1;
        }
        eprintln!("{method}: {admitted}/12 Finder PATH probes admitted");
    }
    cancel.cancel();
    handle.await.unwrap().unwrap();
}

#[tokio::test]
async fn fast_probe_notifies_before_slow_sibling_and_preserves_exit() {
    let data = tempfile::tempdir().unwrap();
    let (mut client, cancel, handle) = server(data.path()).await;
    let bin = data.path().join("slow-cli");
    write_executable(&bin, "#!/bin/sh\n/bin/sleep 1\nexit 127\n");
    save_instance(&mut client, &bin).await;
    client
        .send(42, "runtime.instances.probe", json!({"all":true}))
        .await;
    let mut seen = vec![];
    let result = tokio::time::timeout(Duration::from_secs(45), async {
        loop {
            let mut line = String::new();
            assert_ne!(client.0.read_line(&mut line).await.unwrap(), 0);
            let v: Value = serde_json::from_str(&line).unwrap();
            if v["id"] == 42 {
                break v["result"].clone();
            }
            if v["method"] == "runtime.instances.probed" {
                seen.push(v["params"].clone());
            }
        }
    })
    .await
    .unwrap();
    assert_eq!(seen[0]["probes"][0]["kind"], "peer");
    assert!(seen.iter().all(|v| v["revision"] == result["revision"]));
    let p = seen
        .iter()
        .find(|v| v["probes"][0]["instanceId"] == INSTANCE)
        .unwrap();
    assert_eq!(p["probes"][0]["stageExitCodes"]["version"], 127);
    assert_eq!(p["probes"][0]["stage"], "interpreter");
    cancel.cancel();
    handle.await.unwrap().unwrap();
}

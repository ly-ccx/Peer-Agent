#![forbid(unsafe_code)]

use peer_core_rpc::DaemonClient;
use serde_json::{Value, json};
use std::{
    fs,
    io::{BufRead, BufReader, Read},
    path::Path,
    process::{Child, Command, Output, Stdio},
    time::Duration,
};

const BIN: &str = env!("CARGO_BIN_EXE_peer-native");

struct Daemon(Child);

impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn run(home: &Path, args: &[&str]) -> Output {
    Command::new(BIN)
        .args(args)
        .env("PEER_AGENT_HOME", home)
        .output()
        .expect("run peer-native")
}

fn result(output: &Output) -> Value {
    serde_json::from_slice(&output.stdout).expect("parse CLI receipt")
}

#[test]
fn daemon_pair_commands_use_the_live_daemon_and_enable_only_on_request() {
    let home = tempfile::tempdir().unwrap();
    let mut daemon = Daemon(
        Command::new(BIN)
            .args(["core", "--daemon"])
            .env("PEER_AGENT_HOME", home.path())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    let mut stdout = BufReader::new(daemon.0.stdout.take().unwrap());
    let mut ready = String::new();
    stdout.read_line(&mut ready).unwrap();
    assert_eq!(serde_json::from_str::<Value>(&ready).unwrap()["ok"], true);

    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    // Wait for remote-domain recovery without enabling access. Transport
    // startup can finish before the initial configuration has been persisted.
    runtime.block_on(async {
        let mut client = DaemonClient::connect_data_home(home.path(), "peer-cli", "test", vec![])
            .await
            .unwrap();
        let status = client
            .request_with_timeout("remoteAccess.status", json!({}), Duration::from_secs(2))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(status["enabled"], false);
    });
    let config_path = home.path().join("remote-access.json");
    let original = fs::read(&config_path).unwrap();
    let devices = run(home.path(), &["daemon", "devices", "--json"]);
    assert!(devices.status.success());
    assert_eq!(result(&devices)["devices"], json!([]));
    let denied = run(home.path(), &["daemon", "pair", "--json"]);
    assert!(!denied.status.success());
    assert_eq!(result(&denied)["code"], "REMOTE_ACCESS_DISABLED");
    let usage = run(home.path(), &["daemon", "devices", "--enable"]);
    assert_eq!(usage.status.code(), Some(2));
    assert_eq!(fs::read(&config_path).unwrap(), original);

    runtime.block_on(async {
        let mut client = DaemonClient::connect_data_home(home.path(), "peer-cli", "test", vec![])
            .await
            .unwrap();
        // Preconfigure the TLS loopback backend so this headless test never
        // broadcasts mDNS or opens an external interface.
        let status = client
            .request_with_timeout(
                "remoteAccess.setConfig",
                json!({
                    "expectedRevision": 0, "directEndpoints": ["https://127.0.0.1/peer"],
                    "directBindAddress": "127.0.0.1:0",
                }),
                Duration::from_secs(2),
            )
            .await
            .unwrap()
            .unwrap();
        assert_eq!(status["enabled"], false);
    });
    let paired = run(home.path(), &["daemon", "pair", "--enable", "--json"]);
    assert!(paired.status.success());
    let offer = result(&paired);
    let invitation = offer["uri"].as_str().unwrap();
    assert!(invitation.starts_with("peer://pair/"));
    assert_eq!(offer["ttlMs"], 300_000);
    assert!(offer.get("qr").is_none());
    let state: Value = serde_json::from_slice(&fs::read(&config_path).unwrap()).unwrap();
    assert_eq!(state["enabled"], true);
    assert_eq!(state["lanDiscoveryEnabled"], false);

    let revoke = run(
        home.path(),
        &["daemon", "revoke", "missing-device", "--json"],
    );
    assert!(revoke.status.success());
    assert_eq!(result(&revoke)["revoked"], false);
    assert!(run(home.path(), &["core", "stop"]).status.success());
    assert!(daemon.0.wait().unwrap().success());

    stdout.read_to_string(&mut ready).unwrap();
    let mut diagnostic = String::new();
    daemon
        .0
        .stderr
        .take()
        .unwrap()
        .read_to_string(&mut diagnostic)
        .unwrap();
    for output in [
        ready.as_str(),
        diagnostic.as_str(),
        std::str::from_utf8(&paired.stderr).unwrap(),
    ] {
        assert!(!output.contains(invitation));
        for credential in [
            "peer://pair/",
            "authToken",
            "oneTimePairingSecret",
            "routingToken",
            "reconnectKey",
            "pushKey",
        ] {
            assert!(!output.contains(credential), "credential in process output");
        }
    }
}

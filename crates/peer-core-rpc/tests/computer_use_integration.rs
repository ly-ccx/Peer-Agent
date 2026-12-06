#![forbid(unsafe_code)]

use peer_computer_use::{synthetic::*, *};
use peer_core_rpc::{ComputerUseRuntimeConfig, CoreEngine, CoreServerConfig, serve_connection};
use peer_runtime::{
    CancellationToken,
    computer_use_provider::*,
    progress::{ProgressDecision, StallDetector},
    providers::{EffectAdmission, ProviderCall, ProviderRegistry},
};
use peer_store::bot_bus_store::{BotBusStore, LeaseRequest};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    io,
    path::Path,
    sync::{Arc, Barrier, Mutex},
    time::{Duration, Instant},
};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader, DuplexStream, ReadHalf, WriteHalf},
    task::JoinHandle,
};

struct Client {
    read: BufReader<ReadHalf<DuplexStream>>,
    write: WriteHalf<DuplexStream>,
    next: u64,
}

impl Client {
    async fn connect(engine: Arc<CoreEngine>, name: &str) -> (Self, JoinHandle<io::Result<()>>) {
        let (client, core) = tokio::io::duplex(64 * 1024);
        let (read, write) = tokio::io::split(core);
        let server = tokio::spawn(serve_connection(engine, read, write));
        let (read, write) = tokio::io::split(client);
        let mut client = Self {
            read: BufReader::new(read),
            write,
            next: 1,
        };
        let id = client
            .send(
                "core.initialize",
                json!({
                    "protocolVersion":1,"client":{"name":name,"version":"fixture"}
                }),
            )
            .await;
        assert_eq!(client.receive(id).await["result"]["protocolVersion"], 1);
        (client, server)
    }

    async fn send(&mut self, method: &str, params: Value) -> u64 {
        let id = self.next;
        self.next += 1;
        let mut bytes = serde_json::to_vec(&json!({
            "jsonrpc":"2.0","method":method,"params":params,"id":id
        }))
        .unwrap();
        bytes.push(b'\n');
        self.write.write_all(&bytes).await.unwrap();
        id
    }

    async fn receive(&mut self, id: u64) -> Value {
        let mut raw = String::new();
        tokio::time::timeout(Duration::from_secs(4), self.read.read_line(&mut raw))
            .await
            .unwrap()
            .unwrap();
        let response: Value = serde_json::from_str(&raw).unwrap();
        assert_eq!(response["id"], id, "{response}");
        response
    }

    async fn call(&mut self, method: &str, params: Value) -> Value {
        let id = self.send(method, params).await;
        let reply = self.receive(id).await;
        assert!(reply.get("error").is_none(), "{reply}");
        reply["result"].clone()
    }
}

fn owner(bot: &str) -> Owner {
    Owner {
        bot: bot.into(),
        run: format!("{bot}-run"),
    }
}

fn window(bundle: &str, surface: Surface) -> WindowStamp {
    WindowStamp {
        device: "fixture-device".into(),
        login_session: "fixture-session".into(),
        app: AppIdentity {
            bundle_id: bundle.into(),
            executable_sha256: sha256(bundle.as_bytes()),
            publisher: "fixture-publisher".into(),
            canonical_executable: format!("/fixture/{bundle}"),
            pid: 12,
            process_birth: 3,
        },
        window: 7,
        generation: 1,
        geometry: Geometry {
            width: 16,
            height: 16,
            scale_milli: 1000,
            layout_generation: 1,
        },
        surface,
    }
}

fn driver(window: &WindowStamp) -> Arc<SyntheticDesktopDriver> {
    Arc::new(SyntheticDesktopDriver::new(FixtureWindow {
        facts: WindowFacts {
            stamp: window.clone(),
            safety: SurfaceSafety::Ordinary,
        },
        layout: ScreenLayout {
            geometry: window.geometry,
            coverage_complete: true,
            occluded_or_overlay: false,
            elements: vec![ElementMetadata {
                token: 1,
                parent: None,
                role: ElementRole::Password,
                visible: true,
                protected: Some(true),
                bounds: Some(Rect {
                    x: 2,
                    y: 2,
                    width: 4,
                    height: 4,
                }),
            }],
        },
        layout_after: None,
        labels: [(1, "SECRET-PASSWORD-SENTINEL".into())].into(),
        pixels: vec![173; 16 * 16 * 4],
        focus_token: None,
    }))
}

struct FixtureScope {
    windows: HashMap<String, (Owner, WindowStamp)>,
    grants: Mutex<HashMap<String, CallBinding>>,
}

impl FixtureScope {
    fn new(windows: impl IntoIterator<Item = (String, (Owner, WindowStamp))>) -> Arc<Self> {
        Arc::new(Self {
            windows: windows.into_iter().collect(),
            grants: Mutex::new(HashMap::new()),
        })
    }
}

impl PermissionAuthority for FixtureScope {
    fn verify(&self, reference: &str, binding: &CallBinding) -> bool {
        self.grants.lock().unwrap().get(reference) == Some(binding)
    }
}

impl ComputerUseTargetScope for FixtureScope {
    fn resolve(&self, context: &str, target_ref: &str) -> Option<(Owner, WindowStamp)> {
        matches!(context, "desktop:1" | "fixture-conversation")
            .then(|| self.windows.get(target_ref).cloned())
            .flatten()
    }

    fn approval(&self, _context: &str, binding: &CallBinding) -> Option<String> {
        let mut grants = self.grants.lock().unwrap();
        let reference = format!("fixture-grant-{}", grants.len());
        grants.insert(reference.clone(), binding.clone());
        Some(reference)
    }
}

struct BrowserGate(Arc<SyntheticDesktopDriver>);

impl BrowserRouteGuard for BrowserGate {
    fn resolve(&self, target: &WindowStamp) -> Result<Arc<dyn DesktopOsDriver>, ReasonCode> {
        match target.surface {
            Surface::Browser => Ok(self.0.clone()),
            Surface::Electron => Err(ReasonCode::BrowserDenied),
            _ => Err(ReasonCode::BrowserUnavailable),
        }
    }
}

fn enabled_policy(windows: &[WindowStamp]) -> ComputerUsePolicy {
    let allowed_apps: Vec<_> = windows
        .iter()
        .map(|target| AllowedApp {
            bundle_id: target.app.bundle_id.clone(),
            executable_sha256: target.app.executable_sha256,
            display_name: "Fixture".into(),
        })
        .collect();
    ComputerUsePolicy {
        enabled: true,
        bot_apps: ["alpha", "beta"]
            .into_iter()
            .map(|bot| {
                (
                    bot.into(),
                    allowed_apps
                        .iter()
                        .map(|app| app.bundle_id.clone())
                        .collect(),
                )
            })
            .collect(),
        allowed_apps,
    }
}

fn engine(home: &Path) -> Arc<CoreEngine> {
    CoreEngine::new(
        CoreServerConfig::new("fixture", home.to_path_buf()),
        CancellationToken::new(),
        None,
    )
    .unwrap()
}

fn installed(
    home: &Path,
    scope: Arc<FixtureScope>,
    native: Arc<SyntheticDesktopDriver>,
    browser: Option<Arc<dyn BrowserRouteGuard>>,
) -> Arc<CoreEngine> {
    CoreEngine::new_with_computer_use(
        CoreServerConfig::new("fixture", home.to_path_buf()),
        CancellationToken::new(),
        None,
        ComputerUseRuntimeConfig {
            native: Some(native),
            browser,
            authority: scope.clone(),
            journal: Arc::new(MemoryJournal::default()),
            scope,
            hotkey_registered: true,
        },
    )
    .unwrap()
}

fn action(call: &str, target: &str, operation: &str, delivery: &str) -> Value {
    json!({"version":1,"callId":call,"input":{
        "targetRef":target,"action":{"action":operation},"delivery":delivery
    }})
}

async fn enable(client: &mut Client, policy: ComputerUsePolicy) {
    let result = client
        .call(
            "computerUse.policy.update",
            json!({
                "version":1,"expectedRevision":0,"policy":policy
            }),
        )
        .await;
    assert_eq!(result["revision"], 1, "{result}");
}

#[tokio::test]
async fn defaults_closed_and_policy_cas_survives_core_restart() {
    let home = tempfile::tempdir().unwrap();
    let core = engine(home.path());
    let (mut client, server) = Client::connect(core.clone(), "peer-desktop").await;
    let (mut cli, cli_server) = Client::connect(core.clone(), "peer-cli").await;
    let denied = cli
        .send("computerUse.preflight", json!({"version":1}))
        .await;
    assert!(cli.receive(denied).await["error"]["code"].is_number());
    let default = client
        .call("computerUse.policy.get", json!({"version":1}))
        .await;
    assert_eq!(default["policy"]["enabled"], false);
    assert_eq!(default["revision"], 0);
    assert_eq!(default["emergencyStopHotkey"], "CommandOrControl+Shift+.");
    assert_eq!(default["helper"]["preflight"]["accessibility"], "unknown");
    assert_eq!(
        client
            .call(
                "computerUse.action.execute",
                action("a", "unknown", "inspect_tree", "background")
            )
            .await["code"],
        DISABLED
    );
    assert!(!home.path().join("computer-use-policy.json").exists());

    let mut bypass =
        json!({"version":1,"expectedRevision":0,"policy":ComputerUsePolicy::default()});
    bypass["policy"]["skipHardBlacklist"] = json!(true);
    let invalid = client.send("computerUse.policy.update", bypass).await;
    assert!(client.receive(invalid).await["error"]["code"].is_number());
    enable(&mut client, enabled_policy(&[])).await;
    let conflict = client
        .call(
            "computerUse.policy.update",
            json!({
                "version":1,"expectedRevision":0,"policy":ComputerUsePolicy::default()
            }),
        )
        .await;
    assert_eq!(conflict["code"], "COMPUTER_USE_POLICY_CONFLICT");
    assert_eq!(conflict["revision"], 1);
    assert_eq!(
        client
            .call(
                "computerUse.action.execute",
                action("a", "unknown", "inspect_tree", "background")
            )
            .await["reasonCode"],
        "untrusted_host"
    );
    let saved: Value = serde_json::from_slice(
        &std::fs::read(home.path().join("computer-use-policy.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(saved["audit"].as_array().unwrap().len(), 1);
    assert_eq!(saved["audit"][0]["enabledChanged"], true);
    drop((client, cli));
    server.await.unwrap().unwrap();
    cli_server.await.unwrap().unwrap();
    core.shutdown_and_drain().await;
    let reopened = engine(home.path());
    let (mut client, server) = Client::connect(reopened.clone(), "peer-desktop").await;
    let stored = client
        .call("computerUse.policy.get", json!({"version":1}))
        .await;
    assert_eq!(stored["revision"], 1);
    assert_eq!(stored["policy"]["enabled"], true);
    drop(client);
    server.await.unwrap().unwrap();
    reopened.shutdown_and_drain().await;
}

#[tokio::test]
async fn hard_blacklist_and_browser_gate_use_no_native_fallback() {
    let home = tempfile::tempdir().unwrap();
    let normal = window("test.notes", Surface::Native);
    let blocked = window("com.1password.fixture", Surface::Native);
    let browser = window("test.browser", Surface::Browser);
    let electron = window("test.electron", Surface::Electron);
    let webview = window("test.webview", Surface::WebView);
    let native = driver(&normal);
    let cdp = driver(&browser);
    let windows = [normal, blocked, browser, electron, webview];
    let scope = FixtureScope::new(
        ["normal", "blocked", "browser", "electron", "webview"]
            .into_iter()
            .zip(
                windows
                    .iter()
                    .cloned()
                    .map(|window| (owner("alpha"), window)),
            )
            .map(|(id, target)| (id.into(), target)),
    );
    let core = installed(
        home.path(),
        scope,
        native.clone(),
        Some(Arc::new(BrowserGate(cdp.clone()))),
    );
    let (mut client, server) = Client::connect(core.clone(), "peer-desktop").await;
    assert_eq!(native.counters(), Counters::default());
    assert_eq!(
        client
            .call(
                "computerUse.action.execute",
                action("disabled", "normal", "inspect_tree", "background")
            )
            .await["code"],
        DISABLED
    );
    assert_eq!(native.counters(), Counters::default());
    enable(&mut client, enabled_policy(&windows)).await;
    assert_eq!(native.counters(), Counters::default());
    let preflight = client
        .call("computerUse.preflight", json!({"version":1}))
        .await;
    assert_eq!(preflight["preflight"]["accessibility"], "granted");
    assert_eq!(native.counters().probes, 1);

    for (target, reason) in [
        ("blocked", "sensitive_surface"),
        ("electron", "browser_denied"),
        ("webview", "browser_unavailable"),
    ] {
        let result = client
            .call(
                "computerUse.action.execute",
                action(target, target, "inspect_tree", "background"),
            )
            .await;
        assert_eq!(result["reasonCode"], reason, "{result}");
    }
    assert_eq!(native.counters().identities, 0);
    assert_eq!(native.counters().captures, 0);
    assert_eq!(native.counters().inputs, 0);

    let result = client
        .call(
            "computerUse.action.execute",
            action("browser", "browser", "capture_window", "background"),
        )
        .await;
    assert_eq!(result["receipt"]["route"], "browser_cdp", "{result}");
    assert_eq!(result["receipt"]["outcome"], "confirmed");
    assert_eq!(result["observation"]["tree"]["untrusted"], true);
    assert_eq!(result["observation"]["redactedPreviewAvailable"], true);
    assert!(!result.to_string().contains("SECRET-PASSWORD-SENTINEL"));
    assert_eq!(cdp.counters().captures, 1);
    assert_eq!(cdp.counters().sensitive_values_read, 0);
    assert_eq!(native.counters().identities, 0);
    drop(client);
    server.await.unwrap().unwrap();
    core.shutdown_and_drain().await;
}

#[tokio::test]
async fn emergency_stop_releases_foreground_and_retains_unknown_dispatch() {
    let home = tempfile::tempdir().unwrap();
    let target = window("test.notes", Surface::Native);
    let native = driver(&target);
    let scope = FixtureScope::new([
        ("alpha".into(), (owner("alpha"), target.clone())),
        ("beta".into(), (owner("beta"), target.clone())),
    ]);
    let core = installed(home.path(), scope, native.clone(), None);
    let (mut client, server) = Client::connect(core.clone(), "peer-desktop").await;
    enable(&mut client, enabled_policy(std::slice::from_ref(&target))).await;
    client
        .call("computerUse.preflight", json!({"version":1}))
        .await;
    let store = Arc::new(BotBusStore::open(home.path()).unwrap());
    let contender = DesktopForegroundLeaseAdapter::new(store.clone(), "other-core".into());
    native.pause_at(Pause::AfterDispatch, false);
    let first = client
        .send(
            "computerUse.action.execute",
            action("first", "alpha", "activate_foreground", "foreground"),
        )
        .await;
    let paused = native.clone();
    assert!(
        tokio::task::spawn_blocking(move || paused.wait_paused(Duration::from_secs(2)))
            .await
            .unwrap()
    );
    let leases = store.transaction(|tx| tx.active_leases()).unwrap();
    assert_eq!(leases.len(), 1);
    assert_eq!(leases[0].holder, "alpha");
    assert_eq!(
        contender.acquire(
            &owner("beta"),
            &target,
            1,
            Instant::now() + Duration::from_secs(2)
        ),
        Err(ReasonCode::ForegroundBusy)
    );
    let second = client
        .call(
            "computerUse.action.execute",
            action("second", "beta", "activate_foreground", "foreground"),
        )
        .await;
    assert_eq!(second["receipt"]["reasonCode"], "foreground_busy");
    let stop = client
        .send("computerUse.emergencyStop", json!({"version":1}))
        .await;
    // The device may settle the original action before or after the stop reply.
    let mut replies = HashMap::new();
    for _ in 0..2 {
        let mut raw = String::new();
        tokio::time::timeout(Duration::from_secs(3), client.read.read_line(&mut raw))
            .await
            .unwrap()
            .unwrap();
        let reply: Value = serde_json::from_str(&raw).unwrap();
        replies.insert(reply["id"].as_u64().unwrap(), reply["result"].clone());
    }
    assert_eq!(replies[&stop]["quiesced"], true, "{:?}", replies[&stop]);
    assert_eq!(replies[&stop]["budgetMet"], true);
    println!("Offline Core stop receipt: {}", replies[&stop]);
    assert!(replies[&stop]["elapsedMs"].as_f64().unwrap() < 100.0);
    assert_eq!(replies[&first]["receipt"]["dispatchOutcome"], "unknown");
    assert_eq!(native.counters().key_ups, 1);
    assert_eq!(native.counters().button_ups, 1);
    let repeated = client
        .call(
            "computerUse.action.execute",
            action("first", "alpha", "activate_foreground", "foreground"),
        )
        .await;
    assert_eq!(repeated["receipt"]["dispatchOutcome"], "unknown");
    assert_eq!(native.counters().activations, 1);
    let next = contender
        .acquire(
            &owner("beta"),
            &target,
            2,
            Instant::now() + Duration::from_secs(2),
        )
        .unwrap();
    assert!(next.fence > leases[0].token);
    assert_eq!(next.owner.bot, "beta");
    contender.release_quiesced(&next).unwrap();
    drop(client);
    server.await.unwrap().unwrap();
    core.shutdown_and_drain().await;
}

#[test]
fn persistent_fence_rejects_public_reserve_expiry_and_late_release() {
    let home = tempfile::tempdir().unwrap();
    let store = Arc::new(BotBusStore::open(home.path()).unwrap());
    let target = window("test.notes", Surface::Native);
    let resource = peer_protocol::bot_bus::HostResourceKind::DesktopForeground;
    assert_eq!(
        serde_json::to_value(resource).unwrap(),
        "desktop_foreground"
    );
    let error = store
        .transaction(|tx| {
            tx.request_lease(&LeaseRequest {
                holder: "alpha",
                run: "run",
                host: "other",
                resource,
                now: 0,
                ttl_ms: 100,
                approved: true,
                wait: true,
            })
        })
        .unwrap_err();
    assert_eq!(error.code(), "LEASE_DESKTOP_HOST_REQUIRED");

    let barrier = Barrier::new(2);
    let (winner, first_adapter) = std::thread::scope(|scope| {
        let jobs: Vec<_> = ["alpha", "beta"]
            .into_iter()
            .map(|bot| {
                let store = Arc::new(BotBusStore::open(home.path()).unwrap());
                let adapter = DesktopForegroundLeaseAdapter::new(store, format!("core-{bot}"));
                let barrier = &barrier;
                let target = &target;
                scope.spawn(move || {
                    barrier.wait();
                    (
                        adapter.acquire(
                            &owner(bot),
                            target,
                            1,
                            Instant::now() + Duration::from_secs(2),
                        ),
                        adapter,
                    )
                })
            })
            .collect();
        let mut winner = None;
        for job in jobs {
            match job.join().unwrap() {
                (Ok(lease), adapter) => assert!(winner.replace((lease, adapter)).is_none()),
                (Err(reason), _) => assert_eq!(reason, ReasonCode::ForegroundBusy),
            }
        }
        winner.unwrap()
    });
    let persisted = store
        .transaction(|tx| tx.active_leases())
        .unwrap()
        .pop()
        .unwrap();
    assert_eq!(persisted.id, winner.id);
    assert_eq!(
        store
            .transaction(|tx| tx.release(&winner.id, winner.fence, None, i64::MAX))
            .unwrap_err()
            .code(),
        "LEASE_DESKTOP_QUIESCENCE_REQUIRED"
    );
    assert_eq!(
        first_adapter.check(&winner, winner.expires),
        Err(ReasonCode::LeaseInvalid)
    );
    assert!(
        store
            .transaction(|tx| tx.reclaim(i64::MAX, |_| true))
            .unwrap()
            .is_empty()
    );
    first_adapter.release_quiesced(&winner).unwrap();
    let next = first_adapter
        .acquire(
            &owner("beta"),
            &target,
            2,
            Instant::now() + Duration::from_secs(2),
        )
        .unwrap();
    first_adapter.release_quiesced(&winner).unwrap();
    assert!(first_adapter.check(&next, Instant::now()).is_ok());
    assert_eq!(
        first_adapter.check(&winner, Instant::now()),
        Err(ReasonCode::LeaseInvalid)
    );
}

#[tokio::test]
async fn projected_provider_feeds_stable_noop_to_the_shared_stall_detector() {
    let target = window("test.notes", Surface::Native);
    let native = driver(&target);
    native.set_effect(Effect::VerifiedUnchanged);
    let scope = FixtureScope::new([("window".into(), (owner("alpha"), target.clone()))]);
    let host = Arc::new(
        DriverAuthorizationHost::new(
            HostDependencies {
                native: Some(native.clone()),
                browser: None,
                authority: scope.clone(),
                journal: Arc::new(MemoryJournal::default()),
                leases: Arc::new(ForegroundLeaseGate::default()),
            },
            enabled_policy(&[target]),
            0,
            true,
            true,
        )
        .unwrap(),
    );
    host.user_recheck(Instant::now() + Duration::from_secs(1))
        .unwrap();
    let provider = ComputerUseToolProvider::new(host.clone(), scope);
    let mut registry = ProviderRegistry::default();
    registry.register(Box::new(
        provider.scoped("fixture-conversation".into(), "window".into()),
    ));
    let projection = registry.project().unwrap();
    assert!(projection.capability(ALIAS).is_some());
    let cancel = CancellationToken::new();
    let (port, host_task) = EffectAdmission::spawn_read_only_host(cancel.clone(), || true);
    let mut detector = StallDetector::default();
    for (idx, expected) in [
        ProgressDecision::Continue,
        ProgressDecision::Continue,
        ProgressDecision::Remind,
        ProgressDecision::Stalled,
    ]
    .into_iter()
    .enumerate()
    {
        let mut effect = registry
            .prepare(
                &projection,
                ALIAS,
                json!({
                    "action":{"action":"activate_foreground"},"delivery":"foreground"
                }),
                Path::new("."),
                Path::new("."),
            )
            .unwrap();
        let facts = effect.progress().unwrap();
        effect.admission(port.clone());
        let call = ProviderCall::for_host("fixture-conversation", &format!("call-{idx}"), "");
        let outcome = effect.start(call, cancel.clone()).unwrap().await;
        assert_eq!(outcome.output["outcome"], "suspected_noop");
        assert_eq!(
            detector.settle_round(facts.get().unwrap().clone()),
            expected
        );
    }
    host.user_save_policy(&PolicyDraft {
        expected_revision: 0,
        policy: ComputerUsePolicy::default(),
    })
    .unwrap();
    assert_eq!(registry.project().unwrap().capability(ALIAS), None);
    let stale = registry.prepare(
        &projection,
        ALIAS,
        json!({}),
        Path::new("."),
        Path::new("."),
    );
    assert!(matches!(stale, Err(error) if error.0 == DISABLED));
    cancel.cancel();
    drop(port);
    host_task.await.unwrap();
}

#[tokio::test]
async fn competing_policy_writers_share_one_revision() {
    let home = tempfile::tempdir().unwrap();
    let first = engine(home.path());
    let second = engine(home.path());
    let (mut a, a_server) = Client::connect(first.clone(), "peer-desktop").await;
    let (mut b, b_server) = Client::connect(second.clone(), "peer-desktop").await;
    let update = json!({
        "version":1,"expectedRevision":0,"policy":enabled_policy(&[])
    });
    let (a_answer, b_answer) = tokio::join!(
        a.call("computerUse.policy.update", update.clone()),
        b.call("computerUse.policy.update", update)
    );
    assert_ne!(a_answer["ok"], b_answer["ok"]);
    for receipt in [a_answer, b_answer] {
        assert_eq!(receipt["revision"], 1);
        if receipt["ok"] == false {
            assert_eq!(receipt["code"], "COMPUTER_USE_POLICY_CONFLICT");
        }
    }
    drop((a, b));
    a_server.await.unwrap().unwrap();
    b_server.await.unwrap().unwrap();
    first.shutdown_and_drain().await;
    second.shutdown_and_drain().await;
}

#[tokio::test]
async fn disconnect_releases_only_a_quiesced_lease() {
    let home = tempfile::tempdir().unwrap();
    let target = window("test.notes", Surface::Native);
    let native = driver(&target);
    let scope = FixtureScope::new([("window".into(), (owner("alpha"), target.clone()))]);
    let core = installed(home.path(), scope, native.clone(), None);
    let (mut client, server) = Client::connect(core.clone(), "peer-desktop").await;
    enable(&mut client, enabled_policy(std::slice::from_ref(&target))).await;
    client
        .call("computerUse.preflight", json!({"version":1}))
        .await;
    native.pause_at(Pause::AfterDispatch, false);
    client
        .send(
            "computerUse.action.execute",
            action("disconnect", "window", "activate_foreground", "foreground"),
        )
        .await;
    let paused = native.clone();
    assert!(
        tokio::task::spawn_blocking(move || paused.wait_paused(Duration::from_secs(2)))
            .await
            .unwrap()
    );
    drop(client);
    // The writer may close before or after Core finishes the action's receipt.
    let _ = tokio::time::timeout(Duration::from_secs(3), server)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(native.counters().key_ups, 1);
    let store = BotBusStore::open(home.path()).unwrap();
    assert!(
        store
            .transaction(|tx| tx.active_leases())
            .unwrap()
            .is_empty()
    );
    core.shutdown_and_drain().await;
}

#[tokio::test]
async fn a_persisted_orphan_blocks_stop_proof_and_foreground_admission() {
    let home = tempfile::tempdir().unwrap();
    let target = window("test.notes", Surface::Native);
    let native = driver(&target);
    let scope = FixtureScope::new([("window".into(), (owner("alpha"), target.clone()))]);
    let store = BotBusStore::open(home.path()).unwrap();
    store
        .acquire_desktop_foreground("old-bot", "old-run", "exited-core", 1, 1)
        .unwrap()
        .unwrap();
    let core = installed(home.path(), scope, native.clone(), None);
    let (mut client, server) = Client::connect(core.clone(), "peer-desktop").await;
    enable(&mut client, enabled_policy(std::slice::from_ref(&target))).await;
    client
        .call("computerUse.preflight", json!({"version":1}))
        .await;
    let stop = client
        .call("computerUse.emergencyStop", json!({"version":1}))
        .await;
    assert_eq!(stop["quiesced"], false);
    assert_eq!(stop["budgetMet"], false);
    assert_eq!(
        client
            .call(
                "computerUse.action.execute",
                action("new", "window", "activate_foreground", "foreground")
            )
            .await["reasonCode"],
        "quarantined"
    );
    assert_eq!(native.counters().activations, 0);
    assert_eq!(store.transaction(|tx| tx.active_leases()).unwrap().len(), 1);
    drop(client);
    server.await.unwrap().unwrap();
    core.shutdown_and_drain().await;
}

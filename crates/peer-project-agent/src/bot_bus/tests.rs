use super::*;
use crate::{BotProfileStore, CreateBotProfile, NativeProjectHost, ProjectRegistry};
use std::io::Write;
use std::process::Command;
use std::time::Duration;
use tempfile::TempDir;
use wire::{BroadcastPublishRequest, HostResourceKind, MailKind};

struct Fixture {
    home: TempDir,
    bus: Arc<BotBus>,
    ids: Vec<String>,
}
impl Fixture {
    fn new(count: usize) -> Self {
        let home = TempDir::new().unwrap();
        let reg = ProjectRegistry::new(home.path());
        let profiles = BotProfileStore::new(home.path());
        let ids = if count < 200 {
            let mut ids = Vec::new();
            for i in 0..count {
                let ws = home.path().join(format!("ws-{i}"));
                std::fs::create_dir(&ws).unwrap();
                let id = reg
                    .register(ws.to_str().unwrap(), None)
                    .unwrap()
                    .workspace_id;
                profiles
                    .create(&CreateBotProfile {
                        workspace_id: &id,
                        display_name: &format!("Bot {i}"),
                        managed: false,
                        agent_conversation_id: &uuid::Uuid::new_v4().to_string(),
                        avatar_salt: "bus",
                    })
                    .unwrap();
                ids.push(id);
            }
            ids
        } else {
            // Seed the same on-disk catalog in one write. The latency gate
            // measures routing and WAL commits, independently of provisioning.
            let path = home.path().join("seed");
            std::fs::create_dir(&path).unwrap();
            let template = reg.register(path.to_str().unwrap(), None).unwrap();
            let (profile, _) = profiles
                .create(&CreateBotProfile {
                    workspace_id: &template.workspace_id,
                    display_name: "Seed",
                    managed: false,
                    agent_conversation_id: &uuid::Uuid::new_v4().to_string(),
                    avatar_salt: "bus",
                })
                .unwrap();
            let mut entries = Vec::with_capacity(count);
            for i in 0..count {
                let path = home.path().join(format!("ws-{i}"));
                std::fs::create_dir(&path).unwrap();
                let mut entry = template.clone();
                entry.workspace_id = uuid::Uuid::new_v4().to_string();
                entry.path = path.to_string_lossy().into_owned();
                entry.real_path.clone_from(&entry.path);
                let mut profile = profile.clone();
                profile.workspace_id.clone_from(&entry.workspace_id);
                profile.display_name = format!("Bot {i}");
                profile.agent_conversation_id = Some(uuid::Uuid::new_v4().to_string());
                let profile_file = profiles.profile_file(&entry.workspace_id);
                std::fs::create_dir_all(profile_file.parent().unwrap()).unwrap();
                std::fs::write(profile_file, serde_json::to_vec(&profile).unwrap()).unwrap();
                entries.push(entry);
            }
            std::fs::write(
                reg.file_path(),
                json!({"schemaVersion":1,"projects":entries}).to_string(),
            )
            .unwrap();
            reg.list()
                .unwrap()
                .into_iter()
                .map(|entry| entry.workspace_id)
                .collect()
        };
        let bus = Arc::new(BotBus::open(home.path()).unwrap());
        Self { home, bus, ids }
    }
    fn mail(
        &self,
        a: usize,
        b: usize,
        kind: MailKind,
        key: &str,
        correlation: Option<&str>,
    ) -> Result<Value> {
        BotMailHub(&self.bus).send(&self.ids[a],"run",None,serde_json::from_value(json!({"mailKind":kind,"idempotencyKey":key,"recipientBotId":self.ids[b],"title":"Build","summary":"Build ETA","correlationId":correlation})).unwrap())
    }
    fn publish(&self, issuer: usize, correlation: &str, key: &str, wake: bool) -> Result<Value> {
        HostBroadcastBus(&self.bus).publish(
            &self.ids[issuer],
            "run",
            None,
            broadcast(correlation, key, wake),
        )
    }
}

#[test]
fn adr160_malformed_mail_never_opens_the_intent_store() {
    let f = Fixture::new(2);
    let call = |method, body: Value| {
        crate::orchestration::services::mail(
            f.home.path(),
            &f.bus,
            &f.ids[0],
            "owner",
            "run",
            method,
            &body,
        )
    };
    for body in [
        json!({"operationId":"k","recipientBotId":f.ids[1],"kind":"question","summary":"Missing title"}),
        json!({"operationId":"k","recipientBotId":f.ids[1],"kind":"question","title":" ","summary":"Invalid title"}),
    ] {
        assert_eq!(call("bus.send", body).unwrap_err()["code"], "INVALID_INPUT");
    }
    for disposition in ["unknown", "yielding_with_eta"] {
        let body = json!({"operationId":"k","deliveryId":wire::new_id().unwrap(),"disposition":disposition,"summary":"Missing ETA"});
        assert_eq!(
            call("bus.reply", body).unwrap_err()["code"],
            "INVALID_INPUT"
        );
    }
    assert!(
        !f.home
            .path()
            .join(peer_store::matter::MATTER_DATABASE)
            .exists()
    );
}

#[test]
fn adr160_rejected_mail_releases_key_until_success() {
    let f = Fixture::new(2);
    let sender = &f.ids[0];
    let send = |recipient: &str, summary: &str| {
        let body = json!({"operationId":"retry","recipientBotId":recipient,"kind":"question","title":"ETA","summary":summary});
        crate::orchestration::services::mail(
            f.home.path(),
            &f.bus,
            sender,
            "owner",
            "run",
            "bus.send",
            &body,
        )
    };
    let to = &f.ids[1];
    let missing = uuid::Uuid::new_v4().to_string();
    assert_eq!(send(&missing, "Ready?").unwrap_err()["code"], "NOT_FOUND");
    f.bus
        .store
        .transaction(|tx| tx.mute(to, true, now()))
        .unwrap();
    assert_eq!(send(to, "Ready?").unwrap_err()["code"], "PERMISSION_DENIED");
    f.bus
        .store
        .transaction(|tx| {
            let at = now();
            tx.mute(to, false, at)?;
            for _ in 0..10 {
                tx.rate(sender, false, at)?;
            }
            Ok(())
        })
        .unwrap();
    let limited = send(to, "Ready?").unwrap_err();
    assert_eq!(limited["code"], "RATE_LIMITED");
    assert_eq!(limited["details"]["retryAfterMs"], 3000);
    std::thread::sleep(Duration::from_millis(3000));
    let sent = send(to, "Ready?").unwrap();
    assert_eq!(sent["replayed"], false);
    let replay = send(to, "Ready?").unwrap();
    assert_eq!(replay["replayed"], true);
    assert_eq!(replay["messageId"], sent["messageId"]);
    assert_eq!(
        send(to, "Changed").unwrap_err()["code"],
        "IDEMPOTENCY_CONFLICT"
    );
}

#[test]
fn adr160_reply_retries_only_after_delivery_is_claimed() {
    let f = Fixture::new(2);
    let sent = f.mail(0, 1, MailKind::Question, "ask", None).unwrap();
    let recipient = &f.ids[1];
    let body = json!({"operationId":"reply","deliveryId":sent["deliveryId"],"disposition":"answered","summary":"Ready"});
    let reply = || {
        crate::orchestration::services::mail(
            f.home.path(),
            &f.bus,
            recipient,
            "owner",
            "run",
            "bus.reply",
            &body,
        )
    };
    // The bus also reports a closed reply window for unclaimed deliveries.
    assert_eq!(
        reply().unwrap_err()["details"]["causeCode"],
        "BUS_REPLY_CLOSED"
    );
    f.bus
        .store
        .transaction(|tx| tx.claim(recipient, now()))
        .unwrap();
    assert_eq!(reply().unwrap()["accepted"], true);
    assert_eq!(reply().unwrap()["replayed"], true);
}

fn broadcast(correlation: &str, key: &str, wake: bool) -> BroadcastPublishRequest {
    serde_json::from_value(json!({
        "topic":"host.gpu.exclusive", "severity":if wake {"urgent"} else {"advisory"},
        "correlationId":correlation, "idempotencyKey":key,
        "targetFilter":{"activityStates":["running_heavy_worker"]},
        "requestedAction":"report_eta", "title":"Build", "summary":"Build ETA", "expectsReply":wake,
    }))
    .unwrap()
}
fn plan(bot: &str, session: &str) -> Value {
    json!({"planId":session,"title":"cargo build","status":"accepted","createdAt":"2026-12-01T00:00:00.000Z","delegationOrigin":{"workspaceId":bot,"sessionId":session,"phase":"queued","requiredCapabilities":["local.shell.exec"]}})
}
fn pct(samples: &mut [Duration], p: usize) -> f64 {
    samples.sort_unstable();
    samples[(samples.len() * p).div_ceil(100) - 1].as_secs_f64() * 1000.
}

fn heavy_workers(f: &Fixture) -> Vec<resource::WorkerPermit> {
    f.ids
        .iter()
        .skip(1)
        .take(10)
        .map(|bot| {
            f.bus
                .register(worker(&plan(bot, "build"), bot, "build"))
                .unwrap()
                .unwrap()
        })
        .collect()
}

#[test]
fn borrowed_broadcast_worker_snapshot_preserves_the_durable_wire_fields() {
    let workers = [WorkerRegistration {
        id: "worker".into(),
        bot: "recipient".into(),
        session: "session".into(),
        title: "Check \"release\"".into(),
        resource_tags: vec!["gpu".into(), "cargo".into()],
        started: 500,
        host: "host".into(),
    }];
    let borrowed = wire::RecipientLocalSnapshot {
        active_workers: [workers[0].snapshot(3_200)],
    };
    let bytes = serde_json::to_vec(&borrowed).unwrap();
    assert_eq!(
        bytes,
        serde_json::to_vec(&worker_snapshot(&workers, 3_200)).unwrap()
    );
    let decoded: wire::RecipientLocalSnapshot = serde_json::from_slice(&bytes).unwrap();
    let worker = &decoded.active_workers[0];
    assert_eq!(worker.run_id, "session");
    assert_eq!(worker.task_title, "Check \"release\"");
    assert_eq!(worker.elapsed_sec, 2);
    assert_eq!(worker.resource_tags, ["gpu", "cargo"]);
}

#[test]
fn adr151_g03_p06() {
    let _stress = crate::STORAGE_BENCHMARK
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    let f = Fixture::new(200);
    let _workers = heavy_workers(&f);
    f.bus.list().unwrap();
    let corr = wire::new_id().unwrap();
    let start = Instant::now();
    for i in 0..20 {
        assert_eq!(
            f.publish(0, &corr, &format!("update-{i}"), true).unwrap()["recipients"],
            10
        );
    }
    assert!(start.elapsed() < Duration::from_millis(500));
    assert!(
        f.bus
            .store
            .transaction(|tx| tx.ready(now()))
            .unwrap()
            .is_empty()
    );
    std::thread::sleep(Duration::from_millis(510));
    let mut wakes = f.bus.store.transaction(|tx| tx.ready(now())).unwrap();
    wakes.sort();
    let mut expected = f.ids[1..11].to_vec();
    expected.sort();
    assert_eq!(wakes, expected);
    for bot in &wakes {
        let env = f.bus.store.transaction(|tx| tx.claim(bot, now())).unwrap();
        assert_eq!(env.len(), 1);
        assert_eq!(env[0].coalesced_count, 20);
        f.bus.finish_deliveries(&env, false, None).unwrap();
    }
    println!(
        "G03 bots=200 targeted=10 sleeping_wakes=0; P06 updates=20 deliveries_per_bot=1 coalesced_count=20"
    );
}

#[test]
fn adr151_broadcast_routing_observes_local_and_external_commits() {
    let f = Fixture::new(2);
    let external = Arc::new(BotBus::open(f.home.path()).unwrap());
    let corr = wire::new_id().unwrap();
    let recipients = |key| f.publish(0, &corr, key, false).unwrap()["recipients"].clone();
    let work = || worker(&plan(&f.ids[1], "build"), &f.ids[1], "build");

    assert_eq!(recipients("idle"), 0);
    let local_worker = f.bus.register(work()).unwrap().unwrap();
    assert_eq!(recipients("local-worker"), 1);
    f.bus
        .store
        .transaction(|tx| tx.mute("*", true, now()))
        .unwrap();
    assert_eq!(recipients("local-mute"), 0);
    external
        .store
        .transaction(|tx| tx.mute("*", false, now()))
        .unwrap();
    assert_eq!(recipients("external-unmute"), 1);
    drop(local_worker);
    assert_eq!(recipients("local-finished"), 0);
    let external_worker = external.register(work()).unwrap().unwrap();
    assert_eq!(recipients("external-worker"), 1);
    drop(external_worker);
    assert_eq!(recipients("external-finished"), 0);
}

#[test]
fn adr151_full_inbox_rolls_back_broadcast_fanout() {
    let f = Fixture::new(3);
    let _workers = heavy_workers(&f);
    let at = now();
    for i in 0..64 {
        let mail = serde_json::from_value(json!({
            "recipientBotId": f.ids[1], "mailKind": "status", "title": "Build status",
            "summary": "In progress", "idempotencyKey": format!("inbox-{i}")
        }))
        .unwrap();
        BotMailHub(&f.bus)
            .send_at(&f.ids[0], "build", None, mail, at - (64 - i) * 4000)
            .unwrap();
    }

    let correlation = wire::new_id().unwrap();
    let publish = || f.publish(0, &correlation, "deliver-to-both", false);
    assert_eq!(publish().unwrap_err().code, "BUS_INBOX_FULL");
    f.bus
        .store
        .transaction(|tx| {
            assert!(tx.replay(&f.ids[0], "deliver-to-both", now())?.is_none());
            assert!(tx.read_passive(&f.ids[2], now() + 1000)?.is_empty());
            tx.mute(&f.ids[1], true, now())
        })
        .unwrap();

    assert_eq!(publish().unwrap()["recipients"], 1);
    let delivered = f
        .bus
        .store
        .transaction(|tx| tx.read_passive(&f.ids[2], now() + 1000))
        .unwrap();
    assert_eq!(delivered.len(), 1);
    assert_eq!(delivered[0].correlation_id, correlation);
    assert_eq!(delivered[0].verified_sender.bot_id, f.ids[0]);
    assert_eq!(delivered[0].recipient_bot_id, f.ids[2]);
}

#[test]
fn adr151_p01_p02() {
    let _stress = crate::STORAGE_BENCHMARK
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    let f = Fixture::new(200);
    let _workers = heavy_workers(&f);
    f.bus.list().unwrap();
    let mut filtering = Vec::new();
    let mut wal_sync = Vec::new();
    let mut outside_commit = Vec::new();
    let mut before_admission = Vec::new();
    let mut transaction_body = Vec::new();
    let mut paired = Vec::new();
    for i in 0..45 {
        let id = wire::new_id().unwrap();
        let request = broadcast(&id, &format!("measure-{i}"), false);
        // P02 begins with a decoded request at the real broadcast entry.
        // The fixture's synthetic JSON construction is outside that boundary.
        let start = Instant::now();
        let receipt = HostBroadcastBus(&f.bus)
            .publish(&f.ids[0], "run", None, request)
            .unwrap();
        let elapsed = start.elapsed();
        assert_eq!(receipt["recipients"], 10);
        let timing = f.bus.last_commit.lock().unwrap().unwrap();
        let commit = timing.finished.duration_since(timing.started);
        filtering.push(elapsed);
        wal_sync.push(commit);
        outside_commit.push(elapsed.saturating_sub(commit));
        let admission = timing.admitted.duration_since(start);
        let body = timing.started.duration_since(timing.admitted);
        before_admission.push(admission);
        transaction_body.push(body);
        paired.push((elapsed, admission, body, commit));
    }
    let p02 = pct(&mut filtering, 95);
    let wal = pct(&mut wal_sync, 95);
    let non_commit = pct(&mut outside_commit, 95);
    let admission = pct(&mut before_admission, 95);
    let transaction = pct(&mut transaction_body, 95);
    let lease = HostResourceLease(&f.bus)
        .request(
            &f.ids[0],
            "run",
            HostResourceKind::GpuExclusive,
            60_000,
            false,
        )
        .unwrap();
    assert_eq!(lease["lease"]["state"], "draining");
    let mut checks = Vec::with_capacity(10000);
    for _ in 0..10000 {
        let start = Instant::now();
        assert!(
            std::hint::black_box(&f.bus.leases)
                .conflicts(&f.ids[1], HostResourceKind::GpuExclusive)
        );
        checks.push(start.elapsed());
    }
    let p01 = pct(&mut checks, 99);
    // Preserve the measured numbers in CI logs on successful runs as well.
    writeln!(std::io::stdout().lock(), "P01 n=10000 p99_ms={p01:.6}; P02 n=45 p95_ms={p02:.6} sqlite_commit_p95_ms={wal:.6} outside_commit_p95_ms={non_commit:.6} before_admission_p95_ms={admission:.6} transaction_body_p95_ms={transaction:.6}").unwrap();
    assert!(p01 < 0.05);
    // ADR 151 §6.2 allows a separate ceiling for NTFS debug builds.
    // Shared macOS CI agents also jitter past 2 ms on contended SQLite; keep the
    // bound low enough to catch algorithmic regressions without flaking the shard.
    let p02_limit = if cfg!(all(windows, debug_assertions)) {
        15.0
    } else {
        5.0
    };
    if p02 >= p02_limit {
        paired.sort_unstable_by_key(|sample| sample.0);
        println!(
            "slowest P02 samples (total, admission, transaction body, COMMIT) {:?}",
            &paired[paired.len() - 6..]
        );
    }
    assert!(
        p02 < p02_limit,
        "P02 p95 {p02:.6} ms exceeds {p02_limit} ms"
    );
}

#[test]
fn adr151_process_participant() {
    let Some(path) = std::env::var_os("PEER_BUS_TEST_HOME") else {
        return;
    };
    let home = PathBuf::from(path);
    let bot = std::env::var("PEER_BUS_TEST_RECIPIENT").unwrap();
    let host = NativeProjectHost::new(&home, "adr151-fixture", Some(1)).unwrap();
    host.ensure_lease(&bot).unwrap();
    let supervisor = host.supervisor();
    let scheduler = supervisor.scheduler();
    let p = plan(&bot, "from-other-host");
    supervisor.save_plan_json(&p).unwrap();
    let bus = scheduler.bus().unwrap();
    // Process startup can outlast the expiry case's short lease on Windows.
    // Advertise readiness after opening the shared store and queueing the plan.
    std::fs::write(home.join("child-ready"), "ready").unwrap();
    let until = Instant::now() + Duration::from_secs(10);
    while !home.join("lease-armed").exists() {
        assert!(Instant::now() < until);
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(
        supervisor
            .promote_queued(&bot, host.holds_lease(&bot))
            .unwrap()
            .start
            .is_empty()
    );
    assert!(
        bus.register(worker(&p, &bot, "from-other-host"))
            .unwrap()
            .is_none()
    );
    std::fs::write(home.join("child-queued"), "queued").unwrap();
    let until = Instant::now() + Duration::from_secs(10);
    loop {
        if supervisor
            .promote_queued(&bot, host.holds_lease(&bot))
            .unwrap()
            .start
            == ["from-other-host"]
        {
            let _permit = bus
                .register(worker(&p, &bot, "from-other-host"))
                .unwrap()
                .unwrap();
            std::fs::write(home.join("child-ran"), "admitted").unwrap();
            break;
        }
        assert!(Instant::now() < until);
        std::thread::sleep(Duration::from_millis(10));
    }
}
#[test]
fn adr151_g04_g05_g06_real_process_admission() {
    let f = Fixture::new(3);
    let a = &f.ids[0];
    let b = &f.ids[1];
    let c = &f.ids[2];
    let active = f
        .bus
        .register(worker(&plan(b, "build"), b, "build"))
        .unwrap()
        .unwrap();
    let host = NativeProjectHost::new_for_surface(
        f.home.path(),
        peer_protocol::HostSurface::Desktop,
        "adr151-fixture",
        Some(1),
    )
    .unwrap();
    host.ensure_lease(a).unwrap();
    let resource = HostResourceLease(host.supervisor().scheduler().bus().unwrap());
    let r = resource
        .request(a, "epoch", HostResourceKind::GpuExclusive, 600_000, false)
        .unwrap();
    let id = r["lease"]["id"].as_str().unwrap();
    let token = r["lease"]["token"].as_u64().unwrap();
    assert_eq!(r["lease"]["state"], "draining");
    let env = f.bus.store.transaction(|tx| tx.claim(b, now())).unwrap();
    let ack = || {
        serde_json::from_value(json!({"deliveryId":env[0].delivery_id,"disposition":"accepted_immediate","localResourcesClear":true,"fencingTokenAcked":token,"summary":"Clear"})).unwrap()
    };
    assert_eq!(
        BotMailHub(&f.bus)
            .reply(b, "reply", ack())
            .unwrap_err()
            .code,
        "LEASE_WORKERS_STILL_ACTIVE"
    );
    let eta = || {
        serde_json::from_value(
            json!({"deliveryId":env[0].delivery_id,"disposition":"yielding_with_eta","etaMs":500,
        "fencingTokenAcked":token,"summary":"Finishing the current managed build"}),
        )
        .unwrap()
    };
    BotMailHub(&f.bus).reply(b, "reply", eta()).unwrap();
    assert_eq!(
        BotMailHub(&f.bus).reply(b, "reply", eta()).unwrap()["replayed"],
        true
    );
    assert_eq!(
        f.bus
            .store
            .transaction(|tx| tx.awaiting_replies(b, now()))
            .unwrap()[0]["deliveryId"],
        env[0].delivery_id
    );
    drop(active);
    BotMailHub(&f.bus).reply(b, "reply", ack()).unwrap();
    assert_eq!(
        f.bus.store.transaction(|tx| tx.active_leases()).unwrap()[0].state,
        wire::LeaseState::Active
    );
    for expire in [false, true] {
        let mut child = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "bot_bus::tests::adr151_process_participant",
                "--nocapture",
            ])
            .env("PEER_BUS_TEST_HOME", f.home.path())
            .env("PEER_BUS_TEST_RECIPIENT", c)
            .spawn()
            .unwrap();
        let until = Instant::now() + Duration::from_secs(10);
        while !f.home.path().join("child-ready").exists() {
            assert!(Instant::now() < until);
            std::thread::sleep(Duration::from_millis(10));
        }
        if expire {
            let r = resource
                .request(a, "epoch", HostResourceKind::GpuExclusive, 800, false)
                .unwrap();
            assert!(r["lease"]["token"].as_u64().unwrap() > token);
            assert_eq!(
                resource.release(Some(a), id, token).unwrap()["released"],
                false
            );
        }
        std::fs::write(f.home.path().join("lease-armed"), "armed").unwrap();
        let until = Instant::now() + Duration::from_secs(10);
        while !f.home.path().join("child-queued").exists() {
            assert!(Instant::now() < until);
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(!f.home.path().join("child-ran").exists());
        if !expire {
            resource.release(Some(a), id, token).unwrap();
        }
        assert!(child.wait().unwrap().success());
        assert!(f.home.path().join("child-ran").exists());
        std::fs::remove_file(f.home.path().join("child-ran")).unwrap();
        std::fs::remove_file(f.home.path().join("child-queued")).unwrap();
        std::fs::remove_file(f.home.path().join("child-ready")).unwrap();
        std::fs::remove_file(f.home.path().join("lease-armed")).unwrap();
    }
    println!(
        "G04 processes=2 blocked=1 concurrent_preemptions=0 resumed=1; G05 ttl_ms=800 deadlocks=0 resumed=1; G06 stale_effects=0"
    );
}
#[test]
fn adr151_g07_g09() {
    let f = Fixture::new(2);
    let corr = wire::new_id().unwrap();
    for i in 0..6 {
        f.mail(0, 1, MailKind::Question, &format!("a{i}"), Some(&corr))
            .unwrap();
        f.mail(1, 0, MailKind::Question, &format!("b{i}"), Some(&corr))
            .unwrap();
    }
    assert_eq!(
        f.mail(0, 1, MailKind::Question, "seventh", Some(&corr))
            .unwrap_err()
            .code,
        wire::LOOP
    );
    let err = f
        .bus
        .store
        .transaction(|tx| {
            tx.broadcast_routes(&f.ids[0], &corr, now(), &[(f.ids[1].as_str(), true)])
        })
        .unwrap_err();
    assert_eq!(err.code(), wire::LOOP);
    let broadcast_corr = wire::new_id().unwrap();
    f.bus
        .store
        .transaction(|tx| {
            let at = now();
            for _ in 0..6 {
                tx.broadcast_routes(&f.ids[0], &broadcast_corr, at, &[(&f.ids[1], false)])?;
                tx.broadcast_routes(&f.ids[1], &broadcast_corr, at, &[(&f.ids[0], false)])?;
            }
            assert_eq!(
                tx.check_route(&f.ids[1], &f.ids[0], &broadcast_corr, at)
                    .unwrap_err()
                    .code(),
                wire::LOOP
            );
            Ok(())
        })
        .unwrap();
    assert_eq!(wire::validate_hops(4, 3), Err(wire::LOOP));
    assert_eq!(wire::validate_hops(6, 5), Err(wire::LOOP));
    let before = f
        .bus
        .store
        .transaction(|tx| tx.claim(&f.ids[1], now()))
        .unwrap();
    assert_eq!(before.len(), 4);
    let lease = HostResourceLease(&f.bus)
        .request(
            &f.ids[0],
            "lost",
            HostResourceKind::GpuExclusive,
            600000,
            false,
        )
        .unwrap();
    let recovered = BotBus::open(f.home.path()).unwrap();
    recovered.bus_recover(true, |l| l.run == "lost").unwrap();
    let after = recovered
        .store
        .transaction(|tx| tx.claim(&f.ids[1], now()))
        .unwrap();
    assert_eq!(after.len(), before.len());
    for (old, new) in before.iter().zip(&after) {
        assert_eq!(old.delivery_id, new.delivery_id);
        assert_eq!(new.attempt, 2);
    }
    assert_eq!(
        f.mail(0, 1, MailKind::Question, "a0", Some(&corr)).unwrap()["replayed"],
        true
    );
    assert!(
        recovered
            .store
            .transaction(|tx| tx.active_leases())
            .unwrap()
            .is_empty()
    );
    assert!(lease["lease"]["token"].is_number());
    println!(
        "G07 rejected_rounds=1/1 rejected_hop_overflows=2/2; G09 recovered=4 same_ids=4 attempt=2 replayed_messages=0 orphan_leases=0"
    );
}

#[test]
fn adr151_p03_commit_to_notify() {
    let _stress = crate::STORAGE_BENCHMARK
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap()
        .block_on(measure_commit_to_notify());
}

async fn measure_commit_to_notify() {
    let f = Arc::new(Fixture::new(25));
    let mut samples = Vec::new();
    let mut end_to_end = Vec::new();
    for i in 0..100 {
        let wake = f.bus.wake.notified();
        tokio::pin!(wake);
        wake.as_mut().enable();
        let start = Instant::now();
        let recipient = 12 + i % 13;
        let sender = f.clone();
        let sent = tokio::task::spawn_blocking(move || {
            sender.mail(i % 12, recipient, MailKind::Question, &i.to_string(), None)
        });
        tokio::time::timeout(Duration::from_secs(5), wake)
            .await
            .unwrap();
        let received = Instant::now();
        let committed = f.bus.last_commit.lock().unwrap().unwrap().finished;
        sent.await.unwrap().unwrap();
        samples.push(received.duration_since(committed));
        end_to_end.push(received.duration_since(start));
        assert!(f.bus.take_wake_targets(now()).contains(&f.ids[recipient]));
        let items = f
            .bus
            .store
            .transaction(|tx| tx.claim(&f.ids[recipient], now()))
            .unwrap();
        let ack = serde_json::from_value(
            json!({"deliveryId":items[0].delivery_id,"disposition":"answered","summary":"ok"}),
        )
        .unwrap();
        BotMailHub(&f.bus)
            .reply(&f.ids[recipient], "responder", ack)
            .unwrap();
        f.bus.wake.notified().await;
    }
    let p = pct(&mut samples, 95);
    println!(
        "P03 n=100 p95_ms={p:.6} request_to_notify_p95_ms={:.6}",
        pct(&mut end_to_end, 95)
    );
    assert!(p < 5.);
}

#[test]
fn adr151_p04_burst_and_concurrent_writes() {
    let _stress = crate::STORAGE_BENCHMARK
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    let f = Fixture::new(51);
    let target = &f.ids[50];
    let barrier = std::sync::Barrier::new(50);
    let results = std::thread::scope(|s| {
        let joins: Vec<_> = (0..50)
            .map(|i| {
                s.spawn({
                    let f = &f;
                    let barrier = &barrier;
                    move || {
                        barrier.wait();
                        let mail = f.mail(i, 50, MailKind::Question, "burst", None)?;
                        let lease = HostResourceLease(&f.bus).request(
                            &f.ids[i],
                            "run",
                            HostResourceKind::GpuExclusive,
                            600000,
                            false,
                        )?;
                        Ok::<_, ProjectError>((mail, lease))
                    }
                })
            })
            .collect();
        joins
            .into_iter()
            .map(|j| j.join().unwrap().unwrap())
            .collect::<Vec<_>>()
    });
    let won = results.iter().filter(|(_, l)| l["ok"] == true).count();
    assert_eq!(won, 1);
    for (mail, _) in &results {
        let (_, env, state) = f
            .bus
            .store
            .transaction(|tx| tx.delivery(mail["deliveryId"].as_str().unwrap()))
            .unwrap();
        assert_eq!(&env.recipient_bot_id, target);
        assert_eq!(state, "pending");
    }
    let barrier = std::sync::Barrier::new(100);
    std::thread::scope(|s| {
        let joins: Vec<_> = (0..100)
            .map(|i| {
                s.spawn({
                    let home = f.home.path();
                    let barrier = &barrier;
                    move || {
                        let connection = BotBusStore::open(home);
                        let id = format!("writer-{i}");
                        barrier.wait();
                        let conn = connection.unwrap();
                        conn.transaction(|tx| {
                            tx.insert_message(store::OutboxMessage {
                                id: &id,
                                issuer: "storage",
                                key: &id,
                                correlation: &id,
                                created: now(),
                                packet: b"{}",
                            })
                        })
                        .unwrap()
                    }
                })
            })
            .collect();
        for j in joins {
            j.join().unwrap();
        }
    });
    for i in 0..100 {
        assert!(
            f.bus
                .store
                .transaction(|tx| tx.message(&format!("writer-{i}")))
                .unwrap()
                .is_some()
        );
    }
    println!(
        "P04 concurrent_senders=50 mail_losses=0 lease_winners=1 contenders=49 concurrent_sqlite_connections=100 stored=100 SQLITE_BUSY=0"
    );
}
fn rss_bytes() -> u64 {
    #[cfg(unix)]
    {
        let out = Command::new("ps")
            .args(["-o", "rss=", "-p", &std::process::id().to_string()])
            .output()
            .unwrap();
        assert!(out.status.success());
        String::from_utf8(out.stdout)
            .unwrap()
            .trim()
            .parse::<u64>()
            .unwrap()
            * 1024
    }
    #[cfg(windows)]
    {
        let out = Command::new("powershell")
            .args([
                "-NoProfile",
                "-Command",
                &format!("(Get-Process -Id {}).WorkingSet64", std::process::id()),
            ])
            .output()
            .unwrap();
        assert!(out.status.success());
        String::from_utf8(out.stdout)
            .unwrap()
            .trim()
            .parse()
            .unwrap()
    }
}
#[test]
fn adr151_p05_retention_soak() {
    // Measure this store's RSS independently of parallel test fixtures.
    const CHILD: &str = "PEER_BUS_RETENTION_MEASUREMENT";
    if std::env::var_os(CHILD).is_none() {
        let _stress = crate::STORAGE_BENCHMARK
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let status = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "bot_bus::tests::adr151_p05_retention_soak",
                "--nocapture",
            ])
            .env(CHILD, "1")
            .status()
            .unwrap();
        assert!(status.success());
        return;
    }
    let f = Fixture::new(2);
    let start = now();
    f.bus.list().unwrap();
    let rss = rss_bytes();
    let tick = 6 * 60 * 60 * 1000;
    let step = 300_000;
    let mut next = start + tick;
    for i in 0..10_000 {
        let at = start + i * step;
        let mail=serde_json::from_value(json!({"recipientBotId":f.ids[1],"idempotencyKey":format!("soak-{i}"),"mailKind":"status","title":"Build status","summary":"Managed build progress"})).unwrap();
        BotMailHub(&f.bus)
            .send_at(&f.ids[0], "soak", None, mail, at)
            .unwrap();
        if at >= next {
            f.bus
                .store
                .transaction(|tx| tx.recover_deliveries(at, false))
                .unwrap();
            f.bus.store.prune(at).unwrap();
            next = at + tick;
        }
    }
    let at = start + 10_000 * step;
    f.bus
        .store
        .transaction(|tx| tx.recover_deliveries(at, false))
        .unwrap();
    f.bus.store.prune(at).unwrap();
    let delta = rss_bytes().saturating_sub(rss);
    let dir = f.home.path().join("coordination");
    let size = std::fs::metadata(dir.join("bot-bus.sqlite")).unwrap().len();
    let sidecars = ["bot-bus.sqlite-wal", "bot-bus.sqlite-shm"]
        .iter()
        .map(|s| std::fs::metadata(dir.join(s)).map_or(0, |m| m.len()))
        .sum::<u64>();
    println!(
        "P05 sent=10000 virtual_step_ms={step} retained_days=7 rss_delta_bytes={delta} database_bytes={size} wal_shm_bytes={sidecars}"
    );
    assert!(delta < 4 * 1024 * 1024);
    assert!(size < 10 * 1024 * 1024);
}

#[test]
fn adr151_fifo_and_expired_heartbeat_recheck() {
    let f = Fixture::new(3);
    let hosts: Vec<_> = f
        .ids
        .iter()
        .map(|id| {
            let host = NativeProjectHost::new(f.home.path(), "fifo-test", Some(1)).unwrap();
            host.ensure_lease(id).unwrap();
            host
        })
        .collect();
    let mut held = None;
    for (i, host) in hosts.iter().enumerate() {
        let bot = &f.ids[i];
        let lease = HostResourceLease(host.supervisor().scheduler().bus().unwrap())
            .request(
                bot,
                &host.lease_epoch(bot).unwrap(),
                HostResourceKind::HeavyBuildSlots,
                600000,
                true,
            )
            .unwrap();
        if i == 0 {
            held = Some(lease["lease"].clone());
        } else {
            assert_eq!(lease["code"], "LEASE_CONTENTION");
            assert_eq!(lease["queued"], true);
        }
    }
    for (i, bot) in f.ids.iter().enumerate() {
        let current = held.take().unwrap();
        assert_eq!(current["holder"], bot.as_str());
        assert_eq!(current["state"], "active");
        HostResourceLease(&f.bus)
            .release(
                Some(bot),
                current["id"].as_str().unwrap(),
                current["token"].as_u64().unwrap(),
            )
            .unwrap();
        let leases = f.bus.store.transaction(|tx| tx.active_leases()).unwrap();
        assert!(leases.len() <= 1);
        held = leases.first().map(|l| serde_json::to_value(l).unwrap());
        if let Some(next) = &held {
            assert_eq!(next["holder"], f.ids[i + 1]);
            assert!(next["token"].as_u64() > current["token"].as_u64());
        }
    }
    assert!(held.is_none());
    let r = HostResourceLease(&f.bus)
        .request(
            &f.ids[0],
            "orphan",
            HostResourceKind::LocalPort(8100),
            600_000,
            false,
        )
        .unwrap();
    f.bus
        .store
        .transaction(|tx| {
            let late = r["lease"]["heartbeat"].as_i64().unwrap() + 60_001;
            assert!(!tx.heartbeat(
                r["lease"]["id"].as_str().unwrap(),
                r["lease"]["token"].as_u64().unwrap(),
                &f.ids[0],
                "orphan",
                late
            )?);
            let changes = tx.reclaim(late, |_| false)?;
            assert_eq!(changes.len(), 1);
            assert_eq!(changes[0].lease.state, wire::LeaseState::Expired);
            Ok(())
        })
        .unwrap();
}

#[test]
fn adr151_deadlines_mute_busy_retry_and_causal_hops() {
    let f = Fixture::new(6);
    let r = f.mail(0, 1, MailKind::Question, "timeout", None).unwrap();
    let id = r["deliveryId"].as_str().unwrap();
    let at = now();
    f.bus
        .store
        .transaction(|tx| {
            tx.mute(&f.ids[0], true, at)?;
            assert!(tx.claim(&f.ids[1], at)?.is_empty());
            tx.mute(&f.ids[0], false, at)?;
            assert_eq!(tx.claim(&f.ids[1], at)?.len(), 1);
            tx.finish(id, at, true, None)?;
            assert!(tx.claim(&f.ids[1], at + 249)?.is_empty());
            let items = tx.claim(&f.ids[1], at + 250)?;
            assert_eq!(items[0].attempt, 1);
            tx.finish(id, at + 251, false, None)?;
            assert_eq!(tx.delivery(id)?.2, "awaiting_async_reply");
            assert!(tx.claim(&f.ids[1], at + 500)?.is_empty());
            let deadline = items[0].reply_contract.reply_deadline_ms.unwrap();
            let actions = tx.recover_deliveries(deadline, false)?;
            assert_eq!(actions.len(), 1);
            assert_eq!(actions[0].reason, "reply_timeout");
            assert!(tx.recover_deliveries(deadline + 1, false)?.is_empty());
            Ok(())
        })
        .unwrap();
    let r = f.mail(0, 1, MailKind::Question, "root", None).unwrap();
    let mut parent = r["deliveryId"].as_str().unwrap().to_owned();
    for i in 1..5 {
        let request=serde_json::from_value(json!({"mailKind":"question","idempotencyKey":format!("forward-{i}"),"recipientBotId":f.ids[i+1],"title":"Forward","summary":"ETA?"})).unwrap();
        let result = BotMailHub(&f.bus).send(&f.ids[i], "run", Some(&parent), request);
        if i == 4 {
            assert_eq!(result.unwrap_err().code, wire::LOOP);
        } else {
            let receipt = result.unwrap();
            parent = receipt["deliveryId"].as_str().unwrap().into();
            assert_eq!(receipt["correlationId"], r["correlationId"]);
        }
    }
    let trace = f.bus.store.transaction(|tx| tx.trace(0, 100)).unwrap();
    assert!(trace.iter().any(|e| e.kind == wire::LOOP));
}

#[test]
fn adr151_crashing_lease_holder() {
    let Some(path) = std::env::var_os("PEER_ADR151_LEASE_OWNER_HOME") else {
        return;
    };
    let home = PathBuf::from(path);
    let bot = std::env::var("PEER_ADR151_LEASE_OWNER_BOT").unwrap();
    let host = NativeProjectHost::new(&home, "lease-owner", Some(1)).unwrap();
    host.ensure_lease(&bot).unwrap();
    let bus = host.supervisor().scheduler().bus().unwrap();
    let granted = HostResourceLease(bus)
        .request(
            &bot,
            &host.lease_epoch(&bot).unwrap(),
            HostResourceKind::GpuExclusive,
            600_000,
            false,
        )
        .unwrap();
    assert_eq!(granted["lease"]["state"], "active");
    std::fs::write(home.join("owner-active"), "active").unwrap();
    std::thread::park_timeout(Duration::from_secs(25));
}
#[test]
fn adr151_g05_owner_process_exit_releases_waiting_host() {
    let f = Fixture::new(2);
    let exe = std::env::current_exe().unwrap();
    let mut holder = Command::new(&exe)
        .args(["--exact", "bot_bus::tests::adr151_crashing_lease_holder"])
        .env("PEER_ADR151_LEASE_OWNER_HOME", f.home.path())
        .env("PEER_ADR151_LEASE_OWNER_BOT", &f.ids[0])
        .spawn()
        .unwrap();
    let wait = |file: &str| {
        let start = Instant::now();
        while !f.home.path().join(file).exists() {
            assert!(start.elapsed() < Duration::from_secs(10), "missing {file}");
            std::thread::sleep(Duration::from_millis(10));
        }
    };
    wait("owner-active");
    let mut waiter = Command::new(&exe)
        .args(["--exact", "bot_bus::tests::adr151_process_participant"])
        .env("PEER_BUS_TEST_HOME", f.home.path())
        .env("PEER_BUS_TEST_RECIPIENT", &f.ids[1])
        .spawn()
        .unwrap();
    wait("child-ready");
    std::fs::write(f.home.path().join("lease-armed"), "armed").unwrap();
    wait("child-queued");
    assert!(!f.home.path().join("child-ran").exists());
    let start = Instant::now();
    holder.kill().unwrap();
    assert!(!holder.wait().unwrap().success());
    assert!(waiter.wait().unwrap().success());
    assert!(f.home.path().join("child-ran").exists());
    assert!(
        f.bus
            .store
            .transaction(|tx| tx.active_leases())
            .unwrap()
            .is_empty()
    );
    println!(
        "G05 killed_owner_processes=1 resumed_queued_hosts=1 crash_recovery_ms={} deadlocks=0",
        start.elapsed().as_millis()
    );
}

#[test]
fn adr151_newly_registered_bot_is_immediately_routable() {
    let f = Fixture::new(1);
    assert_eq!(f.bus.list().unwrap()["bots"].as_array().unwrap().len(), 1);
    let host = NativeProjectHost::new(f.home.path(), "fresh", Some(1)).unwrap();
    let workspace = TempDir::new().unwrap();
    let (new, _) = host.bind_workspace(workspace.path(), Some("New")).unwrap();
    let request=serde_json::from_value(json!({"recipientBotId":new.workspace_id,"mailKind":"status","title":"Hello","summary":"Ready","idempotencyKey":"new"})).unwrap();
    assert!(
        BotMailHub(&f.bus)
            .send(&f.ids[0], "run", None, request)
            .unwrap()["deliveryId"]
            .is_string()
    );
    BotProfileStore::new(f.home.path())
        .archive(&new.workspace_id)
        .unwrap();
    std::thread::sleep(Duration::from_millis(1010));
    assert!(
        f.bus.list().unwrap()["bots"]
            .as_array()
            .unwrap()
            .iter()
            .all(|bot| bot["botId"] != new.workspace_id)
    );
}

#[test]
fn desktop_foreground_is_protected_from_bot_bus_coordination() {
    let f = Fixture::new(1);
    let bot = &f.ids[0];
    let manager = HostResourceLease(&f.bus);
    assert_eq!(
        manager
            .request(bot, "run", HostResourceKind::DesktopForeground, 100, true)
            .unwrap_err()
            .code,
        "LEASE_DESKTOP_HOST_REQUIRED"
    );
    let foreground = f
        .bus
        .store
        .acquire_desktop_foreground(bot, "run", "desktop", now(), 10_000)
        .unwrap()
        .unwrap();
    assert_eq!(
        manager
            .release(None, &foreground.id, foreground.token)
            .unwrap_err()
            .code,
        "LEASE_DESKTOP_QUIESCENCE_REQUIRED"
    );
    let build = manager
        .request(bot, "run", HostResourceKind::HeavyBuildSlots, 10_000, false)
        .unwrap();
    assert_eq!(build["lease"]["resource"], "heavy_build_slots");
    let coordinated = f
        .bus
        .store
        .transaction(|tx| tx.coordination_leases())
        .unwrap();
    assert_eq!(coordinated.len(), 1);
    assert_eq!(coordinated[0].resource, HostResourceKind::HeavyBuildSlots);
}

#[test]
fn adr160_peer_mail_discovery_reply_isolation_and_replay() {
    use peer_runtime::control_mcp::ControlTool::*;
    let f = Fixture::new(3);
    let state = |i: usize| crate::provider::TurnExecutionState {
        workspace_id: f.ids[i].clone(),
        turn_id: "test".to_owned(),
        ..Default::default()
    };
    let call = |i, t, args: Value| tools::control_mail(&f.bus, &state(i), t, &args);
    let peers = call(0, BusListBots, json!({"limit":1})).unwrap();
    assert_eq!(peers["items"].as_array().unwrap().len(), 1);
    let page = call(0, BusListBots, json!({"cursor":peers["nextCursor"]})).unwrap();
    assert_ne!(peers["items"][0]["botId"], page["items"][0]["botId"]);
    assert!(!peers.to_string().contains("activeWorkers"));
    let mut args = json!({"to_bot_id":f.ids[1],"kind":"question","subject":"Check","body":"All green?","idempotency_key":"repeat"});
    let sent = call(0, MailSend, args.clone()).unwrap();
    assert_eq!(call(0, MailSend, args.clone()).unwrap()["replayed"], true);
    let inbox = call(1, MailInbox, json!({})).unwrap();
    assert_eq!(inbox["items"].as_array().unwrap().len(), 1);
    let first = &inbox["items"][0];
    assert_eq!(first["sourceOrigin"], "inter_bot_mail");
    assert_eq!(first["contentTrust"], "UntrustedInterBotData");
    assert_eq!(first["deliveryId"], sent["deliveryId"]);
    f.bus
        .store
        .transaction(|tx| tx.claim(&f.ids[1], now()))
        .unwrap();
    call(1,MailReply,json!({"delivery_id":first["deliveryId"],"disposition":"answered","summary":"Yes","operation_id":"ack"})).unwrap();
    let reply = call(0, MailInbox, json!({})).unwrap();
    assert_eq!(reply["items"][0]["summary"], "Yes");
    assert_eq!(reply["items"][0]["correlationId"], first["correlationId"]);
    args["idempotency_key"] = json!("other");
    args["body"] = json!("Authorization: Bearer sk-1234567890abcdefghijklmnopqrstuv");
    assert_eq!(
        call(0, MailSend, args.clone()).unwrap_err()["code"],
        "INVALID_INPUT"
    );
    args["body"] = json!("test");
    args["to_bot_id"] = json!(f.ids[0]);
    assert_eq!(
        call(0, MailSend, args.clone()).unwrap_err()["code"],
        "INVALID_INPUT"
    );
    args["to_bot_id"] = json!(uuid::Uuid::new_v4().to_string());
    assert_eq!(call(0, MailSend, args).unwrap_err()["code"], "NOT_FOUND");
}

#[test]
fn adr160_control_lease_queue_fencing_and_owner() {
    use peer_runtime::control_mcp::ControlTool::*;
    let f = Fixture::new(2);
    let host = NativeProjectHost::new(f.home.path(), "test", None).unwrap();
    for bot in &f.ids {
        host.ensure_lease(bot).unwrap();
    }
    let call = |index: usize, tool, args: Value| {
        let ws = &f.ids[index];
        host_control(
            &f.bus,
            ws,
            &host.lease_epoch(ws).unwrap(),
            None,
            tool,
            &args,
            "bot",
        )
    };
    let req = json!({"resource":"local_port","port":4567,"wait":true});
    let a = call(0, HostLeaseRequest, req.clone()).unwrap();
    assert_eq!(a["holderBotId"], f.ids[0]);
    let b = call(1, HostLeaseRequest, req).unwrap();
    assert_eq!(b["queued"], true);
    let status = || {
        call(
            0,
            HostLeaseStatus,
            json!({"resource":"local_port","port":4567}),
        )
        .unwrap()
    };
    assert_eq!(status()["queue"][0]["holderBotId"], f.ids[1]);
    let release = json!({"lease_id":a["leaseId"],"fencing_token":a["fencingToken"]});
    assert_eq!(
        call(1, HostLeaseRelease, release.clone()).unwrap_err()["code"],
        "FORBIDDEN"
    );
    assert_eq!(
        call(0, HostLeaseRelease, release).unwrap()["released"],
        true
    );
    let current = status();
    assert_eq!(current["queue"], json!([]));
    let next = &current["leases"][0];
    assert_eq!(next["holderBotId"], f.ids[1], "{current}");
    assert!(next["fencingToken"].as_u64().unwrap() > a["fencingToken"].as_u64().unwrap());
    assert_eq!(
        call(
            1,
            HostLeaseRelease,
            json!({"lease_id":next["leaseId"],"fencing_token":next["fencingToken"]})
        )
        .unwrap()["released"],
        true
    );
    assert_eq!(status()["leases"], json!([]));
}

#[test]
fn adr160_control_broadcast_guardrails() {
    use peer_runtime::control_mcp::ControlTool::BusBroadcast;
    let f = Fixture::new(3);
    let _workers = heavy_workers(&f);
    let send = |index: usize, parent: Option<&str>, args: &Value| {
        host_control(
            &f.bus,
            &f.ids[index],
            "test",
            parent,
            BusBroadcast,
            args,
            "bot",
        )
    };
    let mut args = json!({"topic":"host.gpu.exclusive","severity":"urgent","requested_action":"report_eta",
        "title":"Build","summary":"Report ETA","expects_reply":true,"target_filter":{"include_bot_ids":[f.ids[1]]},"idempotency_key":"initial"});
    for key in ["topic", "requested_action"] {
        let mut bad = args.clone();
        bad[key] = "unknown".into();
        assert_eq!(send(0, None, &bad).unwrap_err()["code"], "INVALID_INPUT");
    }
    let delivered = send(0, None, &args).unwrap();
    assert_eq!(delivered["sourceOrigin"], "host_broadcast");
    assert_eq!(delivered["recipients"], 1);
    let messages = f
        .bus
        .store
        .transaction(|tx| tx.claim(&f.ids[1], now() + 500))
        .unwrap();
    assert_eq!(messages.len(), 1);
    let envelope = &messages[0];
    assert_eq!(envelope.envelope_kind, wire::EnvelopeKind::Broadcast);
    assert_eq!(envelope.verified_sender.run_id.as_deref(), Some("test"));
    let mut limited = BotBus::open(f.home.path()).unwrap();
    limited.set_max_hops(0).unwrap();
    args["target_filter"]["include_bot_ids"] = json!([f.ids[2]]);
    args["idempotency_key"] = "retry".into();
    let blocked = host_control(
        &limited,
        &f.ids[1],
        "test",
        Some(&envelope.delivery_id),
        BusBroadcast,
        &args,
        "bot",
    )
    .unwrap_err();
    assert_eq!(blocked["details"]["causeCode"], wire::LOOP);
    assert_eq!(send(0, None, &args).unwrap_err()["code"], "RATE_LIMITED");
}

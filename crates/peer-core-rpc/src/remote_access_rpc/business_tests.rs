mod model;
mod relay;

use super::*;
use crate::{CoreServerConfig, DaemonClient, DaemonOptions, serve_daemon};
use futures_util::{SinkExt, StreamExt};
use peer_client_core::{
    ClientHandshake, D3Entity, DeviceGrant, EngineSelection, FrameTransport,
    InMemoryHardwareKeyStore, PairingPayload, PushPlatform, PushSubscription, RemoteRequest,
    RemoteResponse, RuntimeKind, SecureChannel, SendMessage, TransportFuture, request_over_noise,
};
use tokio::{
    net::TcpStream,
    time::{timeout, timeout_at},
};
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, tungstenite::Message};

const DEADLINE: Duration = Duration::from_secs(5);
// ADR 155 D2 measures the externally visible disconnect in one second.
const REVOCATION_DEADLINE: Duration = Duration::from_secs(1);
const PHONE: &str = "d3-phone";

struct PhoneWire(WebSocketStream<MaybeTlsStream<TcpStream>>);

impl FrameTransport for PhoneWire {
    fn send(&mut self, frame: Vec<u8>) -> TransportFuture<'_, ()> {
        Box::pin(async move {
            self.0
                .send(Message::Binary(frame.into()))
                .await
                .map_err(|_| Error::Offline)
        })
    }

    fn receive(&mut self) -> TransportFuture<'_, Vec<u8>> {
        Box::pin(async {
            loop {
                match self.0.next().await {
                    Some(Ok(Message::Binary(frame))) => return Ok(frame.to_vec()),
                    Some(Ok(Message::Ping(_))) => {
                        self.0.flush().await.map_err(|_| Error::Offline)?
                    }
                    Some(Ok(Message::Pong(_))) => {}
                    _ => return Err(Error::Offline),
                }
            }
        })
    }
}

async fn local(client: &mut DaemonClient, method: &str, params: Value) -> Value {
    client
        .request_with_timeout(method, params, DEADLINE)
        .await
        .unwrap_or_else(|error| panic!("{method} transport failed: {error:?}"))
        .unwrap_or_else(|error| panic!("{method} failed: {error:?}"))
}

async fn pair(
    client: &mut DaemonClient,
    uri: &str,
    device: &str,
) -> (DeviceGrant, SecureChannel, PhoneWire) {
    let offer = local(client, "remoteAccess.createPairing", json!({})).await;
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64;
    let offer = PairingPayload::parse_uri(offer["uri"].as_str().unwrap(), now).unwrap();
    let (handshake, hello) = ClientHandshake::pair(offer, device.to_owned(), now).unwrap();
    let mut wire = PhoneWire(
        tokio_tungstenite::connect_async_with_config(uri, None, true)
            .await
            .unwrap()
            .0,
    );
    wire.send(hello.to_frame().unwrap()).await.unwrap();
    let confirmation = handshake.receive(&wire.receive().await.unwrap()).unwrap();
    let fingerprint = confirmation.fingerprint();
    let hardware = InMemoryHardwareKeyStore::new([9; 32], [10; 32]);
    let (awaiting, proof) = confirmation.prove(&hardware, Some(&fingerprint)).unwrap();
    wire.send(proof).await.unwrap();
    let status = local(client, "remoteAccess.status", json!({})).await;
    let pending = local(client, "remoteAccess.pendingConfirmations", json!({})).await;
    assert_eq!(
        pending["pendingConfirmations"],
        status["pendingConfirmations"]
    );
    let confirmation = &pending["pendingConfirmations"][0];
    assert_eq!(confirmation["fingerprint"], fingerprint);
    let confirmed = local(
        client,
        "remoteAccess.confirmPairing",
        json!({
            "confirmationId": confirmation["confirmationId"], "fingerprint":fingerprint,
        }),
    )
    .await;
    assert_eq!(confirmed["ok"], true);
    let pending = local(client, "remoteAccess.pendingConfirmations", json!({})).await;
    assert_eq!(pending, json!({"pendingConfirmations":[]}));
    let (grant, channel) = awaiting.finish(&wire.receive().await.unwrap()).unwrap();
    (grant, channel, wire)
}

async fn remote(
    channel: &mut SecureChannel,
    wire: &mut dyn FrameTransport,
    request: RemoteRequest,
) -> RemoteResponse {
    let kind = std::mem::discriminant(&request);
    timeout(DEADLINE, request_over_noise(channel, wire, request))
        .await
        .unwrap_or_else(|_| panic!("D3 request {kind:?} timed out"))
        .unwrap_or_else(|error| panic!("D3 request {kind:?} failed: {error:?}"))
}

#[tokio::test]
async fn direct_noise_dispatch_changes_host_state_and_reconnect_cannot_revive_revoked_device() {
    let home = store::private_test_home();
    crate::project_host::seed_injected_model(home.path());
    let shutdown = CancellationToken::new();
    let (ready, waiting) = oneshot::channel();
    let daemon = tokio::spawn(serve_daemon(
        CoreServerConfig::new("d3-test", home.path().to_owned()),
        DaemonOptions::default(),
        shutdown.clone(),
        Some(Box::new(move |descriptor| {
            let _ = ready.send(descriptor.clone());
        })),
    ));
    let descriptor = timeout(DEADLINE, waiting).await.unwrap().unwrap();
    let mut client = DaemonClient::connect_descriptor(&descriptor, "peer-cli", "d3-test", vec![])
        .await
        .unwrap();
    let baseline = local(&mut client, "remoteAccess.status", json!({})).await;
    assert!(baseline["lanListener"].is_null());
    assert!(baseline["directListener"].is_null());
    assert_eq!(baseline["lanAdvertising"], false);

    let config = local(
        &mut client,
        "remoteAccess.setConfig",
        json!({
            "expectedRevision":0, "enabled":true, "directBindAddress":"127.0.0.1:0",
            "directEndpoints":["https://127.0.0.1/peer"],
        }),
    )
    .await;
    let uri = format!("ws://{}/peer", config["directListener"].as_str().unwrap());
    let bot = local(
        &mut client,
        "project.bot.create",
        json!({
            "kind":"managed", "managedRoot":home.path().join("bots"), "name":"D3 Fixture",
            "startFamiliarize":false,
        }),
    )
    .await;
    assert_eq!(bot["ok"], true, "{bot}");
    let workspace = bot["profile"]["workspaceId"].as_str().unwrap().to_owned();
    let started = Instant::now();
    let (grant, mut channel, mut wire) = pair(&mut client, &uri, PHONE).await;
    let pairing = started.elapsed();
    assert!(pairing < Duration::from_secs(3));
    let (_, mut admin, mut admin_wire) = pair(&mut client, &uri, "d3-admin").await;

    let usage = home.path().join("usage");
    std::fs::create_dir_all(&usage).unwrap();
    let ledger = [
        ("usd", "2", "USD", "api_actual"),
        ("cny", "11", "CNY", "api_actual"),
        ("sub", "4", "USD", "subscription_equivalent"),
    ]
    .map(|(id, amount, currency, basis)| {
        json!({
            "id":id,"conversationId":"fixture","at":peer_project_agent::now_iso(),
            "inputTokens":3,"outputTokens":2,"estimatedCost":amount,
            "currency":currency,"costBasis":basis,
        })
    });
    let log = ledger
        .iter()
        .map(|row| format!("{row}\n"))
        .collect::<String>();
    std::fs::write(usage.join("requests.jsonl"), log).unwrap();
    let RemoteResponse::Snapshot(snapshot) =
        remote(&mut channel, &mut wire, RemoteRequest::SyncSnapshot).await
    else {
        panic!("real host snapshot missing");
    };
    assert!(
        snapshot
            .entities
            .iter()
            .any(|entity| matches!(entity, D3Entity::Bot(bot) if bot.workspace_id == workspace))
    );
    assert!(snapshot.event_seq > 0);
    let RemoteResponse::LogicalSnapshotV2(logical) = remote(
        &mut channel,
        &mut wire,
        RemoteRequest::LogicalSnapshotV2 {
            workspace_id: workspace.clone(),
            sources: vec![],
            cursor: None,
        },
    )
    .await
    else {
        panic!("missing logical projection")
    };
    assert_eq!(logical.workspace_id, workspace);
    assert!(snapshot.entities.iter().any(|e|matches!(e,D3Entity::Bot(b) if b.workspace_id==workspace&&b.conversation_id.as_ref()==Some(&logical.projection.logical_conversation_id))));
    let ledger = snapshot
        .entities
        .iter()
        .find_map(|entity| match entity {
            D3Entity::Ledger(ledger) => Some(ledger),
            _ => None,
        })
        .expect("same-source USD and CNY ledger");
    assert_eq!(ledger.today.len(), 3);
    assert_eq!(ledger.trailing_30_days, ledger.today);
    for (currency, reference, amount) in [
        ("USD", false, "2"),
        ("CNY", false, "11"),
        ("USD", true, "4"),
    ] {
        assert!(ledger.today.iter().any(|row| row.currency == currency
            && row.is_subscription_equivalent() == reference
            && Some(row.amount) == peer_protocol::DecimalAmount::parse(amount)));
    }
    let send = SendMessage {
        client_mutation_id: Uuid::new_v4(),
        workspace_id: workspace.clone(),
        conversation_id: None,
        text: "d3-direct-sentinel".into(),
        engine: Some(EngineSelection {
            kind: RuntimeKind::Peer,
            instance_id: "peer-builtin".into(),
            model: None,
            effort: None,
        }),
    };
    for _ in 0..2 {
        match remote(
            &mut channel,
            &mut wire,
            RemoteRequest::SendMessage(send.clone()),
        )
        .await
        {
            RemoteResponse::Dispatch(peer_client_core::DispatchReceipt::Acknowledged {
                ..
            }) => {}
            RemoteResponse::Rejected(error) => panic!("host send rejected: {error:?}"),
            _ => panic!("host did not acknowledge the input"),
        }
    }
    let profile = peer_project_agent::BotProfileStore::new(home.path())
        .read(&workspace)
        .unwrap();
    let k = peer_store::matter::v10::MatterKernelV10::open_live(home.path()).unwrap();
    let bot_id = profile.registration_id.unwrap();
    let logical = k.logical_for_bot(&workspace, &bot_id).unwrap().unwrap();
    let db =
        rusqlite::Connection::open(home.path().join(peer_store::matter::MATTER_DATABASE)).unwrap();
    assert_eq!(db.query_row("SELECT count(*) FROM input_admissions i JOIN timeline_outbox o ON i.input_ref=o.deterministic_message_id WHERE i.logical_conversation_id=? AND o.payload_json->>'$.message.content'=?",rusqlite::params![logical,send.text],|r|r.get::<_,i64>(0)).unwrap(),1);
    // Same client_mutation_id with a different engine is rejected as an idempotency conflict;
    // a new client_mutation_id with an unconfigured instance fails cleanly without panicking.
    let conflict = remote(
        &mut channel,
        &mut wire,
        RemoteRequest::SendMessage(SendMessage {
            engine: Some(EngineSelection {
                kind: RuntimeKind::Codex,
                instance_id: "codex-default".into(),
                model: None,
                effort: None,
            }),
            ..send
        }),
    )
    .await;
    assert!(matches!(conflict, RemoteResponse::Rejected(_)));

    tokio::time::sleep(Duration::from_millis(101)).await;
    let RemoteResponse::Delta(delta) = remote(
        &mut channel,
        &mut wire,
        RemoteRequest::SyncDelta {
            since_event_seq: snapshot.event_seq,
        },
    )
    .await
    else {
        panic!("host delta missing");
    };
    assert!(delta.event_seq > snapshot.event_seq);
    assert!(matches!(
        remote(
            &mut channel,
            &mut wire,
            RemoteRequest::ReleaseRuntimePool { instance_id: None }
        )
        .await,
        RemoteResponse::RuntimeReleased(_)
    ));
    #[cfg(unix)]
    {
        use peer_client_core::{HandoffCommit, HandoffTarget};
        use std::os::unix::fs::PermissionsExt;

        let runtime = home.path().join("d3-codex");
        std::fs::write(
            &runtime,
            include_bytes!("../../tests/fixtures/codex-direct.py"),
        )
        .unwrap();
        std::fs::set_permissions(&runtime, std::fs::Permissions::from_mode(0o700)).unwrap();
        let install = local(
            &mut client,
            "runtime.instances.upsert",
            json!({
                "instance":{"instanceId":"d3-codex","manifestId":"codex","authMode":"byos",
                            "displayName":"D3 Codex Fixture","enabled":true,"binaryPath":runtime}
            }),
        )
        .await;
        assert!(install["instance"].is_object(), "{install}");
        let source = logical.as_str();
        let target = HandoffTarget {
            workspace_id: workspace.clone(),
            source_conversation_id: source.into(),
            target_instance_id: "d3-codex".into(),
            target_model: None,
            target_effort: None,
        };
        let preview = remote(
            &mut channel,
            &mut wire,
            RemoteRequest::ConversationHandoffPreview(target.clone()),
        )
        .await;
        assert!(matches!(preview,RemoteResponse::HandoffPreview(receipt)
            if !receipt.settled && receipt.blockers.iter().any(|code| code == "queued_input")));
        let enabled = local(
            &mut client,
            "project.bot.hostConfigure",
            json!({"enabled":true}),
        )
        .await;
        assert_eq!(enabled["enabled"], true);
        timeout(DEADLINE, async {
            loop {
                let depth = k.foreground_depth(&workspace, &bot_id, &logical).unwrap();
                if depth.terminal.is_some() && depth.queued + depth.executing == 0 {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
        })
        .await
        .unwrap();
        let preview = remote(
            &mut channel,
            &mut wire,
            RemoteRequest::ConversationHandoffPreview(target.clone()),
        )
        .await;
        let RemoteResponse::HandoffPreview(preview) = preview else {
            panic!("missing ready preview")
        };
        assert!(
            preview.settled && preview.target_admission.admitted,
            "{preview:?}"
        );
        let pack = serde_json::to_vec(preview.pack.as_ref().unwrap()).unwrap();
        assert_eq!(preview.byte_length, Some(pack.len() as u64));
        assert!(pack.len() <= 8192);
        let operation = HandoffCommit {
            target,
            source_revision: preview.source_revision,
            target_revision: preview.target_admission.revision.unwrap(),
            operation_id: "d3-handoff".into(),
        };
        let receipt = remote(
            &mut channel,
            &mut wire,
            RemoteRequest::ConversationHandoffCommit(operation.clone()),
        )
        .await;
        let RemoteResponse::HandoffCommit(receipt) = receipt else {
            panic!("commit rejected")
        };
        assert_eq!(receipt.locked_runtime.instance_id, "d3-codex");
        assert_eq!(
            receipt
                .locked_runtime
                .handoff_origin
                .as_ref()
                .unwrap()
                .source_conversation_id,
            source
        );
        let replay = remote(
            &mut channel,
            &mut wire,
            RemoteRequest::ConversationHandoffCommit(operation),
        )
        .await;
        assert!(matches!(replay,RemoteResponse::HandoffCommit(replayed) if replayed == receipt));
        // The logical conversation survives a handoff without changing address.
        let reopened = remote(
            &mut channel,
            &mut wire,
            RemoteRequest::SendMessage(SendMessage {
                client_mutation_id: Uuid::new_v4(),
                workspace_id: workspace.clone(),
                conversation_id: Some(source.into()),
                text: "continue on source".into(),
                engine: None,
            }),
        )
        .await;
        assert!(matches!(
            reopened,
            RemoteResponse::Dispatch(peer_client_core::DispatchReceipt::Acknowledged { .. })
        ));

        use peer_protocol::{LocalAccessLevel, runtime_harness::RuntimeBinding};
        use peer_runtime::{harness::CodexLease, manifest::RuntimeInstanceStore};

        // Park an actual admitted Codex app-server fixture in the same global
        // pool used by the daemon. The remote response must empty that slot.
        let binding = RuntimeBinding {
            kind: RuntimeKind::Codex,
            instance_id: Some("d3-codex".into()),
            ..Default::default()
        };
        let instance = RuntimeInstanceStore::new(home.path())
            .freeze(Some(&binding))
            .unwrap();
        let cwd = std::path::PathBuf::from(bot["path"].as_str().unwrap());
        let lease = CodexLease::acquire(
            home.path(),
            &cwd,
            &instance,
            &binding,
            LocalAccessLevel::RestrictedLocal,
        )
        .await
        .unwrap();
        lease.finish(true).await.unwrap();
        let released = remote(
            &mut channel,
            &mut wire,
            RemoteRequest::ReleaseRuntimePool {
                instance_id: Some("d3-codex".into()),
            },
        )
        .await;
        assert!(matches!(released,RemoteResponse::RuntimeReleased(receipt)
            if receipt.released_count == 1 && receipt.skipped_busy_count == 0));
    }

    let push = PushSubscription {
        platform: PushPlatform::Direct,
        device_push_token: "fixture-token".into(),
    };
    assert!(matches!(
        remote(
            &mut channel,
            &mut wire,
            RemoteRequest::RegisterPushSubscription(push)
        )
        .await,
        RemoteResponse::PushSubscriptionChanged { changed: true }
    ));
    assert!(
        matches!(remote(&mut admin, &mut admin_wire, RemoteRequest::ListPairedDevices).await,
        RemoteResponse::PairedDevices(devices) if devices.len() == 2)
    );

    let revoke = Instant::now();
    let (response, (disconnected, disconnect_elapsed)) = tokio::join!(
        remote(
            &mut admin,
            &mut admin_wire,
            RemoteRequest::RevokePairedDevice {
                device_id: PHONE.into()
            }
        ),
        async {
            let disconnected = timeout(REVOCATION_DEADLINE, wire.receive()).await;
            (disconnected, revoke.elapsed())
        },
    );
    assert!(matches!(response, RemoteResponse::DeviceRevocation(receipt) if receipt.revoked));
    assert!(disconnected.unwrap().is_err());
    assert!(
        disconnect_elapsed < REVOCATION_DEADLINE,
        "{disconnect_elapsed:?}"
    );
    let (reconnecting, hello) = ClientHandshake::reconnect(grant).unwrap();
    let mut reconnect = PhoneWire(tokio_tungstenite::connect_async(&uri).await.unwrap().0);
    reconnect.send(hello.to_frame().unwrap()).await.unwrap();
    let refused = timeout(DEADLINE, reconnect.receive())
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(
        reconnecting.receive(&refused),
        Err(Error::Revoked)
    ));
    let self_revoked = remote(
        &mut admin,
        &mut admin_wire,
        RemoteRequest::RevokePairedDevice {
            device_id: "d3-admin".into(),
        },
    )
    .await;
    assert!(matches!(self_revoked,RemoteResponse::DeviceRevocation(receipt) if receipt.revoked));
    assert!(
        timeout(DEADLINE, admin_wire.receive())
            .await
            .unwrap()
            .is_err()
    );
    println!("D3 Direct: paired {pairing:?}, revoke/disconnect {disconnect_elapsed:?}");
    shutdown.cancel();
    timeout(DEADLINE, daemon).await.unwrap().unwrap().unwrap();
}

#[tokio::test]
async fn tls_relay_transports_real_d3_without_exposing_business_frames() {
    let home = store::private_test_home();
    crate::project_host::seed_injected_model(home.path());
    let (_, host, _) = store::Store::open(home.path()).unwrap();
    let relay = relay::RelayFixture::start(home.path(), &host).await;
    let shutdown = CancellationToken::new();
    let (ready, waiting) = oneshot::channel();
    let daemon = tokio::spawn(serve_daemon(
        CoreServerConfig::new("d3-relay", home.path().to_owned()),
        DaemonOptions::default(),
        shutdown.clone(),
        Some(Box::new(move |descriptor| {
            let _ = ready.send(descriptor.clone());
        })),
    ));
    let descriptor = timeout(DEADLINE, waiting).await.unwrap().unwrap();
    let mut client = DaemonClient::connect_descriptor(&descriptor, "peer-cli", "d3-relay", vec![])
        .await
        .unwrap();
    let configured = local(
        &mut client,
        "remoteAccess.setConfig",
        json!({
            "expectedRevision":0,"enabled":true,"relayUrl":relay.url
        }),
    )
    .await;
    assert_eq!(configured["ok"], true);
    assert!(configured["directListener"].is_null());
    let bot = local(
        &mut client,
        "project.bot.create",
        json!({
            "kind":"managed","managedRoot":home.path().join("bots"),
            "name":"sealed-bot-display-marker","startFamiliarize":false,
        }),
    )
    .await;
    assert_eq!(bot["ok"], true, "{bot}");
    let workspace = bot["profile"]["workspaceId"].as_str().unwrap();

    let start = Instant::now();
    let offer = local(&mut client, "remoteAccess.createPairing", json!({})).await;
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64;
    let offer = PairingPayload::parse_uri(offer["uri"].as_str().unwrap(), now).unwrap();
    let mut bootstrap = relay
        .connect(&host, offer.relay_access().unwrap())
        .await
        .unwrap();
    let (handshake, hello) = ClientHandshake::pair(offer, PHONE.into(), now).unwrap();
    bootstrap.send(hello.frame).await.unwrap();
    let confirmation = handshake
        .receive(&bootstrap.receive().await.unwrap())
        .unwrap();
    let fingerprint = confirmation.fingerprint();
    let hardware = InMemoryHardwareKeyStore::new([9; 32], [10; 32]);
    let (awaiting, proof) = confirmation.prove(&hardware, Some(&fingerprint)).unwrap();
    bootstrap.send(proof).await.unwrap();
    let status = local(&mut client, "remoteAccess.status", json!({})).await;
    let confirmation = &status["pendingConfirmations"][0];
    let confirmed = local(
        &mut client,
        "remoteAccess.confirmPairing",
        json!({
            "confirmationId":confirmation["confirmationId"],"fingerprint":fingerprint,
        }),
    )
    .await;
    assert_eq!(confirmed["ok"], true);
    let (grant, _) = awaiting
        .finish(&bootstrap.receive().await.unwrap())
        .unwrap();
    let pairing = start.elapsed();
    assert!(pairing < Duration::from_secs(3));
    drop(bootstrap);

    let mut wire = timeout(DEADLINE, async {
        loop {
            if let Some(wire) = relay.connect(&host, grant.relay_access().unwrap()).await {
                break wire;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    let (handshake, hello) = ClientHandshake::reconnect(grant.clone()).unwrap();
    wire.send(hello.frame).await.unwrap();
    let confirmation = handshake.receive(&wire.receive().await.unwrap()).unwrap();
    let (awaiting, proof) = confirmation.prove(&hardware, None).unwrap();
    wire.send(proof).await.unwrap();
    let (_, mut channel) = awaiting.finish(&wire.receive().await.unwrap()).unwrap();
    let snapshot = remote(&mut channel, &mut wire, RemoteRequest::SyncSnapshot).await;
    assert!(
        matches!(snapshot, RemoteResponse::Snapshot(snapshot) if snapshot.entities.iter().any(|entity|
        matches!(entity, D3Entity::Bot(bot) if bot.name == "sealed-bot-display-marker")))
    );
    let message = "sealed-message-body-marker";
    let reply = remote(
        &mut channel,
        &mut wire,
        RemoteRequest::SendMessage(SendMessage {
            client_mutation_id: Uuid::new_v4(),
            workspace_id: workspace.into(),
            conversation_id: None,
            text: message.into(),
            engine: None,
        }),
    )
    .await;
    assert!(matches!(
        reply,
        RemoteResponse::Dispatch(peer_client_core::DispatchReceipt::Acknowledged { .. })
    ));
    let push_key = grant.push_key();
    let revoke_started = Instant::now();
    let revoked = remote(
        &mut channel,
        &mut wire,
        RemoteRequest::RevokePairedDevice {
            device_id: PHONE.into(),
        },
    )
    .await;
    assert!(matches!(revoked, RemoteResponse::DeviceRevocation(receipt)
        if receipt.revoked && receipt.device_id == PHONE));
    assert!(
        timeout_at(revoke_started + REVOCATION_DEADLINE, wire.receive())
            .await
            .expect("relayed device must disconnect within the revocation budget")
            .is_err()
    );
    assert!(
        relay
            .connect(&host, grant.relay_access().unwrap())
            .await
            .is_none()
    );
    relay.assert_ciphertext(&[
        message.as_bytes(),
        b"sealed-bot-display-marker",
        &push_key[..],
    ]);
    println!("D3 TLS relay: paired {pairing:?}");
    shutdown.cancel();
    timeout(DEADLINE, daemon).await.unwrap().unwrap().unwrap();
}

#[tokio::test]
async fn d3_live_approval_binds_revision_and_nonce_and_stop_cancels_the_running_turn() {
    use peer_client_core::{
        ApprovalDecision, RemoteErrorCode as Code, ResolveApproval, StopReceipt, StopTarget,
        decrypt_push_envelope, sign_approval_proof,
    };
    let home = store::private_test_home();
    let workspace_path = tempfile::tempdir().unwrap();
    let model = model::FixtureModel::start().await;
    let mut config = CoreServerConfig::new("d3-approval", home.path().to_owned());
    crate::project_host::wake_tests::catalog(home.path(), "test");
    config.model_loader = Some(model.loader.clone());
    let shutdown = CancellationToken::new();
    let (ready, waiting) = oneshot::channel();
    let daemon = tokio::spawn(serve_daemon(
        config,
        DaemonOptions::default(),
        shutdown.clone(),
        Some(Box::new(move |descriptor| {
            let _ = ready.send(descriptor.clone());
        })),
    ));
    let descriptor = timeout(DEADLINE, waiting).await.unwrap().unwrap();
    let mut client =
        DaemonClient::connect_descriptor(&descriptor, "peer-cli", "d3-approval", vec![])
            .await
            .unwrap();
    let configured = local(
        &mut client,
        "remoteAccess.setConfig",
        json!({
            "expectedRevision":0,"enabled":true,"directBindAddress":"127.0.0.1:0",
            "directEndpoints":["https://127.0.0.1/peer"],
        }),
    )
    .await;
    let uri = format!(
        "ws://{}/peer",
        configured["directListener"].as_str().unwrap()
    );
    let bot = local(
        &mut client,
        "project.bot.create",
        json!({
            "path":workspace_path.path(),"name":"D3 approval bot","startFamiliarize":false,
        }),
    )
    .await;
    assert_eq!(bot["ok"], true, "{bot}");
    let workspace = bot["profile"]["workspaceId"].as_str().unwrap();
    local(
        &mut client,
        "project.bot.hostConfigure",
        json!({"enabled":true,"heartbeatIntervalMs":60}),
    )
    .await;
    let policies = peer_store::PolicyStore::new(home.path());
    let now = peer_project_agent::now_iso();
    policies
        .initialize(peer_protocol::LocalAccessLevel::AskBeforeLocal, &now, None)
        .unwrap();
    policies.read_or_register(workspace, &now).unwrap();

    let (grant, mut channel, mut wire) = pair(&mut client, &uri, PHONE).await;
    let registered = remote(
        &mut channel,
        &mut wire,
        RemoteRequest::RegisterPushSubscription(PushSubscription {
            platform: PushPlatform::Direct,
            device_push_token: "fixture-approval-token".into(),
        }),
    )
    .await;
    assert!(matches!(
        registered,
        RemoteResponse::PushSubscriptionChanged { changed: true }
    ));
    // A desktop-originated run requests a real local write. Pairing alone
    // does not lift the remote input surface restrictions on tool admission.
    let sent = local(
        &mut client,
        "project.bot.submitInput",
        json!({
            "workspaceId":workspace,"inputId":"d3-local-write","surface":"desktop",
            "text":"Write a file through the permission gate.",
        }),
    )
    .await;
    assert_eq!(sent["ok"], true, "{sent}");
    let unexpected_snapshot = std::sync::Arc::new(std::sync::Mutex::new(String::new()));
    let record_unexpected = unexpected_snapshot.clone();
    let ticket = timeout(Duration::from_secs(8), async {
        loop {
            let reply = remote(&mut channel, &mut wire, RemoteRequest::SyncSnapshot).await;
            if let RemoteResponse::Snapshot(snapshot) = reply {
                if let Some(approval) = snapshot.entities.into_iter().find_map(|row| match row {
                    D3Entity::Approval(approval) if approval.workspace_id == workspace => {
                        Some(approval)
                    }
                    _ => None,
                }) {
                    return approval;
                }
            } else if let Ok(mut recorded) = record_unexpected.lock() {
                *recorded = serde_json::to_string(&reply).unwrap_or_default();
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .unwrap_or_else(|_| {
        let last = unexpected_snapshot
            .lock()
            .ok()
            .map(|recorded| recorded.clone())
            .filter(|recorded| !recorded.is_empty());
        panic!(
            "waiting for the real approval{}",
            last.map(|reply| format!("; last non-snapshot reply: {reply}"))
                .unwrap_or_default()
        )
    });
    let pushed = remote(
        &mut channel,
        &mut wire,
        RemoteRequest::PullPushEnvelopes { since_event_seq: 0 },
    )
    .await;
    let RemoteResponse::PushEnvelopes(envelopes) = pushed else {
        panic!("no push response")
    };
    let envelope = envelopes
        .iter()
        .find(|envelope| {
            matches!(decrypt_push_envelope(&grant.push_key(), &envelope.encrypted_envelope),
            Ok(peer_client_core::PushSummary::HighRiskApproval {ticket_id,..})
            if ticket_id == ticket.ticket.approval_ticket_id)
        })
        .expect("new approval must generate a device envelope");
    let ciphertext = &envelope.encrypted_envelope;
    assert!(ciphertext.len() < 2048);
    for marker in [
        b"d3-approved.txt".as_slice(),
        b"fixture-write-result",
        b"fixture-approval-token",
    ] {
        assert!(
            !ciphertext
                .windows(marker.len())
                .any(|window| window == marker)
        );
    }
    let mut request = ResolveApproval {
        approval_ticket_id: ticket.ticket.approval_ticket_id,
        approval_revision: ticket.approval_revision,
        param_hash: ticket.ticket.param_hash,
        decision: ApprovalDecision::AllowOnce,
        biometric_attestation: None,
    };
    let missing = remote(
        &mut channel,
        &mut wire,
        RemoteRequest::ResolveApproval(request.clone()),
    )
    .await;
    assert!(
        matches!(missing,RemoteResponse::Rejected(error) if error.code == Code::BiometricAttestationRequired)
    );
    let stale = remote(
        &mut channel,
        &mut wire,
        RemoteRequest::ResolveApproval(ResolveApproval {
            approval_revision: "0".repeat(64),
            ..request.clone()
        }),
    )
    .await;
    assert!(
        matches!(stale,RemoteResponse::Rejected(error) if error.code == Code::ApprovalStaleRevision)
    );
    assert!(!workspace_path.path().join("d3-approved.txt").exists());
    let hardware = InMemoryHardwareKeyStore::new([9; 32], [10; 32]);
    request.biometric_attestation = Some(
        sign_approval_proof(&grant, &request, &hardware)
            .await
            .unwrap(),
    );
    let accepted = remote(
        &mut channel,
        &mut wire,
        RemoteRequest::ResolveApproval(request.clone()),
    )
    .await;
    match accepted {
        RemoteResponse::Approval(peer_client_core::ApprovalReceipt::Resolved {
            resolved_by,
            ..
        }) => assert_eq!(resolved_by, PHONE),
        RemoteResponse::Rejected(error) => panic!("approved request rejected: {error:?}"),
        _ => panic!("no approval receipt"),
    }
    let replayed = remote(
        &mut channel,
        &mut wire,
        RemoteRequest::ResolveApproval(request),
    )
    .await;
    assert!(
        matches!(replayed,RemoteResponse::Rejected(error) if error.code == Code::BiometricAttestationReplayed)
    );
    timeout(DEADLINE, async {
        loop {
            if let Some((method, facts)) = client.next_notification(DEADLINE).await.unwrap()
                && method == "project.bot.activity"
                && facts["workspaceId"] == workspace
                && facts["activity"]["replyText"] == model::LIVE_DELTA
            {
                break;
            }
        }
    })
    .await
    .expect("model delta must reach the host before sending Stop");
    assert_eq!(
        std::fs::read_to_string(workspace_path.path().join("d3-approved.txt")).unwrap(),
        "fixture-write-result"
    );

    let snapshot = remote(&mut channel, &mut wire, RemoteRequest::SyncSnapshot).await;
    let RemoteResponse::Snapshot(snapshot) = snapshot else {
        panic!("no stop target snapshot")
    };
    let (run_id, attempt_id) = snapshot
        .entities
        .into_iter()
        .find_map(|entity| match entity {
            D3Entity::Conversation(row) if row.workspace_id == workspace => {
                row.active_run_id.zip(row.active_turn_id)
            }
            _ => None,
        })
        .expect("active Core turn identity");
    let start = Instant::now();
    let response = remote(
        &mut channel,
        &mut wire,
        RemoteRequest::Stop(StopTarget {
            request_id: Uuid::new_v4(),
            run_id,
            attempt_id,
        }),
    )
    .await;
    assert!(
        matches!(response, RemoteResponse::Stop(StopReceipt::Stopped { .. })),
        "Core did not confirm the direct turn was stopped: {}",
        serde_json::to_string(&response).unwrap()
    );
    let acknowledged_after = start.elapsed();
    timeout_at(
        start + Duration::from_millis(500),
        model.disconnected.notified(),
    )
    .await
    .unwrap_or_else(|_| {
        panic!("fixture HTTP stream did not close after Stop (Core ack in {acknowledged_after:?})")
    });
    let elapsed = start.elapsed();
    assert!(elapsed <= Duration::from_millis(500), "{elapsed:?}");
    println!(
        "D3 approval/Stop: {} encrypted push bytes, running turn stopped in {elapsed:?}",
        ciphertext.len()
    );
    shutdown.cancel();
    timeout(DEADLINE, daemon).await.unwrap().unwrap().unwrap();
}

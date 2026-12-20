#![forbid(unsafe_code)]

use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use futures_util::{SinkExt, StreamExt};
use peer_client_core::{
    ClientHandshake, DeviceGrant, InMemoryHardwareKeyStore, PAIRING_TTL_MS, PairingPayload,
};
use peer_core_rpc::{CoreServerConfig, DaemonClient, DaemonOptions, serve_daemon};
use peer_relay::{Admission, Envelope, Relay, RoutingToken};
use peer_runtime::CancellationToken;
use serde_json::{Value, json};
use std::{
    fs, io,
    path::Path,
    sync::Arc,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use tokio::{
    net::{TcpListener, TcpStream},
    task::{JoinHandle, JoinSet},
    time::{sleep, timeout},
};
use tokio_tungstenite::{
    Connector, MaybeTlsStream, WebSocketStream, connect_async_tls_with_config, tungstenite::Message,
};

const RPC_TIMEOUT: Duration = Duration::from_secs(5);
const PHONE: &str = "test-phone";
type Socket = WebSocketStream<MaybeTlsStream<TcpStream>>;

struct Daemon {
    client: DaemonClient,
    task: JoinHandle<io::Result<()>>,
}

impl Daemon {
    async fn start(home: &Path) -> Self {
        let config = CoreServerConfig::new("0.1.0-test", home.to_owned());
        let (ready, wait) = tokio::sync::oneshot::channel();
        let task = tokio::spawn(serve_daemon(
            config,
            DaemonOptions::default(),
            CancellationToken::new(),
            Some(Box::new(move |desc| {
                let _ = ready.send(desc.clone());
            })),
        ));
        let descriptor = timeout(RPC_TIMEOUT, wait).await.unwrap().unwrap();
        let client =
            DaemonClient::connect_descriptor(&descriptor, "peer-cli", "0.1.0-test", vec![])
                .await
                .unwrap();
        Self { client, task }
    }

    async fn call(&mut self, name: &str, params: Value) -> Value {
        self.client
            .request_with_timeout(name, params, RPC_TIMEOUT)
            .await
            .unwrap()
            .unwrap_or_else(|error| panic!("{name} failed with RPC code {}", error.code))
    }

    async fn denied(&mut self, name: &str, params: Value) -> Value {
        self.client
            .request_with_timeout(name, params, RPC_TIMEOUT)
            .await
            .unwrap()
            .expect_err("request unexpectedly succeeded")
            .data
            .unwrap()
    }

    async fn stop(self) {
        self.client.shutdown_daemon().await.unwrap();
        timeout(RPC_TIMEOUT, self.task)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
    }
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64
}

fn key_store() -> InMemoryHardwareKeyStore {
    InMemoryHardwareKeyStore::new([3; 32], [4; 32])
}

fn offer(result: &Value) -> PairingPayload {
    assert_eq!(result["ttlMs"], PAIRING_TTL_MS);
    assert!(
        result["uri"]
            .as_str()
            .is_some_and(|uri| uri.starts_with("peer://pair/"))
    );
    assert!(result["uri"] == result["qr"]);
    PairingPayload::parse_uri(result["uri"].as_str().unwrap(), now()).expect("signed invitation")
}

async fn message(socket: &mut Socket) -> Option<Vec<u8>> {
    loop {
        match timeout(RPC_TIMEOUT, socket.next())
            .await
            .expect("socket deadline")
        {
            Some(Ok(Message::Binary(frame))) => return Some(frame.to_vec()),
            Some(Ok(Message::Ping(_))) => socket.flush().await.unwrap(),
            Some(Ok(Message::Pong(_))) => {}
            _ => return None,
        }
    }
}

async fn send(socket: &mut Socket, frame: Vec<u8>) {
    socket.send(Message::Binary(frame.into())).await.unwrap();
}

async fn confirm(daemon: &mut Daemon, fingerprint: &str, pairing_id: &str) {
    let status = daemon.call("remoteAccess.status", json!({})).await;
    let pending = &status["pendingConfirmations"][0];
    assert_eq!(pending["pairingId"], pairing_id);
    assert_eq!(pending["fingerprint"], fingerprint);
    assert_eq!(fingerprint.len(), 6);
    assert!(fingerprint.bytes().all(|byte| byte.is_ascii_digit()));
    let wrong = if fingerprint == "000000" {
        "111111"
    } else {
        "000000"
    };
    let rejected = daemon
        .denied(
            "remoteAccess.confirmPairing",
            json!({
                "confirmationId": pending["confirmationId"], "fingerprint": wrong,
            }),
        )
        .await;
    assert_eq!(rejected["code"], "REMOTE_PAIRING_REJECTED");
    let receipt = daemon
        .call(
            "remoteAccess.confirmPairing",
            json!({
                "confirmationId": pending["confirmationId"], "fingerprint": fingerprint,
            }),
        )
        .await;
    assert_eq!(receipt["ok"], true);
}

#[tokio::test]
async fn disabled_daemon_stays_local_and_direct_noise_pairing_respects_cas_and_ttl() {
    let home = tempfile::tempdir().unwrap();
    let mut daemon = Daemon::start(home.path()).await;
    let baseline = daemon.call("remoteAccess.status", json!({})).await;
    let host_id = baseline["hostId"].clone();
    assert_eq!(baseline["enabled"], false);
    assert_eq!(baseline["lanDiscoveryEnabled"], false);
    assert_eq!(baseline["lanAdvertising"], false);
    assert!(baseline["lanListener"].is_null() && baseline["directListener"].is_null());
    assert_eq!(baseline["candidateEndpoints"], json!([]));
    assert_eq!(baseline["deviceCount"], 0);
    assert_eq!(baseline["revision"], 0);
    assert_eq!(
        daemon.denied("remoteAccess.createPairing", json!({})).await["code"],
        "REMOTE_ACCESS_DISABLED"
    );
    let disabled = daemon
        .call(
            "remoteAccess.setConfig",
            json!({
                "expectedRevision": 0, "directEndpoints": ["https://127.0.0.1/peer"],
                "directBindAddress": "127.0.0.1:0",
            }),
        )
        .await;
    assert!(disabled["directListener"].is_null());
    assert_eq!(disabled["candidateEndpoints"], json!([]));
    assert_eq!(
        daemon
            .denied(
                "remoteAccess.setConfig",
                json!({
                    "expectedRevision": 0, "enabled": true,
                })
            )
            .await["code"],
        "REMOTE_ACCESS_CONFLICT"
    );
    let enabled = daemon
        .call(
            "remoteAccess.setConfig",
            json!({
                "expectedRevision": 1, "enabled": true,
            }),
        )
        .await;
    let addr = enabled["directListener"].as_str().unwrap();
    let url = format!("ws://{addr}/peer");
    let started = Instant::now();
    let receipt = daemon.call("remoteAccess.createPairing", json!({})).await;
    let offer = offer(&receipt);
    assert_eq!(offer.expires_at_ms - offer.issued_at_ms, PAIRING_TTL_MS);
    let mut decoded: Value = serde_json::from_slice(
        &URL_SAFE_NO_PAD
            .decode(
                receipt["uri"]
                    .as_str()
                    .unwrap()
                    .strip_prefix("peer://pair/")
                    .unwrap(),
            )
            .unwrap(),
    )
    .unwrap();
    let spoof_key = peer_client_core::HostIdentity::from_keys([93; 32], [97; 32]);
    decoded["hostEd25519PubKey"] = URL_SAFE_NO_PAD
        .encode(spoof_key.ed25519_public_key())
        .into();
    let tampered = format!(
        "peer://pair/{}",
        URL_SAFE_NO_PAD.encode(serde_json::to_vec(&decoded).unwrap())
    );
    assert!(matches!(
        PairingPayload::parse_uri(&tampered, now()),
        Err(peer_client_core::Error::Authentication)
    ));

    let (phone, hello) = ClientHandshake::pair(offer.clone(), PHONE.into(), now()).unwrap();
    let (mut socket, _) = tokio_tungstenite::connect_async(&url).await.unwrap();
    send(&mut socket, hello.to_frame().unwrap()).await;
    let pending = phone.receive(&message(&mut socket).await.unwrap()).unwrap();
    let fingerprint = pending.fingerprint();
    let (awaiting, proof) = pending
        .prove_with_name(
            &key_store(),
            Some(&fingerprint),
            Some("Phone Fixture".into()),
        )
        .unwrap();
    send(&mut socket, proof).await;
    assert_eq!(
        daemon.call("remoteAccess.listDevices", json!({})).await["devices"],
        json!([])
    );
    confirm(
        &mut daemon,
        &fingerprint,
        receipt["pairingId"].as_str().unwrap(),
    )
    .await;
    let (grant, _) = awaiting
        .finish(&message(&mut socket).await.unwrap())
        .unwrap();
    let paired = started.elapsed();
    assert!(paired < Duration::from_secs(3));
    let devices = daemon.call("remoteAccess.listDevices", json!({})).await;
    assert_eq!(devices["devices"][0]["deviceId"], PHONE);
    assert_eq!(devices["devices"][0]["deviceName"], "Phone Fixture");
    assert_eq!(devices["devices"][0]["channel"], "direct");
    assert_eq!(grant.device_name(), "Phone Fixture");

    let (_, replay) = ClientHandshake::pair(offer, "second-phone".into(), now()).unwrap();
    let (mut replay_socket, _) = tokio_tungstenite::connect_async(&url).await.unwrap();
    send(&mut replay_socket, replay.to_frame().unwrap()).await;
    assert!(message(&mut replay_socket).await.is_none());

    let expired_receipt = daemon.call("remoteAccess.createPairing", json!({})).await;
    let expiring =
        PairingPayload::parse_uri(expired_receipt["uri"].as_str().unwrap(), now()).unwrap();
    let (_, before_expiry) =
        ClientHandshake::pair(expiring.clone(), "expired-phone".into(), now()).unwrap();
    assert!(matches!(
        PairingPayload::parse_uri(
            expired_receipt["uri"].as_str().unwrap(),
            expiring.expires_at_ms,
        ),
        Err(peer_client_core::Error::Expired)
    ));
    tokio::time::pause();
    tokio::time::advance(Duration::from_millis(PAIRING_TTL_MS + 1)).await;
    tokio::time::resume();
    let (mut expired_socket, _) = tokio_tungstenite::connect_async(&url).await.unwrap();
    send(&mut expired_socket, before_expiry.to_frame().unwrap()).await;
    assert!(message(&mut expired_socket).await.is_none());

    let disabled = daemon
        .call(
            "remoteAccess.setConfig",
            json!({"expectedRevision": 2, "enabled": false}),
        )
        .await;
    assert!(disabled["directListener"].is_null());
    assert!(TcpStream::connect(addr).await.is_err());
    assert!(message(&mut socket).await.is_none());
    assert_eq!(disabled["deviceCount"], 1);
    daemon.stop().await;

    #[cfg(unix)]
    for file in ["remote-access.json", "remote-access.identity"] {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            fs::metadata(home.path().join(file))
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o600
        );
    }
    let mut daemon = Daemon::start(home.path()).await;
    let status = daemon.call("remoteAccess.status", json!({})).await;
    assert_eq!(status["hostId"], host_id);
    assert_eq!(status["enabled"], false);
    assert_eq!(status["deviceCount"], 1);
    let devices = daemon.call("remoteAccess.listDevices", json!({})).await;
    assert_eq!(devices["devices"][0]["deviceName"], "Phone Fixture");
    daemon.stop().await;
    println!(
        "Direct Noise pairing {paired:?}; six digits agree; replay, expiry and tampering rejected"
    );
}

struct RelayFixture {
    url: String,
    ca: Vec<u8>,
    tls: Arc<rustls::ClientConfig>,
    relay: Arc<Relay>,
    token: RoutingToken,
    tasks: [JoinHandle<()>; 2],
}

impl RelayFixture {
    async fn start() -> Self {
        let relay = Arc::new(Relay::default());
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let backend = listener.local_addr().unwrap();
        let server = {
            let relay = relay.clone();
            tokio::spawn(async move {
                let _ = relay.serve(listener).await;
            })
        };
        let front = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = front.local_addr().unwrap();
        let cert = rcgen::generate_simple_self_signed(vec!["localhost".to_owned()]).unwrap();
        let der = cert.cert.der().clone();
        let mut roots = rustls::RootCertStore::empty();
        roots.add(der.clone()).unwrap();
        let tls = rustls::ClientConfig::builder_with_provider(Arc::new(
            rustls::crypto::ring::default_provider(),
        ))
        .with_protocol_versions(&[&rustls::version::TLS13])
        .unwrap()
        .with_root_certificates(roots)
        .with_no_client_auth();
        let ca = der.to_vec();
        let server_tls = rustls::ServerConfig::builder_with_provider(Arc::new(
            rustls::crypto::ring::default_provider(),
        ))
        .with_protocol_versions(&[&rustls::version::TLS13])
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(
            vec![der],
            rustls::pki_types::PrivatePkcs8KeyDer::from(cert.signing_key.serialize_der()).into(),
        )
        .unwrap();
        let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(server_tls));
        let proxy = tokio::spawn(async move {
            let mut connections = JoinSet::new();
            loop {
                tokio::select! {
                    accepted = front.accept() => {
                        let Ok((stream, _)) = accepted else { break };
                        let acceptor = acceptor.clone();
                        connections.spawn(async move {
                            if let Ok(mut stream) = acceptor.accept(stream).await
                                && let Ok(mut relay) = TcpStream::connect(backend).await
                            {
                                let _ = tokio::io::copy_bidirectional(&mut stream, &mut relay).await;
                            }
                        });
                    }
                    _ = connections.join_next(), if !connections.is_empty() => {}
                }
            }
        });
        Self {
            url: format!("wss://localhost:{}/relay", addr.port()),
            ca,
            tls: Arc::new(tls),
            relay,
            token: RoutingToken::from_bytes([11; 32]),
            tasks: [server, proxy],
        }
    }

    fn provision(&self, home: &Path, host: &str) {
        use std::io::Write;
        self.relay
            .provision_host(host.into(), self.token.clone())
            .unwrap();
        let key: String = self
            .token
            .as_bytes()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        let mut file = tempfile::NamedTempFile::new_in(home).unwrap();
        writeln!(file, "{}\n{}", self.url, key).unwrap();
        file.persist(home.join("remote-access-relay.key")).unwrap();
        fs::write(home.join("remote-access-relay-ca.der"), &self.ca).unwrap();
    }

    async fn dial(&self, route: &Route) -> Option<Socket> {
        let (mut socket, _) = connect_async_tls_with_config(
            &self.url,
            None,
            true,
            Some(Connector::Rustls(self.tls.clone())),
        )
        .await
        .unwrap();
        send(
            &mut socket,
            Admission::Device {
                host_id: &route.host,
                device_id: &route.id,
                token: &route.token,
            }
            .encode()
            .unwrap(),
        )
        .await;
        (message(&mut socket).await.as_deref() == Some(&[1])).then_some(socket)
    }

    async fn wait_for_device_route(&self, route: &Route) -> Socket {
        timeout(RPC_TIMEOUT, async {
            loop {
                if let Some(socket) = self.dial(route).await {
                    return socket;
                }
                sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("device route unavailable")
    }
}

impl Drop for RelayFixture {
    fn drop(&mut self) {
        for task in &self.tasks {
            task.abort();
        }
    }
}

struct Route {
    host: String,
    id: String,
    token: RoutingToken,
}

impl Route {
    fn new(host: &str, access: peer_client_core::RelayAccess) -> Self {
        Self {
            host: host.into(),
            id: access.route_id().into(),
            token: RoutingToken::from_bytes(*access.export_token()),
        }
    }

    async fn send(&self, socket: &mut Socket, ciphertext: Vec<u8>) {
        send(
            socket,
            Envelope {
                target_host_id: self.host.clone(),
                device_id: self.id.clone(),
                routing_token: self.token.clone(),
                ciphertext,
            }
            .encode()
            .unwrap(),
        )
        .await;
    }

    async fn receive(&self, socket: &mut Socket) -> Vec<u8> {
        Envelope::decode(&message(socket).await.expect("relay frame"))
            .unwrap()
            .ciphertext
    }
}

async fn reconnect(fixture: &RelayFixture, route: &Route, grant: DeviceGrant) -> Socket {
    let mut socket = fixture.wait_for_device_route(route).await;
    let (mobile, hello) = ClientHandshake::reconnect(grant).unwrap();
    route.send(&mut socket, hello.frame).await;
    let pending = mobile.receive(&route.receive(&mut socket).await).unwrap();
    let (awaiting, proof) = pending.prove(&key_store(), None).unwrap();
    route.send(&mut socket, proof).await;
    awaiting.finish(&route.receive(&mut socket).await).unwrap();
    socket
}

#[tokio::test]
async fn relay_noise_pairing_persists_and_revocation_disconnects_the_real_route() {
    let home = tempfile::tempdir().unwrap();
    let mut daemon = Daemon::start(home.path()).await;
    let status = daemon.call("remoteAccess.status", json!({})).await;
    let host = status["hostId"].as_str().unwrap().to_owned();
    daemon.stop().await;
    let relay = RelayFixture::start().await;
    relay.provision(home.path(), &host);
    let mut daemon = Daemon::start(home.path()).await;
    let enabled = daemon
        .call(
            "remoteAccess.setConfig",
            json!({
                "expectedRevision": 0, "enabled": true, "relayUrl": relay.url,
            }),
        )
        .await;
    assert_eq!(enabled["candidateEndpoints"][0]["kind"], "relay");
    assert!(enabled["lanListener"].is_null() && enabled["directListener"].is_null());

    let started = Instant::now();
    let receipt = daemon.call("remoteAccess.createPairing", json!({})).await;
    let offer = offer(&receipt);
    let bootstrap = Route::new(&host, offer.relay_access().unwrap());
    let mut socket = relay.dial(&bootstrap).await.expect("bootstrap route");
    let (mobile, hello) = ClientHandshake::pair(offer, PHONE.into(), now()).unwrap();
    bootstrap.send(&mut socket, hello.frame).await;
    let pending = mobile
        .receive(&bootstrap.receive(&mut socket).await)
        .unwrap();
    let fingerprint = pending.fingerprint();
    let (awaiting, proof) = pending.prove(&key_store(), Some(&fingerprint)).unwrap();
    bootstrap.send(&mut socket, proof).await;
    confirm(
        &mut daemon,
        &fingerprint,
        receipt["pairingId"].as_str().unwrap(),
    )
    .await;
    let (grant, _) = awaiting
        .finish(&bootstrap.receive(&mut socket).await)
        .unwrap();
    let pairing = started.elapsed();
    assert!(pairing < Duration::from_secs(3));
    socket.close(None).await.unwrap();
    let route = Route::new(&host, grant.relay_access().unwrap());
    daemon.stop().await;

    let mut daemon = Daemon::start(home.path()).await;
    let mut socket = reconnect(&relay, &route, grant).await;
    let devices = daemon.call("remoteAccess.listDevices", json!({})).await;
    assert_eq!(devices["devices"][0]["deviceId"], PHONE);
    assert_eq!(devices["devices"][0]["channel"], "relay");
    let status = daemon.call("remoteAccess.status", json!({})).await;
    assert_eq!(status["activeConnections"][0]["channel"], "relay");

    let revoke_started = Instant::now();
    let revoke = daemon
        .call("remoteAccess.revokeDevice", json!({"deviceId": PHONE}))
        .await;
    assert_eq!(revoke["revoked"], true);
    assert_eq!(revoke["relayCleanupPending"], false);
    assert!(message(&mut socket).await.is_none());
    let elapsed = revoke_started.elapsed();
    assert!(
        elapsed < Duration::from_millis(1000),
        "revocation took {elapsed:?}"
    );
    assert!(
        relay.dial(&route).await.is_none(),
        "revoked route accepted token"
    );
    assert!(
        relay.dial(&bootstrap).await.is_none(),
        "bootstrap route survived pairing"
    );
    assert_eq!(
        daemon.call("remoteAccess.listDevices", json!({})).await["devices"],
        json!([])
    );

    let secret = fs::read(home.path().join("remote-access.identity")).unwrap();
    let ordinary_receipts = [enabled, devices, status, revoke];
    for receipt in ordinary_receipts {
        let serialized = receipt.to_string();
        for value in [
            "oneTimePairingSecret",
            "reconnectKey",
            "routingToken",
            "pushKey",
            "peer://pair/",
        ] {
            assert!(
                !serialized.contains(value),
                "secret field or URI in ordinary receipt"
            );
        }
        assert!(!serialized.contains(&URL_SAFE_NO_PAD.encode(&secret[..32])));
        assert!(!serialized.contains(&URL_SAFE_NO_PAD.encode(route.token.as_bytes())));
    }
    println!(
        "TLS relay Noise pairing {pairing:?}; durable reconnect; route revoked in {elapsed:?}"
    );
    daemon.stop().await;
}

#[tokio::test]
async fn lan_listener_opens_only_after_explicit_discovery_and_closes_on_disable() {
    let home = tempfile::tempdir().unwrap();
    let mut daemon = Daemon::start(home.path()).await;
    let off = daemon
        .call(
            "remoteAccess.setConfig",
            json!({
                "expectedRevision": 0, "lanDiscoveryEnabled": true,
            }),
        )
        .await;
    assert_eq!(off["lanAdvertising"], false);
    assert!(off["lanListener"].is_null());

    let enabled = daemon
        .call(
            "remoteAccess.setConfig",
            json!({
                "expectedRevision": 1, "enabled": true,
            }),
        )
        .await;
    assert_eq!(enabled["lanAdvertising"], true);
    assert_eq!(
        enabled["candidateEndpoints"],
        json!([
            {"kind": "lanMdns", "service": "_peer-daemon._tcp.local."}
        ])
    );
    let port = enabled["lanListener"]
        .as_str()
        .unwrap()
        .parse::<std::net::SocketAddr>()
        .unwrap()
        .port();
    let url = format!("ws://127.0.0.1:{port}/peer");
    let receipt = daemon.call("remoteAccess.createPairing", json!({})).await;
    let offer = offer(&receipt);
    let (mobile, hello) = ClientHandshake::pair(offer, PHONE.into(), now()).unwrap();
    let (mut socket, _) = tokio_tungstenite::connect_async(&url).await.unwrap();
    send(&mut socket, hello.to_frame().unwrap()).await;
    let mobile = mobile
        .receive(&message(&mut socket).await.unwrap())
        .unwrap();
    let fingerprint = mobile.fingerprint();
    let (awaiting, proof) = mobile.prove(&key_store(), Some(&fingerprint)).unwrap();
    send(&mut socket, proof).await;
    confirm(
        &mut daemon,
        &fingerprint,
        receipt["pairingId"].as_str().unwrap(),
    )
    .await;
    awaiting
        .finish(&message(&mut socket).await.unwrap())
        .unwrap();

    let off = daemon
        .call(
            "remoteAccess.setConfig",
            json!({"expectedRevision": 2, "enabled": false}),
        )
        .await;
    assert_eq!(off["lanAdvertising"], false);
    assert!(off["lanListener"].is_null());
    assert!(message(&mut socket).await.is_none());
    assert!(TcpStream::connect(("127.0.0.1", port)).await.is_err());
    daemon.stop().await;
}

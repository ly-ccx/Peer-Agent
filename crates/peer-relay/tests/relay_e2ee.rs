#![forbid(unsafe_code)]

use futures_util::{SinkExt, StreamExt};
use peer_client_core::{
    ClientHandshake, DeviceRevocationAdapter, HostEndpoint, HostIdentity, HostPairingRegistry,
    InMemoryHardwareKeyStore, TransportFuture,
};
use peer_relay::{Admission, Envelope, MAX_CIPHERTEXT_BYTES, MAX_FRAME_BYTES, Relay, RoutingToken};
use std::{
    net::SocketAddr,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use tempfile::TempDir;
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    time::timeout,
};
use tokio_tungstenite::{WebSocketStream, client_async, tungstenite::Message};

type Socket = WebSocketStream<TcpStream>;
const HOST: &str = "workstation";
const DEVICE: &str = "mobile";
const NOW: u64 = 10_000;

async fn socket(addr: SocketAddr, admission: Admission<'_>) -> Socket {
    let stream = TcpStream::connect(addr).await.unwrap();
    let (mut socket, _) = client_async(format!("ws://{addr}/relay"), stream)
        .await
        .unwrap();
    socket
        .send(Message::Binary(admission.encode().unwrap().into()))
        .await
        .unwrap();
    socket
}

async fn receive(socket: &mut Socket) -> Option<Vec<u8>> {
    let result = timeout(Duration::from_secs(2), socket.next())
        .await
        .unwrap();
    match result {
        Some(Ok(Message::Binary(frame))) => Some(frame.to_vec()),
        Some(Ok(Message::Close(_))) | Some(Err(_)) | None => None,
        _ => panic!("unexpected relay response"),
    }
}

async fn control(addr: SocketAddr, admission: Admission<'_>) -> bool {
    receive(&mut socket(addr, admission).await).await.as_deref() == Some(&[1])
}

async fn forward(
    sender: &mut Socket,
    receiver: &mut Socket,
    route: &str,
    token: &RoutingToken,
    ciphertext: Vec<u8>,
) -> Vec<u8> {
    let packet = Envelope {
        target_host_id: HOST.into(),
        device_id: route.into(),
        routing_token: token.clone(),
        ciphertext,
    }
    .encode()
    .unwrap();
    sender
        .send(Message::Binary(packet.clone().into()))
        .await
        .unwrap();
    let captured = receive(receiver).await.unwrap();
    assert_eq!(
        captured, packet,
        "relay must forward the authenticated outer envelope byte-for-byte"
    );
    Envelope::decode(&captured).unwrap().ciphertext
}

async fn proxy(listener: TcpListener, relay_addr: SocketAddr, capture: Arc<Mutex<Vec<u8>>>) {
    loop {
        let (client, _) = listener.accept().await.unwrap();
        let upstream = TcpStream::connect(relay_addr).await.unwrap();
        let capture = capture.clone();
        tokio::spawn(async move {
            let (client_read, client_write) = client.into_split();
            let (upstream_read, upstream_write) = upstream.into_split();
            tokio::join!(
                capture_copy(client_read, upstream_write, &capture),
                capture_copy(upstream_read, client_write, &capture)
            );
        });
    }
}

async fn capture_copy(
    mut read: impl AsyncRead + Unpin,
    mut write: impl AsyncWrite + Unpin,
    capture: &Mutex<Vec<u8>>,
) {
    let mut scratch = [0; MAX_FRAME_BYTES];
    while let Ok(count @ 1..) = read.read(&mut scratch).await {
        capture.lock().unwrap().extend_from_slice(&scratch[..count]);
        if write.write_all(&scratch[..count]).await.is_err() {
            break;
        }
    }
    let _ = write.shutdown().await;
}

struct Revoker {
    addr: SocketAddr,
    host_key: RoutingToken,
    generation: u64,
}

impl DeviceRevocationAdapter for Revoker {
    fn retire<'a>(&'a self, host: &'a str, device: &'a str) -> TransportFuture<'a, ()> {
        Box::pin(async move {
            if control(
                self.addr,
                Admission::Revoke {
                    host_id: host,
                    device_id: device,
                    host_key: &self.host_key,
                    generation: self.generation,
                },
            )
            .await
            {
                Ok(())
            } else {
                Err(peer_client_core::Error::Offline)
            }
        })
    }
}

struct RouteSockets {
    host: Socket,
    device: Socket,
}

async fn route(
    addr: SocketAddr,
    route_id: &str,
    host_key: &RoutingToken,
    routing_token: &RoutingToken,
    generation: u64,
) -> RouteSockets {
    assert!(
        control(
            addr,
            Admission::Authorize {
                host_id: HOST,
                device_id: route_id,
                host_key,
                routing_token,
                generation,
            }
        )
        .await
    );
    let mut host = socket(
        addr,
        Admission::Host {
            host_id: HOST,
            device_id: route_id,
            host_key,
        },
    )
    .await;
    let mut device = socket(
        addr,
        Admission::Device {
            host_id: HOST,
            device_id: route_id,
            token: routing_token,
        },
    )
    .await;
    assert_eq!(receive(&mut host).await, Some(vec![1]));
    assert_eq!(receive(&mut device).await, Some(vec![1]));
    RouteSockets { host, device }
}

#[tokio::test]
async fn noise_pairing_and_bidirectional_payload_stay_encrypted_through_a_real_relay() {
    let relay = Arc::new(Relay::default());
    let host_key = RoutingToken::from_bytes([11; 32]);
    relay.provision_host(HOST.into(), host_key.clone()).unwrap();
    let relay_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let relay_addr = relay_listener.local_addr().unwrap();
    let server = tokio::spawn(relay.serve(relay_listener));
    let proxy_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = proxy_listener.local_addr().unwrap();
    let capture = Arc::new(Mutex::new(Vec::new()));
    let proxy = tokio::spawn(proxy(proxy_listener, relay_addr, capture.clone()));

    let data = TempDir::new().unwrap();
    let registry = HostPairingRegistry::open(
        data.path().join("grants.sqlite"),
        HOST.into(),
        HostIdentity::from_keys([1; 32], [2; 32]),
    )
    .unwrap();
    let offer = registry
        .issue_offer(
            "Station".into(),
            vec![HostEndpoint::Relay {
                uri: "wss://relay.example/relay".into(),
            }],
            NOW,
        )
        .unwrap();
    let uri = offer.to_uri().unwrap();
    let qr = peer_client_core::PairingPayload::parse_uri(&uri, NOW).unwrap();
    let bootstrap = qr.relay_access().unwrap();
    let pairing_route = bootstrap.route_id();
    let bootstrap_token = RoutingToken::from_bytes(*bootstrap.export_token());
    let mut sockets = route(addr, pairing_route, &host_key, &bootstrap_token, 1).await;
    let started = Instant::now();
    let (client, hello) = ClientHandshake::pair(qr, DEVICE.into(), NOW).unwrap();
    let frame = forward(
        &mut sockets.device,
        &mut sockets.host,
        pairing_route,
        &bootstrap_token,
        hello.frame,
    )
    .await;
    let (host, response) = registry
        .receive_on_relay(pairing_route, frame, NOW)
        .unwrap();
    let response = forward(
        &mut sockets.host,
        &mut sockets.device,
        pairing_route,
        &bootstrap_token,
        response,
    )
    .await;
    let confirm = client.receive(&response).unwrap();
    let fingerprint = confirm.fingerprint();
    assert_eq!(fingerprint, host.fingerprint());
    let hardware = InMemoryHardwareKeyStore::new([3; 32], [4; 32]);
    let (awaiting, proof) = confirm.prove(&hardware, Some(&fingerprint)).unwrap();
    let proof = forward(
        &mut sockets.device,
        &mut sockets.host,
        pairing_route,
        &bootstrap_token,
        proof,
    )
    .await;
    let (mut host, receipt) = host.finish(&proof, Some(&fingerprint), NOW).unwrap();
    let receipt = forward(
        &mut sockets.host,
        &mut sockets.device,
        pairing_route,
        &bootstrap_token,
        receipt,
    )
    .await;
    let (grant, mut device) = awaiting.finish(&receipt).unwrap();
    let pairing_time = started.elapsed();
    assert!(pairing_time < Duration::from_secs(3));

    let command = b"private-command-canary-4e3a1d";
    let output_canary = b"private-output-canary-7d9b89";
    let plaintext = device.seal(command).unwrap();
    let frame = forward(
        &mut sockets.device,
        &mut sockets.host,
        pairing_route,
        &bootstrap_token,
        plaintext,
    )
    .await;
    assert_eq!(host.open(&frame).unwrap(), command);
    let frame = forward(
        &mut sockets.host,
        &mut sockets.device,
        pairing_route,
        &bootstrap_token,
        host.seal(output_canary).unwrap(),
    )
    .await;
    assert_eq!(device.open(&frame).unwrap(), output_canary);

    // Rotate the bootstrap route into the device-scoped route for reconnect.
    assert!(
        control(
            addr,
            Admission::Revoke {
                host_id: HOST,
                device_id: pairing_route,
                host_key: &host_key,
                generation: 1,
            }
        )
        .await
    );
    assert!(receive(&mut sockets.host).await.is_none());
    assert!(receive(&mut sockets.device).await.is_none());
    let device_access = grant.relay_access().unwrap();
    let token = RoutingToken::from_bytes(*device_access.export_token());
    let mut sockets = route(addr, DEVICE, &host_key, &token, 2).await;
    let (mobile, hello) = ClientHandshake::reconnect(grant.clone()).unwrap();
    let hello = forward(
        &mut sockets.device,
        &mut sockets.host,
        DEVICE,
        &token,
        hello.frame,
    )
    .await;
    let (pending, response) = registry.receive_on_relay(DEVICE, hello, NOW).unwrap();
    let response = forward(
        &mut sockets.host,
        &mut sockets.device,
        DEVICE,
        &token,
        response,
    )
    .await;
    let (waiting, proof) = mobile
        .receive(&response)
        .unwrap()
        .prove(&hardware, None)
        .unwrap();
    let proof = forward(
        &mut sockets.device,
        &mut sockets.host,
        DEVICE,
        &token,
        proof,
    )
    .await;
    let (host, receipt) = pending.finish(&proof, None, NOW).unwrap();
    let receipt = forward(
        &mut sockets.host,
        &mut sockets.device,
        DEVICE,
        &token,
        receipt,
    )
    .await;
    waiting.finish(&receipt).unwrap();

    let mut revoked = host.revocation();
    let revoker = Revoker {
        addr,
        host_key: host_key.clone(),
        generation: 2,
    };
    let started = Instant::now();
    registry
        .revoke_device_and_routes(DEVICE, &revoker)
        .await
        .unwrap();
    revoked.changed().await.unwrap();
    assert!(receive(&mut sockets.host).await.is_none());
    assert!(receive(&mut sockets.device).await.is_none());
    let elapsed = started.elapsed();
    assert!(elapsed < Duration::from_secs(1), "revoke took {elapsed:?}");
    let (_, hello) = ClientHandshake::reconnect(grant).unwrap();
    assert!(matches!(
        registry.receive(hello, NOW),
        Err(peer_client_core::Error::Revoked)
    ));
    assert!(
        !control(
            addr,
            Admission::Device {
                host_id: HOST,
                device_id: DEVICE,
                token: &token
            }
        )
        .await
    );
    assert!(
        !control(
            addr,
            Admission::Authorize {
                host_id: HOST,
                device_id: DEVICE,
                host_key: &host_key,
                routing_token: &token,
                generation: 2,
            }
        )
        .await
    );
    let captured = capture.lock().unwrap();
    assert!(captured.windows(4).any(|bytes| bytes == b"HTTP"));
    assert!(
        !captured
            .windows(command.len())
            .any(|window| window == command)
    );
    assert!(
        !captured
            .windows(output_canary.len())
            .any(|window| window == output_canary)
    );
    assert!(
        !captured
            .windows(uri.len())
            .any(|window| window == uri.as_bytes())
    );
    println!(
        "Loopback pairing {pairing_time:?}, revoke {elapsed:?}, {} raw wire bytes audited, zero plaintext canaries",
        captured.len()
    );
    server.abort();
    proxy.abort();
}

#[tokio::test]
async fn relay_checks_roles_route_identity_frame_limits_and_revocation_generation() {
    let relay = Arc::new(Relay::default());
    let key = RoutingToken::from_bytes([7; 32]);
    let token = RoutingToken::from_bytes([8; 32]);
    relay.provision_host(HOST.into(), key.clone()).unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(relay.serve(listener));
    let mut sockets = route(addr, DEVICE, &key, &token, 1).await;
    assert!(
        !control(
            addr,
            Admission::Host {
                host_id: HOST,
                device_id: DEVICE,
                host_key: &token
            }
        )
        .await
    );
    assert!(
        !control(
            addr,
            Admission::Device {
                host_id: HOST,
                device_id: "wrong",
                token: &token
            }
        )
        .await
    );
    assert!(
        !control(
            addr,
            Admission::Revoke {
                host_id: HOST,
                device_id: DEVICE,
                host_key: &key,
                generation: 2
            }
        )
        .await
    );
    let heartbeat = b"keepalive".to_vec();
    sockets
        .device
        .send(Message::Ping(heartbeat.clone().into()))
        .await
        .unwrap();
    let pong = timeout(Duration::from_millis(500), sockets.device.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(pong, Message::Pong(heartbeat.into()));
    let allowed = vec![6; MAX_CIPHERTEXT_BYTES];
    assert_eq!(
        forward(
            &mut sockets.device,
            &mut sockets.host,
            DEVICE,
            &token,
            allowed
        )
        .await
        .len(),
        MAX_CIPHERTEXT_BYTES
    );
    sockets
        .device
        .send(Message::Binary(vec![0; MAX_FRAME_BYTES + 1].into()))
        .await
        .unwrap();
    assert!(receive(&mut sockets.device).await.is_none());
    assert!(receive(&mut sockets.host).await.is_none());
    assert!(
        control(
            addr,
            Admission::Revoke {
                host_id: HOST,
                device_id: DEVICE,
                host_key: &key,
                generation: 1
            }
        )
        .await
    );
    let new_token = RoutingToken::from_bytes([9; 32]);
    let mut replacement = route(addr, DEVICE, &key, &new_token, 2).await;
    assert!(
        !control(
            addr,
            Admission::Device {
                host_id: HOST,
                device_id: DEVICE,
                token: &token
            }
        )
        .await
    );
    let misrouted = Envelope {
        target_host_id: HOST.into(),
        device_id: "different".into(),
        routing_token: new_token,
        ciphertext: vec![9; 16],
    }
    .encode()
    .unwrap();
    replacement
        .device
        .send(Message::Binary(misrouted.into()))
        .await
        .unwrap();
    assert!(receive(&mut replacement.device).await.is_none());
    assert!(receive(&mut replacement.host).await.is_none());
    server.abort();
}

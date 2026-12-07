use super::*;
use peer_client_core::RelayAccess;
use peer_relay::{Admission, Envelope, Relay, RoutingToken};
use std::{fs, sync::Mutex};
use tokio::{net::TcpListener, task::JoinSet};
use tokio_tungstenite::{Connector, connect_async_tls_with_config};

type Capture = Arc<Mutex<Vec<Vec<u8>>>>;

pub(super) struct RelayFixture {
    pub url: String,
    tls: Arc<rustls::ClientConfig>,
    capture: Capture,
    tasks: [JoinHandle<()>; 2],
}

impl RelayFixture {
    pub(super) async fn start(home: &Path, host: &str) -> Self {
        let relay = Arc::new(Relay::default());
        let route_key = RoutingToken::from_bytes([29; 32]);
        relay
            .provision_host(host.into(), route_key.clone())
            .unwrap();
        let backend = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let backend_url = format!("ws://{}/relay", backend.local_addr().unwrap());
        let server = tokio::spawn(async move {
            relay.serve(backend).await.unwrap();
        });

        let frontend = TcpListener::bind("127.0.0.1:0").await.unwrap();
        // Use the listener's address for both TCP and certificate validation.
        // On Windows, a refused IPv6 localhost attempt can outlast relay admission.
        let address = frontend.local_addr().unwrap();
        let url = format!("wss://{address}/relay");
        let certificate =
            rcgen::generate_simple_self_signed(vec![address.ip().to_string()]).unwrap();
        let der = certificate.cert.der().clone();
        let key =
            rustls::pki_types::PrivatePkcs8KeyDer::from(certificate.signing_key.serialize_der());
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let mut roots = rustls::RootCertStore::empty();
        roots.add(der.clone()).unwrap();
        let tls = rustls::ClientConfig::builder_with_provider(provider.clone())
            .with_protocol_versions(&[&rustls::version::TLS13])
            .unwrap()
            .with_root_certificates(roots)
            .with_no_client_auth();
        let server_tls = rustls::ServerConfig::builder_with_provider(provider)
            .with_protocol_versions(&[&rustls::version::TLS13])
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(vec![der.clone()], key.into())
            .unwrap();
        store::private_write(
            &home.join("remote-access-relay.key"),
            format!("{url}\n{}\n", "1d".repeat(32)).as_bytes(),
        )
        .unwrap();
        fs::write(home.join("remote-access-relay-ca.der"), der.as_ref()).unwrap();

        let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(server_tls));
        let capture: Capture = Arc::default();
        let recorder = capture.clone();
        let proxy = tokio::spawn(async move {
            let mut connections = JoinSet::new();
            loop {
                tokio::select! {
                    socket = frontend.accept() => {
                        let Ok((socket, _)) = socket else { break };
                        let backend_url = backend_url.clone();
                        let recorder = recorder.clone();
                        let acceptor = acceptor.clone();
                        connections.spawn(async move {
                            socket.set_nodelay(true).unwrap();
                            let tls = acceptor.accept(socket).await.unwrap();
                            assert_eq!(tls.get_ref().1.protocol_version(), Some(rustls::ProtocolVersion::TLSv1_3));
                            let mut phone = tokio_tungstenite::accept_async(tls).await.unwrap();
                            let (mut relay, _) = tokio_tungstenite::connect_async_with_config(backend_url, None, true).await.unwrap();
                            loop {
                                tokio::select! {
                                    inbound = phone.next() => {
                                        let Some(Ok(inbound)) = inbound else { break };
                                        if let Message::Binary(bytes) = &inbound {
                                            recorder.lock().unwrap().push(bytes.to_vec());
                                        }
                                        if relay.send(inbound).await.is_err() { break; }
                                    }
                                    outbound = relay.next() => {
                                        let Some(Ok(outbound)) = outbound else { break };
                                        if let Message::Binary(bytes) = &outbound {
                                            recorder.lock().unwrap().push(bytes.to_vec());
                                        }
                                        if phone.send(outbound).await.is_err() { break; }
                                    }
                                }
                            }
                        });
                    }
                    _ = connections.join_next(), if !connections.is_empty() => {}
                }
            }
        });
        Self {
            url,
            tls: Arc::new(tls),
            capture,
            tasks: [server, proxy],
        }
    }

    pub(super) async fn connect(&self, host: &str, access: RelayAccess) -> Option<RelayedPhone> {
        let (socket, _) = connect_async_tls_with_config(
            &self.url,
            None,
            true,
            Some(Connector::Rustls(self.tls.clone())),
        )
        .await
        .unwrap();
        let mut wire = PhoneWire(socket);
        let id = access.route_id().to_owned();
        let token = RoutingToken::from_bytes(*access.export_token());
        wire.send(
            Admission::Device {
                host_id: host,
                device_id: &id,
                token: &token,
            }
            .encode()
            .unwrap(),
        )
        .await
        .unwrap();
        if wire.receive().await.ok().as_deref() != Some(&[1]) {
            return None;
        }
        Some(RelayedPhone {
            wire,
            host: host.into(),
            id,
            token,
        })
    }

    pub(super) fn assert_ciphertext(&self, markers: &[&[u8]]) {
        let recorded = self.capture.lock().unwrap();
        let frames: Vec<_> = recorded
            .iter()
            .filter_map(|raw| Envelope::decode(raw).ok())
            .collect();
        let bytes = frames
            .iter()
            .map(|frame| frame.ciphertext.len())
            .sum::<usize>();
        assert!(
            frames.len() > 10 && bytes > 1024,
            "no business ciphertext traversed the relay"
        );
        for marker in markers {
            assert!(frames.iter().all(|frame| {
                !frame
                    .ciphertext
                    .windows(marker.len())
                    .any(|window| window == *marker)
            }));
        }
        println!(
            "D3 TLS relay: {} Noise frames, {bytes} ciphertext bytes, zero plaintext markers",
            frames.len()
        );
    }
}

impl Drop for RelayFixture {
    fn drop(&mut self) {
        for task in &self.tasks {
            task.abort();
        }
    }
}

pub(super) struct RelayedPhone {
    wire: PhoneWire,
    host: String,
    id: String,
    token: RoutingToken,
}

impl FrameTransport for RelayedPhone {
    fn send(&mut self, ciphertext: Vec<u8>) -> TransportFuture<'_, ()> {
        let envelope = Envelope {
            target_host_id: self.host.clone(),
            device_id: self.id.clone(),
            routing_token: self.token.clone(),
            ciphertext,
        };
        Box::pin(async move {
            self.wire
                .send(envelope.encode().map_err(|_| Error::Invalid)?)
                .await
        })
    }

    fn receive(&mut self) -> TransportFuture<'_, Vec<u8>> {
        Box::pin(async {
            let envelope =
                Envelope::decode(&self.wire.receive().await?).map_err(|_| Error::Invalid)?;
            if envelope.target_host_id != self.host || envelope.device_id != self.id {
                return Err(Error::Authentication);
            }
            Ok(envelope.ciphertext)
        })
    }
}

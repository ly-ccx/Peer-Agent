use super::{Channel, RemoteAccess, store::private_read};
use futures_util::{SinkExt, StreamExt};
use mdns_sd::{ServiceDaemon, ServiceInfo};
use peer_client_core::{Error, FrameTransport, LAN_SERVICE, Result, TransportFuture};
use peer_relay::{Admission, Envelope, MAX_FRAME_BYTES, RoutingToken, STALE_GENERATION};
use rustls::{
    ClientConfig, RootCertStore, crypto::ring::default_provider, pki_types::CertificateDer,
};
use std::{net::SocketAddr, path::Path, sync::Arc, time::Duration};
use tokio::{
    io::{AsyncRead, AsyncWrite},
    net::{TcpListener, TcpStream},
    sync::Semaphore,
    task::{JoinHandle, JoinSet},
    time::timeout,
};
use tokio_tungstenite::{
    Connector, MaybeTlsStream, WebSocketStream, accept_hdr_async_with_config,
    connect_async_tls_with_config,
    tungstenite::{
        Message,
        handshake::server::{ErrorResponse, Request},
        http::StatusCode,
        protocol::WebSocketConfig,
    },
};
use url::Url;
use zeroize::Zeroizing;

pub(super) const LAN_PATH: &str = "/peer";
pub(super) const CONNECT_TIMEOUT: Duration = Duration::from_millis(750);
const UPGRADE_TIMEOUT: Duration = Duration::from_secs(3);

fn websocket_config() -> WebSocketConfig {
    WebSocketConfig::default()
        .read_buffer_size(MAX_FRAME_BYTES * 2)
        .write_buffer_size(0)
        .max_write_buffer_size(MAX_FRAME_BYTES * 2)
        .max_message_size(Some(MAX_FRAME_BYTES))
        .max_frame_size(Some(MAX_FRAME_BYTES))
}

#[allow(
    clippy::result_large_err,
    reason = "tungstenite upgrade callback contract"
)]
fn check_upgrade(
    request: &Request,
    response: tokio_tungstenite::tungstenite::handshake::server::Response,
    paths: &[String],
) -> std::result::Result<tokio_tungstenite::tungstenite::handshake::server::Response, ErrorResponse>
{
    if request.uri().query().is_none() && paths.iter().any(|path| path == request.uri().path()) {
        return Ok(response);
    }
    let mut response = ErrorResponse::new(None);
    *response.status_mut() = StatusCode::NOT_FOUND;
    Err(response)
}

pub(super) struct Listener {
    pub addr: SocketAddr,
    task: JoinHandle<()>,
}

impl Listener {
    pub async fn start(
        service: &Arc<RemoteAccess>,
        addr: SocketAddr,
        channel: Channel,
        paths: Vec<String>,
    ) -> std::io::Result<Self> {
        let generation = service
            .session_generation()
            .map_err(|_| std::io::Error::other("remote access generation unavailable"))?;
        let listener = TcpListener::bind(addr).await?;
        let addr = listener.local_addr()?;
        let service = Arc::downgrade(service);
        let task = tokio::spawn(async move {
            let paths = Arc::new(paths);
            let slots = Arc::new(Semaphore::new(32));
            let mut sessions = JoinSet::new();
            loop {
                tokio::select! {
                    biased;
                    _ = generation.cancelled() => break,
                    _ = sessions.join_next(), if !sessions.is_empty() => {}
                    accepted = listener.accept() => {
                        let Ok((stream, _)) = accepted else { break };
                        let _ = stream.set_nodelay(true);
                        let Ok(slot) = slots.clone().try_acquire_owned() else { continue };
                        let paths = paths.clone();
                        let service = service.clone();
                        let generation = generation.clone();
                        sessions.spawn(async move {
                            let _slot = slot;
                            #[allow(clippy::result_large_err, reason = "tungstenite upgrade callback contract")]
                            let web_socket = timeout(UPGRADE_TIMEOUT, accept_hdr_async_with_config(
                                stream,
                                move |request: &Request, response| check_upgrade(request, response, &paths),
                                Some(websocket_config()),
                            )).await;
                            if let Ok(Ok(socket)) = web_socket && let Some(service) = service.upgrade() {
                                let _ = service.serve(Wire::direct(socket), channel, None, generation).await;
                            }
                        });
                    }
                }
            }
        });
        Ok(Self { addr, task })
    }

    pub async fn close(mut self) {
        self.task.abort();
        let _ = (&mut self.task).await;
    }
}

impl Drop for Listener {
    fn drop(&mut self) {
        self.task.abort();
    }
}

pub(super) struct Discovery {
    daemon: ServiceDaemon,
    fullname: String,
}

impl Discovery {
    pub fn start(host_id: &str, addr: SocketAddr) -> mdns_sd::Result<Self> {
        let daemon = ServiceDaemon::new()?;
        let result = (|| {
            // Advertise only IPv4 addresses because the LAN listener is IPv4.
            daemon.disable_interface(mdns_sd::IfKind::IPv6)?;
            daemon.disable_interface(mdns_sd::IfKind::LoopbackV4)?;
            let instance = &host_id[..29];
            let info = ServiceInfo::new(
                LAN_SERVICE,
                instance,
                &format!("{instance}.local."),
                "",
                addr.port(),
                &[("hostId", host_id), ("path", LAN_PATH)][..],
            )?
            .enable_addr_auto();
            let fullname = info.get_fullname().to_owned();
            daemon.register(info)?;
            Ok(fullname)
        })();
        match result {
            Ok(fullname) => Ok(Self { daemon, fullname }),
            Err(error) => {
                let _ = daemon.shutdown();
                Err(error)
            }
        }
    }

    pub async fn close(self) {
        if let Ok(removed) = self.daemon.unregister(&self.fullname) {
            let _ = timeout(Duration::from_millis(250), removed.recv_async()).await;
        }
        if let Ok(stopped) = self.daemon.shutdown() {
            let _ = timeout(Duration::from_millis(250), stopped.recv_async()).await;
        }
    }
}

impl Drop for Discovery {
    fn drop(&mut self) {
        let _ = self.daemon.shutdown();
    }
}

type RelaySocket = WebSocketStream<MaybeTlsStream<TcpStream>>;

#[derive(Clone)]
pub(super) struct RelayEndpoint {
    host_id: String,
    url: String,
    key: RoutingToken,
    tls: Arc<ClientConfig>,
}

impl RelayEndpoint {
    pub fn load(home: &Path, host_id: &str) -> Result<Self> {
        // The operator provisions a host key for exactly one verified relay
        // URL. An IPC config change alone cannot forward that key elsewhere.
        let secret = private_read(&home.join("remote-access-relay.key"), 1024)
            .map_err(|_| Error::Offline)?;
        let credential = std::str::from_utf8(&secret).map_err(|_| Error::Invalid)?;
        let (url, hex) = credential.trim().split_once('\n').ok_or(Error::Invalid)?;
        let url = url.trim();
        let hex = hex.trim();
        let parsed = Url::parse(url).map_err(|_| Error::Invalid)?;
        if parsed.scheme() != "wss" || parsed.path() != "/relay" {
            return Err(Error::Invalid);
        }
        if hex.len() != 64 || !hex.is_ascii() {
            return Err(Error::Invalid);
        }
        let mut key = Zeroizing::new([0; 32]);
        for (index, byte) in key.iter_mut().enumerate() {
            *byte = u8::from_str_radix(&hex[index * 2..index * 2 + 2], 16)
                .map_err(|_| Error::Invalid)?;
        }
        let mut roots = RootCertStore::from_iter(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
        match peer_store::memory_migration_io::open_memory_source(
            &home.join("remote-access-relay-ca.der"),
        ) {
            Ok(file) => {
                use std::io::Read;
                let mut der = Vec::new();
                file.take(64 * 1024)
                    .read_to_end(&mut der)
                    .map_err(|_| Error::Offline)?;
                roots
                    .add(CertificateDer::from(der))
                    .map_err(|_| Error::Invalid)?;
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(_) => return Err(Error::Offline),
        }
        let tls = ClientConfig::builder_with_provider(Arc::new(default_provider()))
            .with_protocol_versions(&[&rustls::version::TLS13])
            .map_err(|_| Error::Offline)?
            .with_root_certificates(roots)
            .with_no_client_auth();
        Ok(Self {
            host_id: host_id.to_owned(),
            url: url.to_owned(),
            key: RoutingToken::from_bytes(*key),
            tls: Arc::new(tls),
        })
    }

    pub fn matches(&self, url: &str) -> bool {
        self.url == url
    }

    async fn admit(&self, url: &str, admission: Admission<'_>) -> Result<RelaySocket> {
        if !self.matches(url) {
            return Err(Error::Authentication);
        }
        let data = Zeroizing::new(admission.encode().map_err(|_| Error::Invalid)?);
        timeout(CONNECT_TIMEOUT, async {
            let (mut socket, _) = connect_async_tls_with_config(
                url,
                Some(websocket_config()),
                true,
                Some(Connector::Rustls(self.tls.clone())),
            )
            .await
            .map_err(|_| Error::Offline)?;
            socket
                .send(Message::Binary(data.to_vec().into()))
                .await
                .map_err(|_| Error::Offline)?;
            match socket.next().await {
                Some(Ok(Message::Binary(reply))) if reply.as_ref() == [1] => Ok(socket),
                Some(Ok(Message::Binary(reply))) if reply.as_ref() == STALE_GENERATION => {
                    Err(Error::Conflict)
                }
                _ => Err(Error::Authentication),
            }
        })
        .await
        .map_err(|_| Error::Offline)?
    }

    pub async fn authorize(
        &self,
        url: &str,
        id: &str,
        generation: u64,
        token: &RoutingToken,
    ) -> Result<()> {
        self.admit(
            url,
            Admission::Authorize {
                host_id: &self.host_id,
                device_id: id,
                host_key: &self.key,
                routing_token: token,
                generation,
            },
        )
        .await
        .map(drop)
    }

    pub async fn revoke(&self, url: &str, id: &str, generation: u64) -> Result<()> {
        self.admit(
            url,
            Admission::Revoke {
                host_id: &self.host_id,
                device_id: id,
                host_key: &self.key,
                generation,
            },
        )
        .await
        .map(drop)
    }

    pub async fn connect(
        &self,
        url: &str,
        id: &str,
        token: RoutingToken,
    ) -> Result<Wire<MaybeTlsStream<TcpStream>>> {
        let socket = self
            .admit(
                url,
                Admission::Host {
                    host_id: &self.host_id,
                    device_id: id,
                    host_key: &self.key,
                },
            )
            .await?;
        Ok(Wire {
            socket,
            route: Some(RelayRoute {
                host_id: self.host_id.clone(),
                id: id.to_owned(),
                token,
            }),
        })
    }
}

struct RelayRoute {
    host_id: String,
    id: String,
    token: RoutingToken,
}

pub(super) struct Wire<S> {
    socket: WebSocketStream<S>,
    route: Option<RelayRoute>,
}

impl Wire<TcpStream> {
    fn direct(socket: WebSocketStream<TcpStream>) -> Self {
        Self {
            socket,
            route: None,
        }
    }
}

impl<S: AsyncRead + AsyncWrite + Send + Unpin> FrameTransport for Wire<S> {
    fn send(&mut self, frame: Vec<u8>) -> TransportFuture<'_, ()> {
        Box::pin(async move {
            let frame = if let Some(route) = &self.route {
                Envelope {
                    target_host_id: route.host_id.clone(),
                    device_id: route.id.clone(),
                    routing_token: route.token.clone(),
                    ciphertext: frame,
                }
                .encode()
                .map_err(|_| Error::Invalid)?
            } else {
                frame
            };
            timeout(
                CONNECT_TIMEOUT,
                self.socket.send(Message::Binary(frame.into())),
            )
            .await
            .map_err(|_| Error::Offline)?
            .map_err(|_| Error::Offline)
        })
    }

    fn receive(&mut self) -> TransportFuture<'_, Vec<u8>> {
        Box::pin(async {
            loop {
                match self.socket.next().await {
                    Some(Ok(Message::Binary(bytes))) => {
                        if let Some(route) = &self.route {
                            let envelope = Envelope::decode(&bytes).map_err(|_| Error::Invalid)?;
                            if envelope.target_host_id != route.host_id
                                || envelope.device_id != route.id
                            {
                                return Err(Error::Authentication);
                            }
                            return Ok(envelope.ciphertext);
                        }
                        return Ok(bytes.to_vec());
                    }
                    Some(Ok(Message::Ping(_))) => {
                        self.socket.flush().await.map_err(|_| Error::Offline)?
                    }
                    Some(Ok(Message::Pong(_))) => {}
                    _ => return Err(Error::Offline),
                }
            }
        })
    }
}

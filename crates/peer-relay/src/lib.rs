#![forbid(unsafe_code)]

//! A bounded binary WebSocket relay. Run behind a TLS 1.3 terminator on the
//! same machine. The listener is restricted to loopback.
use bytes::Bytes;
use fastwebsockets::{Frame, OpCode, WebSocket, WebSocketRead, WebSocketWrite, upgrade};
use http_body_util::Empty;
use hyper::{
    Request, Response, StatusCode, body::Incoming, server::conn::http1, service::service_fn,
};
use hyper_util::rt::TokioIo;
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::Duration,
};
use subtle::ConstantTimeEq;
use tokio::{
    net::{TcpListener, TcpStream},
    sync::{Semaphore, mpsc, oneshot, watch},
    time::timeout,
};
use zeroize::ZeroizeOnDrop;

pub const MAX_CIPHERTEXT_BYTES: usize = 3200;
pub const MAX_FRAME_BYTES: usize = 4096;
const MAX_IDENTIFIER_BYTES: usize = 128;
const SOCKET_LIMIT: usize = 20_000;
const HOST_LIMIT: usize = 10_000;
const ROUTE_LIMIT_PER_HOST: usize = 128;
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(3);
const CLOSE_TIMEOUT: Duration = Duration::from_millis(100);
const IDLE_TIMEOUT: Duration = Duration::from_secs(90);
const AUTHORIZE: u8 = 1;
const REVOKE: u8 = 2;
const HOST: u8 = 3;
const DEVICE: u8 = 4;
const PROTOCOL_VERSION: u8 = 1;
const ACCEPTED: &[u8] = &[PROTOCOL_VERSION];
pub const STALE_GENERATION: &[u8] = &[2];

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("invalid relay frame")]
    Invalid,
    #[error("relay authorization rejected")]
    Denied,
    #[error("relay generation was superseded")]
    StaleGeneration,
    #[error("relay route is busy")]
    Busy,
    #[error("relay capacity reached")]
    Capacity,
    #[error("relay transport terminated")]
    Closed,
    #[error("relay host configuration unavailable")]
    Unavailable,
    #[error("relay listener failed")]
    Listener(#[from] std::io::Error),
}

type Result<T> = std::result::Result<T, Error>;

/// Routing credentials and ciphertext intentionally have no formatting implementation.
#[derive(Clone, ZeroizeOnDrop)]
pub struct RoutingToken([u8; 32]);

impl RoutingToken {
    pub fn from_bytes(bytes: [u8; 32]) -> Self {
        Self(bytes)
    }
    pub fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }

    fn matches(&self, other: &Self) -> bool {
        bool::from(self.0.ct_eq(&other.0))
    }
}

pub struct Envelope {
    pub target_host_id: String,
    pub device_id: String,
    pub routing_token: RoutingToken,
    pub ciphertext: Vec<u8>,
}

impl Envelope {
    pub fn encode(&self) -> Result<Vec<u8>> {
        if !(16..=MAX_CIPHERTEXT_BYTES).contains(&self.ciphertext.len()) {
            return Err(Error::Invalid);
        }
        let mut frame = Vec::with_capacity(
            35 + self.target_host_id.len() + self.device_id.len() + self.ciphertext.len(),
        );
        frame.push(PROTOCOL_VERSION);
        write_route(
            &mut frame,
            &self.target_host_id,
            &self.device_id,
            &self.routing_token,
        )?;
        frame.extend_from_slice(&self.ciphertext);
        Ok(frame)
    }

    pub fn decode(frame: &[u8]) -> Result<Self> {
        let (route, ciphertext) = decode_envelope(frame)?;
        Ok(Self {
            target_host_id: route.host.into(),
            device_id: route.device.into(),
            routing_token: route.token,
            ciphertext: ciphertext.to_vec(),
        })
    }
}

fn decode_envelope(frame: &[u8]) -> Result<(RouteHeader<'_>, &[u8])> {
    if frame.len() > MAX_FRAME_BYTES || frame.first() != Some(&PROTOCOL_VERSION) {
        return Err(Error::Invalid);
    }
    let mut rest = &frame[1..];
    let route = read_route(&mut rest)?;
    if !(16..=MAX_CIPHERTEXT_BYTES).contains(&rest.len()) {
        return Err(Error::Invalid);
    }
    Ok((route, rest))
}

pub enum Admission<'a> {
    Authorize {
        host_id: &'a str,
        device_id: &'a str,
        host_key: &'a RoutingToken,
        routing_token: &'a RoutingToken,
        generation: u64,
    },
    Revoke {
        host_id: &'a str,
        device_id: &'a str,
        host_key: &'a RoutingToken,
        generation: u64,
    },
    Host {
        host_id: &'a str,
        device_id: &'a str,
        host_key: &'a RoutingToken,
    },
    Device {
        host_id: &'a str,
        device_id: &'a str,
        token: &'a RoutingToken,
    },
}

impl Admission<'_> {
    pub fn encode(self) -> Result<Vec<u8>> {
        let (operation, host, device, token, generation, supplied_token) = match self {
            Self::Authorize {
                host_id,
                device_id,
                host_key,
                routing_token,
                generation,
            } => (
                AUTHORIZE,
                host_id,
                device_id,
                host_key,
                Some(generation),
                Some(routing_token),
            ),
            Self::Revoke {
                host_id,
                device_id,
                host_key,
                generation,
            } => (REVOKE, host_id, device_id, host_key, Some(generation), None),
            Self::Host {
                host_id,
                device_id,
                host_key,
            } => (HOST, host_id, device_id, host_key, None, None),
            Self::Device {
                host_id,
                device_id,
                token,
            } => (DEVICE, host_id, device_id, token, None, None),
        };
        let mut frame = vec![PROTOCOL_VERSION, operation];
        write_route(&mut frame, host, device, token)?;
        if let Some(generation) = generation {
            frame.extend_from_slice(&generation.to_be_bytes());
        }
        if let Some(token) = supplied_token {
            frame.extend_from_slice(token.as_bytes());
        }
        Ok(frame)
    }
}

struct RouteHeader<'a> {
    host: &'a str,
    device: &'a str,
    token: RoutingToken,
}

fn write_route(frame: &mut Vec<u8>, host: &str, device: &str, token: &RoutingToken) -> Result<()> {
    for id in [host, device] {
        if !valid_id(id) {
            return Err(Error::Invalid);
        }
        frame.push(id.len() as u8);
        frame.extend_from_slice(id.as_bytes());
    }
    frame.extend_from_slice(token.as_bytes());
    Ok(())
}

fn read_route<'a>(rest: &mut &'a [u8]) -> Result<RouteHeader<'a>> {
    let host = read_id(rest)?;
    let device = read_id(rest)?;
    let token = rest
        .split_off(..32)
        .ok_or(Error::Invalid)?
        .try_into()
        .map_err(|_| Error::Invalid)?;
    Ok(RouteHeader {
        host,
        device,
        token: RoutingToken(token),
    })
}

fn read_id<'a>(rest: &mut &'a [u8]) -> Result<&'a str> {
    let len = *rest
        .split_off(..1)
        .and_then(|len| len.first())
        .ok_or(Error::Invalid)? as usize;
    let id = std::str::from_utf8(rest.split_off(..len).ok_or(Error::Invalid)?)
        .map_err(|_| Error::Invalid)?;
    if !valid_id(id) {
        return Err(Error::Invalid);
    }
    Ok(id)
}

fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= MAX_IDENTIFIER_BYTES
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
}

#[derive(Clone, Copy)]
enum Side {
    Host,
    Device,
}

impl Side {
    fn index(self) -> usize {
        match self {
            Self::Host => 0,
            Self::Device => 1,
        }
    }
    fn peer(self) -> usize {
        1 - self.index()
    }
}

struct Endpoint {
    queue: mpsc::Sender<Bytes>,
    close: watch::Sender<bool>,
}

#[derive(Default)]
struct Links {
    endpoints: Mutex<[Option<Endpoint>; 2]>,
}

struct Link {
    links: Arc<Links>,
    side: Side,
    inbound: mpsc::Receiver<Bytes>,
    closed: watch::Receiver<bool>,
}

impl Drop for Link {
    fn drop(&mut self) {
        if let Ok(mut endpoints) = self.links.endpoints.lock() {
            endpoints[self.side.index()].take();
            if let Some(peer) = &endpoints[self.side.peer()] {
                peer.close.send_replace(true);
            }
        }
    }
}

struct ActiveRoute {
    token: RoutingToken,
    links: Arc<Links>,
}

impl Drop for ActiveRoute {
    fn drop(&mut self) {
        if let Ok(endpoints) = self.links.endpoints.lock() {
            for endpoint in endpoints.iter().flatten() {
                endpoint.close.send_replace(true);
            }
        }
    }
}

struct Route {
    generation: u64,
    active: ActiveRoute,
}

struct HostRoutes {
    key: RoutingToken,
    devices: HashMap<String, Route>,
    last_generation: u64,
}

#[derive(Default)]
pub struct Relay {
    hosts: Mutex<HashMap<String, HostRoutes>>,
}

impl Relay {
    /// Trusted bootstrap API. No network client can register a host.
    pub fn provision_host(&self, host_id: String, key: RoutingToken) -> Result<()> {
        if !valid_id(&host_id) {
            return Err(Error::Invalid);
        }
        let mut hosts = self.hosts.lock().map_err(|_| Error::Unavailable)?;
        if hosts.len() >= HOST_LIMIT {
            return Err(Error::Capacity);
        }
        if hosts.contains_key(&host_id) {
            return Err(Error::Busy);
        }
        hosts.insert(
            host_id,
            HostRoutes {
                key,
                devices: HashMap::new(),
                last_generation: 0,
            },
        );
        Ok(())
    }

    fn authorize(
        &self,
        header: &RouteHeader<'_>,
        generation: u64,
        token: RoutingToken,
    ) -> Result<()> {
        let mut hosts = self.hosts.lock().map_err(|_| Error::Unavailable)?;
        let host = admitted_host(&mut hosts, header)?;
        if generation == 0 {
            return Err(Error::Invalid);
        }
        if let Some(route) = host.devices.get(header.device) {
            return if route.generation == generation && route.active.token.matches(&token) {
                Ok(())
            } else {
                Err(Error::Denied)
            };
        }
        if generation <= host.last_generation {
            return Err(Error::StaleGeneration);
        }
        if host.devices.len() >= ROUTE_LIMIT_PER_HOST {
            return Err(Error::Capacity);
        }
        host.devices.insert(
            header.device.into(),
            Route {
                generation,
                active: ActiveRoute {
                    token,
                    links: Arc::new(Links::default()),
                },
            },
        );
        host.last_generation = generation;
        Ok(())
    }

    fn revoke(&self, header: &RouteHeader<'_>, generation: u64) -> Result<()> {
        let mut hosts = self.hosts.lock().map_err(|_| Error::Unavailable)?;
        let host = admitted_host(&mut hosts, header)?;
        match host.devices.get(header.device) {
            Some(route) if route.generation == generation => {
                host.devices.remove(header.device);
                Ok(())
            }
            None if generation != 0 => {
                // An authenticated tombstone also fences an authorization
                // that reaches this relay after the revocation request.
                host.last_generation = host.last_generation.max(generation);
                Ok(())
            }
            _ => Err(Error::Denied),
        }
    }

    fn connect(&self, header: &RouteHeader<'_>, side: Side) -> Result<(Link, RoutingToken)> {
        let hosts = self.hosts.lock().map_err(|_| Error::Unavailable)?;
        let host = hosts.get(header.host).ok_or(Error::Denied)?;
        let route = &host.devices.get(header.device).ok_or(Error::Denied)?.active;
        let expected = match side {
            Side::Host => &host.key,
            Side::Device => &route.token,
        };
        if !expected.matches(&header.token) {
            return Err(Error::Denied);
        }
        let mut endpoints = route
            .links
            .endpoints
            .lock()
            .map_err(|_| Error::Unavailable)?;
        // Device admission is tied to a live host socket. A stale routing
        // token alone must never leave a phone waiting on an offline route.
        if matches!(side, Side::Device)
            && endpoints[Side::Host.index()]
                .as_ref()
                .is_none_or(|endpoint| *endpoint.close.borrow())
        {
            return Err(Error::Closed);
        }
        let slot = &mut endpoints[side.index()];
        if slot.is_some() {
            return Err(Error::Busy);
        }
        // Two full relay frames per direction. A slow connection is closed on overflow.
        let (queue, inbound) = mpsc::channel(2);
        let (close, closed) = watch::channel(false);
        *slot = Some(Endpoint { queue, close });
        Ok((
            Link {
                links: route.links.clone(),
                side,
                inbound,
                closed,
            },
            route.token.clone(),
        ))
    }

    pub async fn serve(self: Arc<Self>, listener: TcpListener) -> Result<()> {
        if !listener.local_addr()?.ip().is_loopback() {
            return Err(Error::Invalid);
        }
        let slots = Arc::new(Semaphore::new(SOCKET_LIMIT));
        loop {
            let (stream, _) = listener.accept().await?;
            let Ok(slot) = slots.clone().try_acquire_owned() else {
                continue;
            };
            let relay = self.clone();
            tokio::spawn(async move {
                let _slot = slot;
                // Transport errors can contain input. Never format them in logs.
                let _ = relay.accept(stream).await;
            });
        }
    }

    async fn accept(&self, stream: TcpStream) -> Result<()> {
        stream.set_nodelay(true)?;
        let mut socket = timeout(HANDSHAKE_TIMEOUT, upgrade_socket(stream))
            .await
            .map_err(|_| Error::Closed)??;
        socket.set_max_message_size(MAX_FRAME_BYTES + 1);
        let admission = timeout(HANDSHAKE_TIMEOUT, socket.read_frame())
            .await
            .map_err(|_| Error::Closed)?
            .map_err(|_| Error::Closed)?;
        if admission.opcode != OpCode::Binary || !admission.fin {
            return Err(Error::Invalid);
        }
        let admission = admission.payload;
        let (prefix, mut rest) = admission.split_at_checked(2).ok_or(Error::Invalid)?;
        if prefix[0] != PROTOCOL_VERSION {
            return Err(Error::Invalid);
        }
        let operation = prefix[1];
        let header = read_route(&mut rest)?;
        match operation {
            AUTHORIZE | REVOKE => {
                let generation = rest
                    .split_off(..8)
                    .ok_or(Error::Invalid)?
                    .try_into()
                    .map_err(|_| Error::Invalid)?;
                let generation = u64::from_be_bytes(generation);
                let receipt = if operation == AUTHORIZE {
                    let token = rest.try_into().map_err(|_| Error::Invalid)?;
                    match self.authorize(&header, generation, RoutingToken(token)) {
                        Ok(()) => ACCEPTED,
                        Err(Error::StaleGeneration) => STALE_GENERATION,
                        Err(error) => return Err(error),
                    }
                } else if rest.is_empty() {
                    self.revoke(&header, generation)?;
                    ACCEPTED
                } else {
                    return Err(Error::Invalid);
                };
                timeout(
                    CLOSE_TIMEOUT,
                    socket.write_frame(Frame::binary(receipt.into())),
                )
                .await
                .map_err(|_| Error::Closed)?
                .map_err(|_| Error::Closed)
            }
            HOST | DEVICE if rest.is_empty() => {
                let side = if operation == HOST {
                    Side::Host
                } else {
                    Side::Device
                };
                let (link, token) = self.connect(&header, side)?;
                let host = header.host.to_owned();
                let device = header.device.to_owned();
                drop(admission);
                timeout(
                    CLOSE_TIMEOUT,
                    socket.write_frame(Frame::binary(ACCEPTED.into())),
                )
                .await
                .map_err(|_| Error::Closed)?
                .map_err(|_| Error::Closed)?;
                let (read, mut write) = socket.split(tokio::io::split);
                let _ = forward(read, &mut write, link, &host, &device, &token).await;
                let _ = timeout(CLOSE_TIMEOUT, write.write_frame(Frame::close(1000, &[]))).await;
                Ok(())
            }
            _ => Err(Error::Invalid),
        }
    }
}

fn admitted_host<'a>(
    hosts: &'a mut HashMap<String, HostRoutes>,
    header: &RouteHeader<'_>,
) -> Result<&'a mut HostRoutes> {
    hosts
        .get_mut(header.host)
        .filter(|host| host.key.matches(&header.token))
        .ok_or(Error::Denied)
}

type Socket = TokioIo<hyper::upgrade::Upgraded>;

async fn upgrade_socket(stream: TcpStream) -> Result<WebSocket<Socket>> {
    let (upgrade_sender, upgrade_receiver) = oneshot::channel();
    let sender = Mutex::new(Some(upgrade_sender));
    let service = service_fn(move |mut request: Request<Incoming>| {
        let reply = if request.method() == hyper::Method::GET
            && request.uri().path() == "/relay"
            && request.uri().query().is_none()
            && upgrade::is_upgrade_request(&request)
            && let Ok((response, upgraded)) = upgrade::upgrade(&mut request)
            && let Ok(mut sender) = sender.lock()
            && let Some(sender) = sender.take()
        {
            let _ = sender.send(upgraded);
            response
        } else {
            let mut response = Response::new(Empty::<Bytes>::new());
            *response.status_mut() = StatusCode::BAD_REQUEST;
            response.headers_mut().insert(
                hyper::header::CONNECTION,
                hyper::header::HeaderValue::from_static("close"),
            );
            response
        };
        std::future::ready(Ok::<_, std::convert::Infallible>(reply))
    });
    http1::Builder::new()
        .max_buf_size(8192)
        .max_headers(24)
        .serve_connection(TokioIo::new(stream), service)
        .with_upgrades()
        .await
        .map_err(|_| Error::Closed)?;
    upgrade_receiver
        .await
        .map_err(|_| Error::Closed)?
        .await
        .map_err(|_| Error::Closed)
}

async fn forward(
    mut read: WebSocketRead<tokio::io::ReadHalf<Socket>>,
    write: &mut WebSocketWrite<tokio::io::WriteHalf<Socket>>,
    mut link: Link,
    host: &str,
    device: &str,
    token: &RoutingToken,
) -> Result<()> {
    let (control_sender, mut control) = mpsc::channel::<Vec<u8>>(1);
    read.set_auto_close(false);
    read.set_auto_pong(false);
    let receive = async {
        loop {
            let mut no_auto_reply = |_| std::future::ready(Err::<(), _>(Error::Invalid));
            let frame = timeout(IDLE_TIMEOUT, read.read_frame(&mut no_auto_reply))
                .await
                .map_err(|_| Error::Closed)?
                .map_err(|_| Error::Closed)?;
            match frame.opcode {
                OpCode::Binary if frame.fin => {
                    let bytes = Bytes::from(Vec::from(frame.payload));
                    let (route, _) = decode_envelope(&bytes)?;
                    if route.host != host || route.device != device || !token.matches(&route.token)
                    {
                        return Err(Error::Denied);
                    }
                    let queue = {
                        let endpoints = link
                            .links
                            .endpoints
                            .lock()
                            .map_err(|_| Error::Unavailable)?;
                        endpoints[link.side.peer()]
                            .as_ref()
                            .ok_or(Error::Closed)?
                            .queue
                            .clone()
                    };
                    timeout(CLOSE_TIMEOUT, queue.send(bytes))
                        .await
                        .map_err(|_| Error::Busy)?
                        .map_err(|_| Error::Closed)?;
                }
                OpCode::Ping => control_sender
                    .try_send(Vec::from(frame.payload))
                    .map_err(|_| Error::Busy)?,
                OpCode::Pong if frame.payload.len() <= 125 => {}
                _ => return Err(Error::Closed),
            }
        }
    };
    let send = async {
        loop {
            let frame = tokio::select! {
                command = control.recv() => Frame::pong(command.ok_or(Error::Closed)?.into()),
                outgoing = link.inbound.recv() => Frame::binary(outgoing.ok_or(Error::Closed)?.to_vec().into()),
            };
            timeout(CLOSE_TIMEOUT, write.write_frame(frame))
                .await
                .map_err(|_| Error::Closed)?
                .map_err(|_| Error::Closed)?;
        }
    };
    tokio::select! {
        biased;
        _ = link.closed.changed() => Ok(()),
        result = receive => result,
        result = send => result,
    }
}

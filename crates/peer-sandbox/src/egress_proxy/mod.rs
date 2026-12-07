//! One authenticated IPv4 loopback listener per short-lived lease. The proxy
//! calls a trusted host resolver and route checker before dialing a numeric peer.

mod request;
mod tls;

use base64::{
    Engine as _,
    engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD},
};
use std::{
    collections::{BTreeMap, BTreeSet},
    future::Future,
    io,
    net::{IpAddr, Ipv4Addr, SocketAddr, SocketAddrV4},
    pin::Pin,
    sync::Arc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use subtle::ConstantTimeEq;
use tokio::{
    io::{AsyncWriteExt, copy, copy_bidirectional},
    net::{TcpListener, TcpStream},
    task::{JoinHandle, JoinSet},
    time::{Instant, timeout, timeout_at},
};
use tokio_util::sync::CancellationToken;
use zeroize::Zeroizing;

const MAX_CONNECTIONS: usize = 16;
const ACCEPT_INTERVAL: Duration = Duration::from_millis(5);
const MAX_DNS_ADDRESSES: usize = 32;
const MAX_DNS_ALIASES: usize = 8;
const STAGE_BUDGET: Duration = Duration::from_secs(2);
const CONNECTION_BUDGET: Duration = Duration::from_secs(30);

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Protocol {
    Http,
    HttpsConnect,
}

impl Protocol {
    fn port(self) -> u16 {
        match self {
            Self::Http => 80,
            Self::HttpsConnect => 443,
        }
    }
}

#[derive(Clone, Debug)]
pub struct DomainRule {
    pub id: u32,
    pub domain: String,
    pub protocol: Protocol,
    pub dns_aliases: Vec<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LeaseIdentity {
    pub run_id: u128,
    pub attempt_id: u64,
    pub lease_epoch: u64,
    pub policy_revision: u64,
}

#[derive(Debug)]
pub struct DnsResolution {
    /// Complete A and AAAA set and every followed CNAME from the same resolution.
    pub addresses: Vec<IpAddr>,
    pub aliases: Vec<String>,
}

type HostCheck<'a, T> = Pin<Box<dyn Future<Output = io::Result<T>> + Send + 'a>>;

/// The host owns the DNS transport and local routing view. It must fail closed
/// when it cannot establish the complete address/alias set or public routing.
pub trait NetworkAuthority: Send + Sync + 'static {
    fn resolve_absolute(&self, fqdn: String) -> HostCheck<'_, DnsResolution>;
    fn is_public_route(&self, addr: SocketAddr) -> HostCheck<'_, bool>;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EgressDecision {
    Allowed,
    Denied,
    Closed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EgressReason {
    Authentication,
    LeaseInactive,
    MalformedRequest,
    DestinationDenied,
    DnsDenied,
    RouteDenied,
    TlsIdentityDenied,
    PinnedDial,
    UpstreamUnavailable,
    ConnectionClosed,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EgressAuditEvent {
    pub identity: LeaseIdentity,
    pub rule_id: Option<u32>,
    pub domain: Option<String>,
    pub port: Option<u16>,
    pub decision: EgressDecision,
    pub reason: EgressReason,
    pub timestamp_ms: u128,
}

type Audit = dyn Fn(&EgressAuditEvent) -> io::Result<()> + Send + Sync;

struct Access {
    addr: SocketAddrV4,
    identity: LeaseIdentity,
    expires: Instant,
    revoked: CancellationToken,
    stop: CancellationToken,
    basic: Zeroizing<String>,
    bearer: Zeroizing<String>,
    rules: BTreeMap<(Protocol, String), (u32, BTreeSet<String>)>,
    network: Arc<dyn NetworkAuthority>,
    audit: Arc<Audit>,
}

impl Access {
    fn inactive(&self) -> bool {
        self.revoked.is_cancelled() || self.stop.is_cancelled() || Instant::now() >= self.expires
    }

    fn record(
        &self,
        destination: Option<&request::Destination>,
        decision: EgressDecision,
        reason: EgressReason,
    ) -> io::Result<()> {
        let configured = destination.and_then(|target| {
            self.rules
                .get_key_value(&(target.protocol, target.domain.clone()))
        });
        let (rule_id, domain, port) = if let Some(((protocol, domain), (rule_id, _))) = configured {
            (Some(*rule_id), Some(domain.clone()), Some(protocol.port()))
        } else {
            (None, None, None)
        };
        (self.audit)(&EgressAuditEvent {
            identity: self.identity,
            rule_id,
            domain,
            port,
            decision,
            reason,
            timestamp_ms: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_millis(),
        })
    }
}

pub struct EgressProxy {
    access: Arc<Access>,
    task: Option<JoinHandle<()>>,
    credentials: Option<ProxyCredentials>,
}

/// Short-lived client credentials. No Debug or Display implementation exposes
/// them. The caller may retrieve these once from its dedicated listener.
pub struct ProxyCredentials {
    password: Zeroizing<String>,
    access: Arc<Access>,
}

impl ProxyCredentials {
    pub fn bearer_header(&self) -> &str {
        &self.access.bearer
    }

    pub fn basic_header(&self) -> &str {
        &self.access.basic
    }

    pub fn proxy_url(&self) -> Zeroizing<String> {
        Zeroizing::new(format!(
            "http://peer:{}@{}",
            self.password.as_str(),
            self.access.addr
        ))
    }

    pub fn is_live_for(&self, identity: LeaseIdentity, addr: SocketAddrV4) -> bool {
        self.access.identity == identity && self.access.addr == addr && !self.access.inactive()
    }
}

impl EgressProxy {
    pub async fn bind(
        identity: LeaseIdentity,
        ttl: Duration,
        allowed_domains: Vec<DomainRule>,
        network: Arc<dyn NetworkAuthority>,
        audit: impl Fn(&EgressAuditEvent) -> io::Result<()> + Send + Sync + 'static,
    ) -> io::Result<Self> {
        if [
            identity.attempt_id,
            identity.lease_epoch,
            identity.policy_revision,
        ]
        .contains(&0)
            || identity.run_id == 0
            || ttl.is_zero()
            || ttl > Duration::from_secs(3600)
            || allowed_domains.len() > 128
        {
            return Err(io::Error::other("invalid egress lease"));
        }
        let mut rules = BTreeMap::new();
        let mut ids = BTreeSet::new();
        for rule in allowed_domains {
            let domain = request::canonical_domain(&rule.domain).ok_or_else(invalid_rule)?;
            if rule.id == 0 || !ids.insert(rule.id) || rule.dns_aliases.len() > MAX_DNS_ALIASES {
                return Err(invalid_rule());
            }
            let aliases = rule
                .dns_aliases
                .iter()
                .map(|value| request::canonical_domain(value).ok_or_else(invalid_rule))
                .collect::<io::Result<BTreeSet<_>>>()?;
            if rules
                .insert((rule.protocol, domain), (rule.id, aliases))
                .is_some()
            {
                return Err(invalid_rule());
            }
        }

        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
        let SocketAddr::V4(addr) = listener.local_addr()? else {
            return Err(io::Error::other("expected IPv4 listener"));
        };
        let mut secret = Zeroizing::new([0; 32]);
        getrandom::fill(secret.as_mut())
            .map_err(|_| io::Error::other("egress entropy unavailable"))?;
        let password = Zeroizing::new(URL_SAFE_NO_PAD.encode(secret.as_ref()));
        let basic_pair = Zeroizing::new(format!("peer:{}", password.as_str()));
        let basic = Zeroizing::new(format!("Basic {}", STANDARD.encode(basic_pair.as_bytes())));
        let bearer = Zeroizing::new(format!("Bearer {}", password.as_str()));
        let access = Arc::new(Access {
            addr,
            identity,
            expires: Instant::now() + ttl,
            revoked: CancellationToken::new(),
            stop: CancellationToken::new(),
            basic,
            bearer,
            rules,
            network,
            audit: Arc::new(audit),
        });
        let credentials = Some(ProxyCredentials {
            password,
            access: access.clone(),
        });
        let task = Some(tokio::spawn(serve(listener, access.clone())));
        Ok(Self {
            access,
            task,
            credentials,
        })
    }

    pub fn addr(&self) -> SocketAddrV4 {
        self.access.addr
    }

    pub fn take_credentials(&mut self) -> Option<ProxyCredentials> {
        (!self.access.inactive())
            .then(|| self.credentials.take())
            .flatten()
    }

    /// Keeps the reserved port bound while the host confirms workload exit.
    /// Existing connections lose authorization immediately.
    pub fn revoke(&self) {
        self.access.revoked.cancel();
    }

    /// Call after the workload is stopped. Joining the listener proves its
    /// owned connections and port reservation have been released.
    pub async fn shutdown(mut self) -> io::Result<()> {
        self.access.stop.cancel();
        if let Some(task) = self.task.as_mut() {
            task.await?;
        }
        self.task = None;
        Ok(())
    }
}

impl Drop for EgressProxy {
    fn drop(&mut self) {
        self.access.stop.cancel();
    }
}

fn invalid_rule() -> io::Error {
    io::Error::other("invalid egress rule")
}

async fn serve(listener: TcpListener, access: Arc<Access>) {
    let mut connections = JoinSet::new();
    let mut next_accept = Instant::now();
    loop {
        tokio::select! {
            biased;
            () = access.stop.cancelled() => break,
            Some(_) = connections.join_next(), if !connections.is_empty() => {}
            stream = async {
                tokio::time::sleep_until(next_accept).await;
                listener.accept().await
            }, if connections.len() < MAX_CONNECTIONS => {
                next_accept = Instant::now() + ACCEPT_INTERVAL;
                match stream {
                    Ok((stream, _)) => { connections.spawn(handle(stream, access.clone())); }
                    Err(_) => break,
                }
            }
        }
    }
    access.stop.cancel();
    while connections.join_next().await.is_some() {}
}

async fn handle(mut client: TcpStream, access: Arc<Access>) {
    use EgressReason::*;
    let input = tokio::select! {
        () = access.stop.cancelled() => return,
        result = timeout(STAGE_BUDGET, request::read(&mut client)) => result,
    };
    let Ok(Ok(request)) = input else {
        deny(&mut client, &access, None, MalformedRequest, 400).await;
        return;
    };
    let presented = request.authorization.as_bytes();
    if !bool::from(
        presented.ct_eq(access.bearer.as_bytes()) | presented.ct_eq(access.basic.as_bytes()),
    ) {
        deny(&mut client, &access, None, Authentication, 407).await;
        return;
    }
    if access.inactive() {
        deny(&mut client, &access, None, LeaseInactive, 403).await;
        return;
    }
    let destination = match request.destination() {
        Some(destination) => destination,
        None => {
            deny(&mut client, &access, None, DestinationDenied, 403).await;
            return;
        }
    };
    let deadline = (Instant::now() + CONNECTION_BUDGET).min(access.expires);
    let lifetime = CloseAudit {
        access: &access,
        destination: &destination,
        admitted: false,
    };
    let request = forward(&mut client, &access, request, lifetime);
    let interrupted = tokio::select! {
        biased;
        () = access.revoked.cancelled() => true,
        () = access.stop.cancelled() => true,
        result = timeout_at(deadline, request) => result.is_err(),
    };
    if interrupted {
        let _ = access.record(Some(&destination), EgressDecision::Denied, LeaseInactive);
    }
}

struct CloseAudit<'a> {
    access: &'a Access,
    destination: &'a request::Destination,
    admitted: bool,
}

impl Drop for CloseAudit<'_> {
    fn drop(&mut self) {
        if self.admitted {
            let _ = self.access.record(
                Some(self.destination),
                EgressDecision::Closed,
                EgressReason::ConnectionClosed,
            );
        }
    }
}

async fn forward(
    client: &mut TcpStream,
    access: &Access,
    request: request::Request,
    mut audit: CloseAudit<'_>,
) -> io::Result<()> {
    use EgressReason::*;
    let destination = audit.destination;
    let Some((_, allowed_aliases)) = access
        .rules
        .get(&(destination.protocol, destination.domain.clone()))
    else {
        deny(client, access, Some(destination), DestinationDenied, 403).await;
        return Ok(());
    };

    // A CONNECT acknowledgement opens only the local handshake. No DNS or
    // upstream connection happens before the client proves its plaintext SNI.
    let initial_payload = if destination.protocol == Protocol::HttpsConnect {
        client
            .write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n")
            .await?;
        let hello = timeout(
            STAGE_BUDGET,
            tls::read_client_hello(client, &destination.domain),
        )
        .await;
        match hello {
            Ok(Ok(payload)) => payload,
            _ => {
                access.record(Some(destination), EgressDecision::Denied, TlsIdentityDenied)?;
                return Ok(());
            }
        }
    } else {
        request.http_message(destination)
    };

    let addr = match timeout(STAGE_BUDGET, pin(access, destination, allowed_aliases)).await {
        Ok(Ok(addr)) => addr,
        result => {
            let reason = match result {
                Ok(Err(reason)) => reason,
                _ => DnsDenied,
            };
            if destination.protocol == Protocol::Http {
                deny(client, access, Some(destination), reason, 403).await;
            } else {
                access.record(Some(destination), EgressDecision::Denied, reason)?;
            }
            return Ok(());
        }
    };
    if access.inactive() {
        access.record(Some(destination), EgressDecision::Denied, LeaseInactive)?;
        return Ok(());
    }
    access.record(Some(destination), EgressDecision::Allowed, PinnedDial)?;
    audit.admitted = true;
    if access.inactive() {
        return Ok(());
    }

    let mut upstream = match timeout(STAGE_BUDGET, TcpStream::connect(addr)).await {
        Ok(Ok(stream)) if stream.peer_addr()? == addr => stream,
        _ => {
            if destination.protocol == Protocol::Http {
                deny(client, access, Some(destination), UpstreamUnavailable, 502).await;
            } else {
                access.record(
                    Some(destination),
                    EgressDecision::Denied,
                    UpstreamUnavailable,
                )?;
            }
            return Ok(());
        }
    };
    upstream.write_all(&initial_payload).await?;
    if destination.protocol == Protocol::Http {
        copy(&mut upstream, client).await?;
    } else {
        copy_bidirectional(client, &mut upstream).await?;
    }
    Ok(())
}

async fn deny(
    client: &mut TcpStream,
    access: &Access,
    destination: Option<&request::Destination>,
    reason: EgressReason,
    status: u16,
) {
    let _ = access.record(destination, EgressDecision::Denied, reason);
    let reply: &[u8] = match status {
        400 => b"HTTP/1.1 400 Bad Request\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
        407 => b"HTTP/1.1 407 Proxy Authentication Required\r\nProxy-Authenticate: Basic realm=\"peer-egress\"\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
        502 => b"HTTP/1.1 502 Bad Gateway\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
        _ => b"HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
    };
    let _ = timeout(STAGE_BUDGET, client.write_all(reply)).await;
}

async fn pin(
    access: &Access,
    destination: &request::Destination,
    allowed_aliases: &BTreeSet<String>,
) -> Result<SocketAddr, EgressReason> {
    let result = access
        .network
        .resolve_absolute(format!("{}.", destination.domain))
        .await
        .map_err(|_| EgressReason::DnsDenied)?;
    let mut aliases = BTreeSet::new();
    aliases.insert(destination.domain.clone());
    if result.addresses.is_empty()
        || result.addresses.len() > MAX_DNS_ADDRESSES
        || result.aliases.len() > MAX_DNS_ALIASES
        || result.aliases.iter().any(|alias| {
            request::canonical_domain(alias)
                .is_none_or(|alias| !allowed_aliases.contains(&alias) || !aliases.insert(alias))
        })
        || result.addresses.iter().any(|ip| !public_unicast(*ip))
    {
        return Err(EgressReason::DnsDenied);
    }
    let mut pinned = None;
    for ip in result.addresses {
        let addr = SocketAddr::new(ip, destination.protocol.port());
        if !access.network.is_public_route(addr).await.unwrap_or(false) {
            return Err(EgressReason::RouteDenied);
        }
        pinned.get_or_insert(addr);
    }
    pinned.ok_or(EgressReason::DnsDenied)
}

/// Reject IANA special-purpose and multicast ranges conservatively, including
/// translation, benchmarking, documentation, on-link and provider exceptions.
fn public_unicast(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => !matches!(
            ip.octets(),
            [0 | 10 | 127 | 224..=255, ..]
                | [100, 64..=127, ..]
                | [169, 254, ..]
                | [172, 16..=31, ..]
                | [192, 0, 0 | 2, _]
                | [192, 31, 196, _]
                | [192, 52, 193, _]
                | [192, 88, 99, _]
                | [192, 168, ..]
                | [192, 175, 48, _]
                | [198, 18 | 19, ..]
                | [198, 51, 100, _]
                | [203, 0, 113, _]
                | [168, 63, 129, 16]
        ),
        IpAddr::V6(ip) => {
            let [a, b, c, ..] = ip.segments();
            a & 0xe000 == 0x2000
                && !matches!(
                    (a, b, c),
                    (0x2001, 0..=0x01ff | 0x0db8, _)
                        | (0x2002 | 0x3fff, _, _)
                        | (0x2620, 0x004f, 0x8000)
                )
        }
    }
}

//! One authenticated loopback listener per managed profile. The host owns the live grant.
use crate::{BrowserError, CancellationToken, TargetKind, managed::Owner};
use async_trait::async_trait;
use base64::{
    Engine as _,
    engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD},
};
use bytes::Bytes;
use http_body_util::{BodyExt, Full, Limited};
use hyper::{
    HeaderMap, Method, Request, Response, StatusCode, body::Incoming, header, header::HeaderValue,
};
use hyper_util::rt::TokioIo;
use peer_protocol::browser::BrowserOriginScope;
use peer_store::vault_rules::browser::{address_allowed, destination};
use serde_json::{Value, json};
use std::{
    convert::Infallible,
    net::{IpAddr, Ipv4Addr, SocketAddr},
    sync::{Arc, Mutex, RwLock},
    time::Duration,
};
use subtle::ConstantTimeEq;
use tokio::{
    net::{TcpListener, TcpStream},
    sync::oneshot,
    task::{JoinHandle, JoinSet},
    time::{Instant, timeout},
};
use zeroize::Zeroizing;

pub struct EgressGrant {
    pub scope: BrowserOriginScope,
    /// Exact private addresses approved by the host for this preview origin.
    pub preview_addresses: std::collections::BTreeSet<IpAddr>,
    pub expires: Instant,
    pub revoked: CancellationToken,
}
#[async_trait]
pub trait OriginAdmission: Send + Sync {
    /// Evaluate the original host Grant and the latest Vault/owner facts for this request.
    async fn check(
        &self,
        owner: &Owner,
        scope: &BrowserOriginScope,
        method: &str,
    ) -> Result<EgressGrant, BrowserError>;
}

#[derive(Clone)]
struct PolicyBinding {
    policy: Arc<dyn OriginAdmission>,
    replaced: CancellationToken,
}
struct Live {
    grant: EgressGrant,
    replaced: CancellationToken,
}
impl std::ops::Deref for Live {
    type Target = EgressGrant;
    fn deref(&self) -> &EgressGrant {
        &self.grant
    }
}
#[derive(Default)]
struct AdmissionState {
    current: Option<PolicyBinding>,
    suspended: bool,
}
struct Access {
    owner: Owner,
    profile: String,
    admission: RwLock<AdmissionState>,
    // Protect the instance's control sockets even from a local-preview permit.
    control_ports: RwLock<Vec<u16>>,
}
impl Access {
    async fn check(&self, scope: &BrowserOriginScope, method: &str) -> Result<Live, BrowserError> {
        let policy = self
            .admission
            .read()
            .expect("origin admission")
            .current
            .clone()
            .ok_or(BrowserError::OriginDenied)?;
        let grant = policy.policy.check(&self.owner, scope, method).await?;
        if policy.replaced.is_cancelled()
            || grant.scope != *scope
            || grant.revoked.is_cancelled()
            || Instant::now() >= grant.expires
        {
            return Err(BrowserError::OriginDenied);
        }
        Ok(Live {
            grant,
            replaced: policy.replaced,
        })
    }
}
struct Secret {
    password: Zeroizing<String>,
    authorization: Zeroizing<String>,
    realm: String,
    origin: String,
}
impl Secret {
    fn new(addr: SocketAddr) -> Result<Self, BrowserError> {
        let mut random = Zeroizing::new([0u8; 32]);
        getrandom::fill(random.as_mut()).map_err(|_| BrowserError::BrowserUnavailable)?;
        let password = Zeroizing::new(URL_SAFE_NO_PAD.encode(random.as_slice()));
        let pair = Zeroizing::new(format!("peer:{}", password.as_str()));
        let authorization = Zeroizing::new(format!("Basic {}", STANDARD.encode(pair.as_bytes())));
        let mut realm = [0u8; 12];
        getrandom::fill(&mut realm).map_err(|_| BrowserError::BrowserUnavailable)?;
        Ok(Self {
            password,
            authorization,
            realm: URL_SAFE_NO_PAD.encode(realm),
            origin: format!("http://{addr}"),
        })
    }
    fn auth(&self, challenge: &Value) -> Value {
        if challenge["source"] == "Proxy"
            && challenge["scheme"]
                .as_str()
                .is_some_and(|s| s.eq_ignore_ascii_case("basic"))
            && challenge["origin"] == self.origin
            && challenge["realm"] == self.realm
        {
            json!({"response":"ProvideCredentials","username":"peer","password":self.password.as_str()})
        } else {
            json!({"response":"CancelAuth"})
        }
    }
}
pub(crate) struct Proxy {
    kind: TargetKind,
    selected_origin: Option<String>,
    access: Arc<Access>,
    secret: Option<Arc<Secret>>,
    pub(crate) address: Option<SocketAddr>,
    stop: CancellationToken,
    server: tokio::sync::Mutex<Option<JoinHandle<()>>>,
}
impl Proxy {
    pub(crate) async fn bind(owner: Owner, profile: String) -> Result<Self, BrowserError> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
            .await
            .map_err(|_| BrowserError::BrowserUnavailable)?;
        let address = listener
            .local_addr()
            .map_err(|_| BrowserError::BrowserUnavailable)?;
        let stop = CancellationToken::new();
        let secret = Arc::new(Secret::new(address)?);
        let access = Arc::new(Access {
            owner,
            profile,
            admission: Default::default(),
            control_ports: RwLock::new(vec![address.port()]),
        });
        let handler = access.clone();
        let credentials = secret.clone();
        let stopped = stop.clone();
        let server = tokio::spawn(async move {
            let mut connections = JoinSet::new();
            loop {
                tokio::select! {biased;
                    _=stopped.cancelled()=>break,
                    Some(_)=connections.join_next(),if !connections.is_empty()=>{},
                    accepted=listener.accept(),if connections.len()<64=>{
                        let Ok((client,_))=accepted else{break};
                        let access=handler.clone();
                        let secret=credentials.clone();
                        connections.spawn(async move{let _=timeout(Duration::from_secs(120),serve(client,access,secret)).await;});
                    }
                }
            }
            drop(listener);
            connections.shutdown().await;
        });
        Ok(Self {
            kind: TargetKind::ManagedIsolated,
            selected_origin: None,
            access,
            secret: Some(secret),
            address: Some(address),
            stop,
            server: tokio::sync::Mutex::new(Some(server)),
        })
    }
    pub(crate) fn embedded(owner: Owner, profile: String) -> Self {
        Self {
            kind: TargetKind::EmbeddedWorkbench,
            selected_origin: None,
            access: Arc::new(Access {
                owner,
                profile,
                admission: Default::default(),
                control_ports: Default::default(),
            }),
            secret: None,
            address: None,
            stop: CancellationToken::new(),
            server: Default::default(),
        }
    }
    pub(crate) fn kind(&self) -> TargetKind {
        self.kind
    }
    pub(crate) fn external(owner: Owner, profile: String, origin: String) -> Self {
        let mut policy = Self::embedded(owner, profile);
        policy.kind = TargetKind::ExplicitAttach;
        policy.selected_origin = Some(origin);
        policy
    }
    pub(crate) fn owner(&self) -> &Owner {
        &self.access.owner
    }
    pub(crate) fn profile(&self) -> &str {
        &self.access.profile
    }
    pub(crate) fn protect(&self, port: u16) {
        self.access
            .control_ports
            .write()
            .expect("control ports")
            .push(port);
    }
    pub(crate) fn bind_admission(
        &self,
        owner: &Owner,
        policy: Arc<dyn OriginAdmission>,
    ) -> Result<(), BrowserError> {
        if *owner != self.access.owner || self.stop.is_cancelled() {
            return Err(BrowserError::OriginDenied);
        }
        let mut active = self.access.admission.write().expect("origin admission");
        if active.suspended {
            return Err(BrowserError::EventContinuityLost);
        }
        if let Some(old) = active.current.replace(PolicyBinding {
            policy,
            replaced: CancellationToken::new(),
        }) {
            old.replaced.cancel();
        }
        Ok(())
    }
    pub(crate) fn suspend(&self) {
        let mut admission = self.access.admission.write().expect("origin admission");
        admission.suspended = true;
        if let Some(old) = admission.current.take() {
            old.replaced.cancel();
        }
    }
    pub(crate) fn resume_without_grant(&self) {
        self.access
            .admission
            .write()
            .expect("origin admission")
            .suspended = false;
    }
    pub(crate) async fn check_request(&self, url: &str, method: &str) -> Result<(), BrowserError> {
        if let Some(selected) = &self.selected_origin
            && url::Url::parse(url)
                .ok()
                .is_none_or(|u| u.origin().ascii_serialization() != *selected)
        {
            return Err(BrowserError::OriginDenied);
        }
        let scope = destination(url, self.kind(), &self.access.profile)
            .map_err(|_| BrowserError::OriginDenied)?;
        self.access.check(&scope, method).await.map(|_| ())
    }
    pub(crate) fn credentials(&self, challenge: &Value) -> Value {
        self.secret
            .as_ref()
            .map_or_else(|| json!({"response":"CancelAuth"}), |s| s.auth(challenge))
    }
    pub(crate) async fn close(&self) {
        self.stop.cancel();
        if let Some(server) = self.server.lock().await.take() {
            let _ = server.await;
        }
    }
}
impl Drop for Proxy {
    fn drop(&mut self) {
        self.stop.cancel();
    }
}

type Reply = Response<Full<Bytes>>;
fn response(status: StatusCode) -> Reply {
    let mut reply = Response::new(Full::new(Bytes::new()));
    *reply.status_mut() = status;
    reply
}

/// Resolve once and retain only the fully checked numeric address list. Mixed public/private answers fail closed.
fn pin(
    resolved: impl IntoIterator<Item = SocketAddr>,
    grant: &EgressGrant,
    control_ports: &[u16],
) -> Result<Vec<SocketAddr>, BrowserError> {
    let mut selected = Vec::new();
    for addr in resolved {
        let ip = match addr.ip() {
            IpAddr::V6(v6) => v6.to_ipv4_mapped().map(IpAddr::V4).unwrap_or(addr.ip()),
            ip => ip,
        };
        if addr.port() != grant.scope.port
            || !address_allowed(ip, grant.preview_addresses.contains(&ip))
            || !grant.preview_addresses.is_empty() && !grant.preview_addresses.contains(&ip)
            || ip.is_loopback() && control_ports.contains(&addr.port())
        {
            return Err(BrowserError::OriginDenied);
        }
        selected.push(addr);
    }
    if selected.is_empty() {
        Err(BrowserError::OriginDenied)
    } else {
        Ok(selected)
    }
}

struct Tunnel {
    upgrade: hyper::upgrade::OnUpgrade,
    server: TcpStream,
    grant: EgressGrant,
    replaced: CancellationToken,
}
async fn serve(client: TcpStream, access: Arc<Access>, secret: Arc<Secret>) {
    let (tx, rx) = oneshot::channel::<Tunnel>();
    let tx = Mutex::new(Some(tx));
    let service = hyper::service::service_fn(|request| async {
        Ok::<_, Infallible>(
            handle(request, &access, &secret, &tx)
                .await
                .unwrap_or_else(|_| response(StatusCode::FORBIDDEN)),
        )
    });
    let connection = hyper::server::conn::http1::Builder::new()
        .max_buf_size(32768)
        .max_headers(96)
        .keep_alive(false)
        .serve_connection(TokioIo::new(client), service)
        .with_upgrades();
    if connection.await.is_err() {
        return;
    }
    drop(tx);
    if let Ok(mut tunnel) = rx.await
        && let Ok(upgraded) = tunnel.upgrade.await
    {
        let mut client = TokioIo::new(upgraded);
        tokio::select! { biased;
            _=tunnel.replaced.cancelled()=>{},
            _=tunnel.grant.revoked.cancelled()=>{},
            _=tokio::time::sleep_until(tunnel.grant.expires)=>{},
            _=tokio::io::copy_bidirectional(&mut client,&mut tunnel.server)=>{},
        }
    }
}

async fn handle(
    mut request: Request<Incoming>,
    access: &Access,
    secret: &Secret,
    tunnel: &Mutex<Option<oneshot::Sender<Tunnel>>>,
) -> Result<Reply, BrowserError> {
    let denied = BrowserError::OriginDenied;
    let valid = request
        .headers()
        .get(header::PROXY_AUTHORIZATION)
        .is_some_and(|v| bool::from(v.as_bytes().ct_eq(secret.authorization.as_bytes())));
    if !valid {
        let mut reply = response(StatusCode::PROXY_AUTHENTICATION_REQUIRED);
        reply.headers_mut().insert(
            header::PROXY_AUTHENTICATE,
            HeaderValue::from_str(&format!("Basic realm=\"{}\"", secret.realm))
                .map_err(|_| denied)?,
        );
        return Ok(reply);
    }
    let connect = request.method() == Method::CONNECT;
    let url = if connect {
        let authority = request
            .uri()
            .authority()
            .filter(|a| a.port_u16().is_some())
            .ok_or(denied)?;
        if request.uri().scheme().is_some() || request.uri().path_and_query().is_some() {
            return Err(denied);
        }
        url::Url::parse(&format!("https://{authority}/"))
    } else {
        if request.uri().scheme_str() != Some("http")
            || request.headers().contains_key(header::UPGRADE)
        {
            return Err(denied);
        }
        url::Url::parse(&request.uri().to_string())
    }
    .map_err(|_| denied)?;
    let scope = destination(url.as_str(), TargetKind::ManagedIsolated, &access.profile)
        .map_err(|_| denied)?;
    let method = request.method().as_str();
    let first = access.check(&scope, method).await?;
    let host = scope.host.trim_start_matches('[').trim_end_matches(']');
    let resolved = timeout(
        Duration::from_secs(3),
        tokio::net::lookup_host((host, scope.port)),
    )
    .await
    .map_err(|_| denied)?
    .map_err(|_| denied)?;
    let endpoints = pin(
        resolved,
        &first,
        &access.control_ports.read().expect("control ports"),
    )?;
    let grant = access.check(&scope, method).await?;
    if grant.preview_addresses != first.preview_addresses
        || first.replaced.is_cancelled()
        || first.revoked.is_cancelled()
        || Instant::now() >= first.expires
    {
        return Err(denied);
    }
    let forward = async {
        // No hostname is passed to the connector after admission.
        let upstream = timeout(
            Duration::from_secs(5),
            TcpStream::connect(endpoints.as_slice()),
        )
        .await
        .map_err(|_| denied)?
        .map_err(|_| denied)?;
        if connect {
            let upgrade = hyper::upgrade::on(&mut request);
            let tx = tunnel.lock().expect("tunnel").take().ok_or(denied)?;
            tx.send(Tunnel {
                upgrade,
                server: upstream,
                replaced: grant.replaced.clone(),
                grant: EgressGrant {
                    scope: grant.scope.clone(),
                    preview_addresses: grant.preview_addresses.clone(),
                    expires: grant.expires,
                    revoked: grant.revoked.clone(),
                },
            })
            .map_err(|_| denied)?;
            return Ok(response(StatusCode::OK));
        }
        http_request(request, upstream, &url).await
    };
    tokio::select! {biased;
        _=grant.replaced.cancelled()=>Err(denied),
        _=grant.revoked.cancelled()=>Err(denied),
        _=tokio::time::sleep_until(grant.expires)=>Err(denied),
        result=forward=>result,
    }
}

fn sanitize_headers(headers: &mut HeaderMap) {
    let nominated: Vec<_> = headers
        .get_all(header::CONNECTION)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(','))
        .filter_map(|v| hyper::header::HeaderName::from_bytes(v.trim().as_bytes()).ok())
        .collect();
    for key in nominated {
        headers.remove(key);
    }
    for key in [
        "proxy-authorization",
        "proxy-authenticate",
        "proxy-connection",
        "connection",
        "keep-alive",
        "te",
        "trailer",
        "transfer-encoding",
        "upgrade",
    ] {
        headers.remove(key);
    }
}

async fn http_request(
    request: Request<Incoming>,
    stream: TcpStream,
    url: &url::Url,
) -> Result<Reply, BrowserError> {
    let failed = BrowserError::Protocol;
    let (parts, body) = request.into_parts();
    let body = Limited::new(body, 16 * 1024 * 1024)
        .collect()
        .await
        .map_err(|_| failed)?
        .to_bytes();
    let mut request = Request::from_parts(parts, Full::new(body));
    *request.uri_mut() = url[url::Position::BeforePath..url::Position::AfterQuery]
        .parse()
        .map_err(|_| failed)?;
    sanitize_headers(request.headers_mut());
    request.headers_mut().insert(
        header::HOST,
        HeaderValue::from_str(&url[url::Position::BeforeHost..url::Position::AfterPort])
            .map_err(|_| failed)?,
    );
    request
        .headers_mut()
        .insert(header::CONNECTION, HeaderValue::from_static("close"));
    let (mut tx, connection) = hyper::client::conn::http1::handshake(TokioIo::new(stream))
        .await
        .map_err(|_| failed)?;
    let exchange = async {
        let received = tx.send_request(request).await.map_err(|_| failed)?;
        let (mut parts, body) = received.into_parts();
        sanitize_headers(&mut parts.headers);
        let bytes = Limited::new(body, 16 * 1024 * 1024)
            .collect()
            .await
            .map_err(|_| failed)?
            .to_bytes();
        Ok(Response::from_parts(parts, Full::new(bytes)))
    };
    tokio::pin!(exchange);
    tokio::select! {biased; result=&mut exchange=>result, result=connection=>{result.map_err(|_|failed)?;exchange.await}}
}
#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    struct Policy {
        port: u16,
        preview: bool,
        revoked: CancellationToken,
    }
    #[async_trait]
    impl OriginAdmission for Policy {
        async fn check(
            &self,
            owner: &Owner,
            scope: &BrowserOriginScope,
            method: &str,
        ) -> Result<EgressGrant, BrowserError> {
            if owner.bot != "fixture"
                || scope.port != self.port
                || scope.host != "127.0.0.1"
                || !matches!(method, "GET" | "CONNECT")
            {
                return Err(BrowserError::OriginDenied);
            }
            Ok(EgressGrant {
                scope: scope.clone(),
                preview_addresses: self
                    .preview
                    .then_some(IpAddr::V4(Ipv4Addr::LOCALHOST))
                    .into_iter()
                    .collect(),
                revoked: self.revoked.clone(),
                expires: Instant::now() + Duration::from_secs(4),
            })
        }
    }
    fn owner() -> Owner {
        Owner {
            bot: "fixture".into(),
            conversation: "isolated".into(),
            target_key: "page".into(),
        }
    }
    async fn get(proxy: &Proxy, port: u16, credential: Option<&str>) -> Vec<u8> {
        let mut socket = TcpStream::connect(proxy.address.unwrap()).await.unwrap();
        let auth = credential
            .map(|v| format!("Proxy-Authorization: {v}\r\n"))
            .unwrap_or_default();
        socket.write_all(format!("GET http://127.0.0.1:{port}/target HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n{auth}Connection: close\r\n\r\n").as_bytes()).await.unwrap();
        let mut data = vec![];
        socket.read_to_end(&mut data).await.unwrap();
        data
    }
    #[tokio::test]
    async fn authenticated_proxy_checks_grant_and_physical_address_before_connect() {
        let fixture = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let port = fixture.local_addr().unwrap().port();
        let proxy = Proxy::bind(owner(), "fixture-profile".into())
            .await
            .unwrap();
        let revoked = CancellationToken::new();
        let bind = |preview| {
            proxy
                .bind_admission(
                    &owner(),
                    Arc::new(Policy {
                        port,
                        preview,
                        revoked: revoked.clone(),
                    }),
                )
                .unwrap()
        };
        let auth = Some(proxy.secret.as_ref().unwrap().authorization.as_str());
        assert!(get(&proxy, port, None).await.starts_with(b"HTTP/1.1 407"));
        assert!(
            get(&proxy, port, Some("Basic unrelated"))
                .await
                .starts_with(b"HTTP/1.1 407")
        );
        assert!(get(&proxy, port, auth).await.starts_with(b"HTTP/1.1 403"));
        bind(false);
        assert!(get(&proxy, port, auth).await.starts_with(b"HTTP/1.1 403"));
        assert!(
            timeout(Duration::from_millis(25), fixture.accept())
                .await
                .is_err()
        );
        bind(true);
        let (reply, ()) = tokio::join!(get(&proxy, port, auth), async {
            let (mut upstream, _) = fixture.accept().await.unwrap();
            let mut buffer = [0; 2048];
            let n = upstream.read(&mut buffer).await.unwrap();
            let request = String::from_utf8_lossy(&buffer[..n]).to_ascii_lowercase();
            assert!(request.starts_with("get /target http/1.1"));
            assert!(!request.contains("proxy-authorization"));
            upstream
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok")
                .await
                .unwrap();
        });
        assert!(reply.starts_with(b"HTTP/1.1 200") && reply.ends_with(b"ok"));
        revoked.cancel();
        assert!(get(&proxy, port, auth).await.starts_with(b"HTTP/1.1 403"));
        proxy.close().await;
        assert!(TcpStream::connect(proxy.address.unwrap()).await.is_err());
    }
    #[test]
    fn resolution_is_checked_as_a_set_and_returns_a_numeric_dial_target() {
        let scope = destination(
            "https://example.org",
            TargetKind::ManagedIsolated,
            "profile",
        )
        .unwrap();
        let grant = EgressGrant {
            scope,
            preview_addresses: Default::default(),
            expires: Instant::now() + Duration::from_secs(2),
            revoked: CancellationToken::new(),
        };
        let public = "8.8.8.8:443".parse().unwrap();
        assert_eq!(pin([public], &grant, &[]), Ok(vec![public]));
        for ip in [
            "127.0.0.1:443",
            "[::ffff:127.0.0.1]:443",
            "[fc00::1]:443",
            "169.254.169.254:443",
            "10.0.0.1:443",
        ] {
            assert_eq!(
                pin([public, ip.parse().unwrap()], &grant, &[]),
                Err(BrowserError::OriginDenied)
            );
        }
    }
    #[test]
    fn preview_grant_rejects_changed_private_address() {
        let grant = EgressGrant {
            scope: destination(
                "http://preview.test:8080",
                TargetKind::ManagedIsolated,
                "profile",
            )
            .unwrap(),
            preview_addresses: ["192.168.1.9".parse().unwrap()].into(),
            expires: Instant::now() + Duration::from_secs(2),
            revoked: CancellationToken::new(),
        };
        let approved = "192.168.1.9:8080".parse().unwrap();
        let other = "192.168.1.10:8080".parse().unwrap();
        assert_eq!(pin([approved], &grant, &[]), Ok(vec![approved]));
        assert_eq!(
            pin([approved, other], &grant, &[]),
            Err(BrowserError::OriginDenied)
        );
    }
    #[tokio::test]
    async fn credentials_only_answer_this_instances_proxy_challenge() {
        let p = Proxy::bind(owner(), "profile".into()).await.unwrap();
        let mut challenge = json!({"source":"Server","scheme":"basic","origin":p.secret.as_ref().unwrap().origin,"realm":p.secret.as_ref().unwrap().realm});
        assert_eq!(p.credentials(&challenge), json!({"response":"CancelAuth"}));
        challenge["source"] = json!("Proxy");
        let result = p.credentials(&challenge);
        assert_eq!(result["response"], "ProvideCredentials");
        assert!(result["password"].as_str().unwrap().len() > 40);
        let other = Proxy::bind(owner(), "other".into()).await.unwrap();
        assert_eq!(
            other.credentials(&challenge),
            json!({"response":"CancelAuth"})
        );
        other.close().await;
        p.close().await;
    }
}

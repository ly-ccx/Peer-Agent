//! ADR 154 D3 model gateway for a Core-admitted external launch.
pub(crate) mod loopback;
mod response;
mod usage;

pub use usage::{GatewayUsageEvent, UsageObservations, UsageSource};

use crate::{CancellationToken, credentials::HelperClient};
use http::{HeaderMap, HeaderValue, Method, StatusCode, header};
use loopback::{Bearer, Bucket, HttpRequest, HttpResponse, Loopback, bearer, json, read_body};
use reqwest::{Client, Url};
use serde::Serialize;
use serde_json::{Value, json};
use std::{
    collections::{BTreeSet, HashMap},
    io,
    net::SocketAddr,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::time::{Instant, sleep_until};
use zeroize::Zeroizing;

pub const REQUEST_ID_HEADER: &str = "x-peer-request-id";

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct GrantIdentity {
    pub lease_id: String,
    pub run_id: String,
    pub attempt_id: String,
    pub instance_id: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GatewayProtocol {
    OpenAiCompatible,
    AnthropicCompatible,
}

pub struct GatewayLeaseSpec {
    pub identity: GrantIdentity,
    pub allowed_models: BTreeSet<String>,
    pub protocol: GatewayProtocol,
    /// Core-configured API root, including any version or provider path prefix.
    pub upstream_api_root: Url,
    pub provider_id: String,
    pub ttl: Duration,
    pub burst: u32,
    pub requests_per_minute: u32,
}

pub struct SessionLaunchGrant {
    state: Arc<Lease>,
    address: SocketAddr,
}

impl SessionLaunchGrant {
    pub fn identity(&self) -> &GrantIdentity {
        &self.state.spec.identity
    }

    pub fn is_live_for(&self, identity: &GrantIdentity, protocol: GatewayProtocol) -> bool {
        self.identity() == identity && self.state.spec.protocol == protocol && self.state.active()
    }

    pub fn build_child_env(&self) -> Vec<(String, String)> {
        let base = format!("http://{}", self.address);
        let token = self.state.token.expose();
        match self.state.spec.protocol {
            GatewayProtocol::OpenAiCompatible => vec![
                ("OPENAI_BASE_URL".into(), format!("{base}/v1")),
                ("OPENAI_API_KEY".into(), token.into()),
            ],
            GatewayProtocol::AnthropicCompatible => vec![
                ("ANTHROPIC_BASE_URL".into(), base),
                ("ANTHROPIC_AUTH_TOKEN".into(), token.into()),
                ("ANTHROPIC_API_KEY".into(), token.into()),
            ],
        }
    }

    /// Apply before adding the managed launcher's allowlisted non-secret
    /// environment. Clearing everything also removes provider-specific aliases.
    pub fn apply_child_env(&self, command: &mut std::process::Command) {
        command.env_clear().envs(self.build_child_env());
    }
}

impl Drop for SessionLaunchGrant {
    fn drop(&mut self) {
        self.state.revoked.cancel();
    }
}

#[derive(Debug, Clone, Copy)]
pub struct VaultUnavailable;

#[async_trait::async_trait]
pub trait UpstreamKeyVault: Send + Sync {
    async fn upstream_key(
        &self,
        provider_id: &str,
        cancel: &CancellationToken,
    ) -> Result<Option<Zeroizing<String>>, VaultUnavailable>;
}

#[async_trait::async_trait]
impl UpstreamKeyVault for HelperClient {
    async fn upstream_key(
        &self,
        provider_id: &str,
        cancel: &CancellationToken,
    ) -> Result<Option<Zeroizing<String>>, VaultUnavailable> {
        self.get(&format!("model/{provider_id}/api-key"), cancel)
            .await
            .map(|secret| secret.map(|key| Zeroizing::new(key.expose().to_owned())))
            .map_err(|_| VaultUnavailable)
    }
}

/// Fixed categories only. Diagnostics never carry request headers, URLs,
/// bodies, provider error text or credentials.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum GatewayAuditKind {
    Unauthorized,
    UnsupportedRoute,
    ModelDenied,
    RevokedOrExpired,
    RateLimited,
    InvalidRequest,
    VaultUnavailable,
    UpstreamFailure,
    UpstreamSecretBlocked,
}

#[derive(Debug, Serialize)]
pub struct GatewayAuditEvent<'a> {
    pub kind: GatewayAuditKind,
    pub identity: Option<&'a GrantIdentity>,
}

pub trait GatewayObserver: Send + Sync {
    fn audit(&self, event: GatewayAuditEvent<'_>);
    fn usage(&self, event: GatewayUsageEvent);

    fn usage_with_provider_cost(
        &self,
        event: GatewayUsageEvent,
        _: Option<peer_protocol::model_pricing::Quote>,
    ) {
        self.usage(event);
    }
}

pub struct LoopbackGatewayBridge {
    server: Loopback,
    state: Arc<State>,
}

struct State {
    leases: Mutex<HashMap<String, Arc<Lease>>>,
    client: Client,
    vault: Arc<dyn UpstreamKeyVault>,
    observer: Arc<dyn GatewayObserver>,
}

struct Lease {
    spec: GatewayLeaseSpec,
    token: Bearer,
    expires: Instant,
    revoked: CancellationToken,
    rate: Mutex<Bucket>,
}

impl Lease {
    fn active(&self) -> bool {
        !self.revoked.is_cancelled() && Instant::now() < self.expires
    }

    async fn inactive(&self) {
        tokio::select! {
            _ = self.revoked.cancelled() => {}
            _ = sleep_until(self.expires) => {}
        }
    }
}

impl LoopbackGatewayBridge {
    pub async fn bind(
        vault: Arc<dyn UpstreamKeyVault>,
        observer: Arc<dyn GatewayObserver>,
    ) -> io::Result<Self> {
        Self::bind_scoped(vault, observer, &CancellationToken::new()).await
    }

    pub(crate) async fn bind_scoped(
        vault: Arc<dyn UpstreamKeyVault>,
        observer: Arc<dyn GatewayObserver>,
        cancel: &CancellationToken,
    ) -> io::Result<Self> {
        let client = Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(10))
            .read_timeout(Duration::from_secs(45))
            .timeout(Duration::from_secs(300))
            .build()
            .map_err(|_| io::Error::other("gateway client unavailable"))?;
        let state = Arc::new(State {
            leases: Mutex::default(),
            client,
            vault,
            observer,
        });
        let server = Loopback::bind_scoped(cancel, {
            let state = state.clone();
            move |request| state.clone().dispatch(request)
        })
        .await?;
        Ok(Self { server, state })
    }

    pub fn local_addr(&self) -> SocketAddr {
        self.server.address
    }

    /// Core calls this after admitting the specific instance and gateway use.
    pub fn issue_grant(&self, spec: GatewayLeaseSpec) -> io::Result<SessionLaunchGrant> {
        let invalid = || io::Error::new(io::ErrorKind::InvalidInput, "invalid gateway grant");
        let root = &spec.upstream_api_root;
        let approved_transport = root.scheme() == "https"
            || (root.scheme() == "http"
                && root.host_str() == Some("127.0.0.1")
                && root.port_or_known_default() != Some(self.local_addr().port()));
        if !approved_transport
            || root.host_str().is_none()
            || root.query().is_some()
            || root.fragment().is_some()
            || !root.username().is_empty()
            || root.password().is_some()
            || spec.ttl.is_zero()
            || spec.burst == 0
            || spec.requests_per_minute == 0
            || spec.allowed_models.is_empty()
            || spec
                .allowed_models
                .iter()
                .any(|m| m.is_empty() || m.len() > 512)
            || ![
                &spec.identity.lease_id,
                &spec.identity.run_id,
                &spec.identity.attempt_id,
                &spec.identity.instance_id,
                &spec.provider_id,
            ]
            .into_iter()
            .all(|id| usage::valid_request_id(id))
        {
            return Err(invalid());
        }
        let now = Instant::now();
        let lease = Arc::new(Lease {
            rate: Mutex::new(Bucket::new(spec.burst)),
            expires: now.checked_add(spec.ttl).ok_or_else(invalid)?,
            spec,
            token: Bearer::generate()?,
            revoked: self.server.closed.child_token(),
        });
        let mut leases = self.state.leases.lock().expect("gateway leases");
        leases.retain(|_, lease| lease.active());
        let std::collections::hash_map::Entry::Vacant(slot) =
            leases.entry(lease.spec.identity.lease_id.clone())
        else {
            return Err(invalid());
        };
        slot.insert(lease.clone());
        Ok(SessionLaunchGrant {
            state: lease,
            address: self.local_addr(),
        })
    }

    pub fn revoke_lease(&self, lease_id: &str) -> bool {
        if let Some(lease) = self
            .state
            .leases
            .lock()
            .expect("gateway leases")
            .remove(lease_id)
        {
            lease.revoked.cancel();
            true
        } else {
            false
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Route {
    Chat,
    Responses,
    Messages,
}

enum Endpoint {
    Inference(Route),
    Models,
}

impl Endpoint {
    fn parse(
        protocol: GatewayProtocol,
        method: &Method,
        path: &str,
    ) -> Option<(Self, &'static str)> {
        use GatewayProtocol::*;
        Some(match (protocol, method, path) {
            (OpenAiCompatible, &Method::POST, "/v1/chat/completions") => {
                (Self::Inference(Route::Chat), "chat/completions")
            }
            (OpenAiCompatible, &Method::POST, "/v1/responses") => {
                (Self::Inference(Route::Responses), "responses")
            }
            (OpenAiCompatible, &Method::GET, "/v1/models") => (Self::Models, "models"),
            (AnthropicCompatible, &Method::POST, "/v1/messages") => {
                (Self::Inference(Route::Messages), "messages")
            }
            _ => return None,
        })
    }
}

fn authenticated(headers: &HeaderMap, lease: &Lease) -> bool {
    let auth = bearer(headers);
    let mut keys = headers.get_all("x-api-key").iter();
    let api_key = keys.next().map(HeaderValue::as_bytes);
    if keys.next().is_some() || (headers.contains_key(header::AUTHORIZATION) && auth.is_none()) {
        return false;
    }
    let matches = |token: &[u8]| lease.token.matches(token);
    match lease.spec.protocol {
        GatewayProtocol::OpenAiCompatible => api_key.is_none() && auth.is_some_and(matches),
        GatewayProtocol::AnthropicCompatible => {
            (auth.is_some() || api_key.is_some())
                && auth.is_none_or(matches)
                && api_key.is_none_or(matches)
        }
    }
}

fn reject(
    state: &State,
    lease: Option<&Lease>,
    status: StatusCode,
    kind: GatewayAuditKind,
) -> HttpResponse {
    state.observer.audit(GatewayAuditEvent {
        kind,
        identity: lease.map(|lease| &lease.spec.identity),
    });
    json(
        status,
        json!({"error":{"type":kind,"message":"Model gateway request failed"}}),
    )
}

impl State {
    async fn dispatch(self: Arc<Self>, request: HttpRequest) -> HttpResponse {
        use GatewayAuditKind::*;
        let lease = self
            .leases
            .lock()
            .expect("gateway leases")
            .values()
            .find(|lease| authenticated(request.headers(), lease))
            .cloned();
        let Some(lease) = lease else {
            return reject(&self, None, StatusCode::UNAUTHORIZED, Unauthorized);
        };
        let inactive = || reject(&self, Some(&lease), StatusCode::FORBIDDEN, RevokedOrExpired);
        if !lease.active() {
            return inactive();
        }
        tokio::select! {
            biased;
            _ = lease.inactive() => inactive(),
            response = self.forward(&lease, request) => response,
        }
    }

    async fn forward(&self, lease: &Arc<Lease>, request: HttpRequest) -> HttpResponse {
        use GatewayAuditKind::*;
        let denial = |status, kind| reject(self, Some(lease), status, kind);
        let Some((endpoint, suffix)) =
            Endpoint::parse(lease.spec.protocol, request.method(), request.uri().path())
        else {
            return denial(StatusCode::NOT_FOUND, UnsupportedRoute);
        };
        if !lease
            .rate
            .lock()
            .expect("gateway rate")
            .take(lease.spec.burst, lease.spec.requests_per_minute)
        {
            return denial(StatusCode::TOO_MANY_REQUESTS, RateLimited);
        }
        let (parts, incoming) = request.into_parts();
        let mut model = None;
        let mut payload = None;
        if let Endpoint::Inference(route) = endpoint {
            let bytes = match read_body(incoming, 16 * 1024 * 1024).await {
                Ok(bytes) => bytes,
                Err(status) => return denial(status, InvalidRequest),
            };
            // Parse and reserialize once. An upstream parser cannot choose an
            // alternate duplicate model field or interpret a content encoding.
            let Ok(mut body) = serde_json::from_slice::<Value>(&bytes) else {
                return denial(StatusCode::BAD_REQUEST, InvalidRequest);
            };
            let Some(requested) = body["model"].as_str() else {
                return denial(StatusCode::BAD_REQUEST, InvalidRequest);
            };
            if !lease.spec.allowed_models.contains(requested) {
                return denial(StatusCode::FORBIDDEN, ModelDenied);
            }
            model = Some(requested.to_owned());
            if route == Route::Chat && body["stream"] == true {
                if body["stream_options"].is_null() {
                    body["stream_options"] = json!({});
                }
                let Some(options) = body["stream_options"].as_object_mut() else {
                    return denial(StatusCode::BAD_REQUEST, InvalidRequest);
                };
                options.insert("include_usage".into(), true.into());
            }
            payload = Some(body);
        }
        let mut upstream = lease.spec.upstream_api_root.clone();
        let path = format!("{}/{}", upstream.path().trim_end_matches('/'), suffix);
        upstream.set_path(&path);
        let mut outgoing = self.client.request(parts.method, upstream);
        if let Some(body) = payload {
            outgoing = outgoing.json(&body);
        }
        let Ok(Some(key)) = self
            .vault
            .upstream_key(&lease.spec.provider_id, &lease.revoked)
            .await
        else {
            return denial(StatusCode::BAD_GATEWAY, VaultUnavailable);
        };
        if key.is_empty() {
            return denial(StatusCode::BAD_GATEWAY, VaultUnavailable);
        }
        let anth = lease.spec.protocol == GatewayProtocol::AnthropicCompatible;
        let auth = if anth {
            HeaderValue::from_str(&key)
        } else {
            let value = Zeroizing::new(format!("Bearer {}", key.as_str()));
            HeaderValue::from_str(&value)
        };
        let Ok(mut auth) = auth else {
            return denial(StatusCode::BAD_GATEWAY, VaultUnavailable);
        };
        auth.set_sensitive(true);
        outgoing = if anth {
            let mut outgoing = outgoing.header("x-api-key", auth).header(
                "anthropic-version",
                parts
                    .headers
                    .get("anthropic-version")
                    .cloned()
                    .unwrap_or_else(|| HeaderValue::from_static("2023-06-01")),
            );
            if let Some(beta) = parts.headers.get("anthropic-beta") {
                outgoing = outgoing.header("anthropic-beta", beta.clone());
            }
            if parts.uri.query() == Some("beta=true") {
                outgoing = outgoing.query(&[("beta", "true")]);
            }
            outgoing
        } else {
            outgoing.header(header::AUTHORIZATION, auth)
        };
        let Ok(upstream) = outgoing.send().await else {
            return denial(StatusCode::BAD_GATEWAY, UpstreamFailure);
        };
        if !upstream.status().is_success() {
            let status = upstream.status();
            let error = if status.is_client_error() || status.is_server_error() {
                status
            } else {
                StatusCode::BAD_GATEWAY
            };
            return denial(error, UpstreamFailure);
        }
        response::relay(
            self.observer.clone(),
            lease.clone(),
            endpoint,
            model,
            upstream,
            key,
        )
        .await
    }
}

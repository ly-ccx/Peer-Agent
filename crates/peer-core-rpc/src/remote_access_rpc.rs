//! Daemon-owned administration and consent for the mobile Noise transport.
//! Remote sockets never enter the privileged local JSON-RPC dispatcher.

mod business;
mod projection;
mod relay;
mod session;
mod store;
mod transport;

#[cfg(test)]
mod business_tests;

use crate::RpcError;
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use peer_client_core::{
    Error, HostEndpoint, HostPairingRegistry, LAN_SERVICE, PAIRING_TTL_MS, Result,
};
use peer_runtime::CancellationToken;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    io,
    net::{Ipv4Addr, SocketAddr},
    path::Path,
    sync::{Arc, Mutex, OnceLock, Weak},
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use store::{GrantStore, RouteRecord, Store};
use tokio::{
    sync::{Mutex as AsyncMutex, Notify, oneshot},
    task::JoinHandle,
    time::Instant,
};
use transport::{Discovery, LAN_PATH, Listener, RelayEndpoint};
use url::Url;
use uuid::Uuid;

const MAINTENANCE_INTERVAL: Duration = Duration::from_secs(1);
const DEFAULT_DIRECT_BIND: SocketAddr =
    SocketAddr::new(std::net::IpAddr::V4(Ipv4Addr::LOCALHOST), 7444);

#[derive(Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
enum Channel {
    Lan,
    Direct,
    Relay,
}

#[derive(Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", default)]
struct RemoteConfig {
    enabled: bool,
    lan_discovery_enabled: bool,
    relay_url: Option<String>,
    direct_endpoints: Vec<String>,
    direct_bind_address: Option<SocketAddr>,
}

impl RemoteConfig {
    fn validate(&self) -> Result<()> {
        if self.direct_endpoints.len() > 4
            || self
                .direct_bind_address
                .is_some_and(|addr| !addr.ip().is_loopback())
        {
            return Err(Error::Invalid);
        }
        for uri in &self.direct_endpoints {
            if !(HostEndpoint::DirectTls { uri: uri.clone() }).validate() {
                return Err(Error::Invalid);
            }
        }
        if let Some(uri) = &self.relay_url
            && (!(HostEndpoint::Relay { uri: uri.clone() }).validate()
                || Url::parse(uri).map_err(|_| Error::Invalid)?.path() != "/relay")
        {
            return Err(Error::Invalid);
        }
        Ok(())
    }
}

fn optional_field<'de, D, T>(deserializer: D) -> std::result::Result<Option<Option<T>>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de>,
{
    Option::deserialize(deserializer).map(Some)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ConfigPatch {
    expected_revision: u64,
    enabled: Option<bool>,
    lan_discovery_enabled: Option<bool>,
    #[serde(default, deserialize_with = "optional_field")]
    relay_url: Option<Option<String>>,
    direct_endpoints: Option<Vec<String>>,
    #[serde(default, deserialize_with = "optional_field")]
    direct_bind_address: Option<Option<SocketAddr>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ConfirmPairing {
    pairing_id: Option<Uuid>,
    approve: Option<bool>,
    confirmation_id: Uuid,
    fingerprint: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct RevokeDevice {
    device_id: String,
}

#[derive(Default)]
struct Sessions {
    pending: HashMap<Uuid, Pending>,
    active: HashMap<Uuid, Active>,
}

impl Sessions {
    fn confirmations(&self) -> Vec<Value> {
        self.pending
            .iter()
            .filter(|(_, pending)| pending.confirm.is_some())
            .map(|(id, pending)| {
                json!({
                    "confirmationId": id, "pairingId": pending.pairing_id,
                    "fingerprint": pending.fingerprint, "channel": pending.channel,
                })
            })
            .collect()
    }
}

struct Pending {
    pairing_id: Uuid,
    fingerprint: String,
    channel: Channel,
    confirm: Option<oneshot::Sender<()>>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Active {
    device_id: String,
    channel: Channel,
    connected_at_ms: u64,
    #[serde(skip)]
    sending_final_revocation: bool,
}

struct SessionGuard<'a> {
    sessions: &'a Mutex<Sessions>,
    id: Uuid,
}

impl Drop for SessionGuard<'_> {
    fn drop(&mut self) {
        if let Ok(mut sessions) = self.sessions.lock() {
            sessions.pending.remove(&self.id);
            sessions.active.remove(&self.id);
        }
    }
}

#[derive(Default)]
struct Listeners {
    lan: Option<Listener>,
    discovery: Option<Discovery>,
    direct: Option<Listener>,
}

impl Listeners {
    async fn close(self) {
        if let Some(listener) = self.lan {
            listener.close().await;
        }
        if let Some(listener) = self.direct {
            listener.close().await;
        }
        if let Some(discovery) = self.discovery {
            discovery.close().await;
        }
    }
}

struct RunningRoute {
    retry: std::time::Duration,
    generation: u64,
    task: JoinHandle<()>,
}

impl Drop for RunningRoute {
    fn drop(&mut self) {
        self.task.abort();
    }
}

#[derive(Default)]
struct Network {
    listeners: Listeners,
    routes: HashMap<String, RunningRoute>,
}

/// Only the local daemon owns this service. The admin lock serializes sensitive
/// operations and route control. The admission lock fences grant creation
/// against a transport generation change without holding a lock across I/O.
pub(crate) struct RemoteAccess {
    store: Arc<Store>,
    core: OnceLock<Weak<crate::server::CoreEngine>>,
    projection: AsyncMutex<projection::Journal>,
    registry: HostPairingRegistry,
    host_id: String,
    public_key: String,
    display_name: String,
    relay: Option<RelayEndpoint>,
    network: AsyncMutex<Network>,
    admission: Mutex<CancellationToken>,
    shutdown: CancellationToken,
    sessions: Mutex<Sessions>,
    wake: Notify,
    started_at: Instant,
    unix_ms_at_start: u64,
}

impl RemoteAccess {
    pub(crate) fn idle_for_exit(&self) -> bool {
        self.store.read().is_ok_and(|s| !s.config.enabled)
            && self
                .sessions
                .lock()
                .is_ok_and(|s| s.active.is_empty() && s.pending.is_empty())
    }
    pub(crate) fn open(home: &Path, shutdown: CancellationToken) -> io::Result<Arc<Self>> {
        let (store, host_id, identity) = Store::open(home)?;
        store
            .read()
            .and_then(|state| state.config.validate())
            .map_err(|_| io::Error::other("remote access configuration is invalid"))?;
        let public_key = URL_SAFE_NO_PAD.encode(identity.ed25519_public_key());
        let registry = HostPairingRegistry::with_store(
            host_id.clone(),
            identity,
            Box::new(GrantStore(store.clone())),
        )
        .map_err(|_| io::Error::other("remote access identity unavailable"))?;
        let display_name = ["COMPUTERNAME", "HOSTNAME"]
            .into_iter()
            .filter_map(|key| std::env::var(key).ok())
            .find(|name| {
                !name.trim().is_empty() && name.len() <= 128 && !name.chars().any(char::is_control)
            })
            .unwrap_or_else(|| "Peer daemon".to_owned());
        let relay = RelayEndpoint::load(home, &host_id).ok();
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(io::Error::other)?;
        Ok(Arc::new(Self {
            store,
            core: OnceLock::new(),
            projection: AsyncMutex::new(projection::Journal::open(home)),
            registry,
            host_id,
            public_key,
            display_name,
            relay,
            network: AsyncMutex::new(Network::default()),
            admission: Mutex::new(shutdown.child_token()),
            shutdown,
            sessions: Mutex::new(Sessions::default()),
            wake: Notify::new(),
            started_at: Instant::now(),
            unix_ms_at_start: u64::try_from(now.as_millis()).unwrap_or(u64::MAX),
        }))
    }

    pub(crate) fn bind_core(&self, core: Weak<crate::server::CoreEngine>) {
        let _ = self.core.set(core);
    }

    fn now(&self) -> u64 {
        self.unix_ms_at_start.saturating_add(
            u64::try_from(self.started_at.elapsed().as_millis()).unwrap_or(u64::MAX),
        )
    }

    pub(crate) async fn start(self: &Arc<Self>) -> JoinHandle<()> {
        let shutdown = self.shutdown.clone();
        if let Ok(config) = self.config()
            && config.validate().is_ok()
        {
            let mut network = self.network.lock().await;
            self.listen(&config, &mut network.listeners).await;
        }
        self.wake.notify_one();
        let access = self.clone();
        tokio::spawn(async move {
            loop {
                let delay = if access.has_relay_work() || access.has_push_subscriptions() {
                    tokio::time::sleep(MAINTENANCE_INTERVAL)
                } else {
                    tokio::time::sleep(Duration::from_secs(3600))
                };
                tokio::select! {
                    biased;
                    _ = shutdown.cancelled() => break,
                    _ = access.wake.notified() => {}
                    _ = delay => {}
                }
                tokio::select! {
                    biased;
                    _ = shutdown.cancelled() => break,
                    _ = async {
                        let mut network = access.network.lock().await;
                        let _ = access.maintain_relay(&mut network).await;
                    } => {}
                }
                if access.has_push_subscriptions() {
                    tokio::select! {
                        biased;
                        _ = shutdown.cancelled() => break,
                        _ = access.refresh_projection(false) => {}
                    }
                }
            }
            if let Ok(token) = access.admission.lock() {
                token.cancel();
            }
            let mut network = access.network.lock().await;
            std::mem::take(&mut network.listeners).close().await;
            network.routes.clear();
        })
    }

    fn config(&self) -> Result<RemoteConfig> {
        Ok(self.store.read()?.config.clone())
    }

    fn has_relay_work(&self) -> bool {
        self.relay.is_some()
            && self.store.read().is_ok_and(|state| {
                !state.routes.is_empty()
                    || (state.config.enabled
                        && state.config.relay_url.is_some()
                        && !state.devices.is_empty())
            })
    }

    fn session_generation(&self) -> Result<CancellationToken> {
        Ok(self.admission.lock().map_err(|_| Error::Offline)?.clone())
    }

    async fn listen(self: &Arc<Self>, config: &RemoteConfig, listeners: &mut Listeners) {
        if !config.enabled || self.shutdown.is_cancelled() {
            return;
        }
        if listeners.lan.is_none()
            && config.lan_discovery_enabled
            && let Ok(listener) = Listener::start(
                self,
                (Ipv4Addr::UNSPECIFIED, 0).into(),
                Channel::Lan,
                vec![LAN_PATH.into()],
            )
            .await
        {
            if let Ok(discovery) = Discovery::start(&self.host_id, listener.addr) {
                listeners.discovery = Some(discovery);
                listeners.lan = Some(listener);
            } else {
                listener.close().await;
            }
        }
        if listeners.direct.is_none() && !config.direct_endpoints.is_empty() {
            let paths = config
                .direct_endpoints
                .iter()
                .filter_map(|uri| Url::parse(uri).ok())
                .map(|url| url.path().to_owned())
                .collect();
            listeners.direct = Listener::start(
                self,
                config.direct_bind_address.unwrap_or(DEFAULT_DIRECT_BIND),
                Channel::Direct,
                paths,
            )
            .await
            .ok();
        }
    }

    fn candidate_endpoints(&self, config: &RemoteConfig, network: &Network) -> Vec<HostEndpoint> {
        let mut endpoints = Vec::new();
        if config.enabled {
            if network.listeners.lan.is_some() {
                endpoints.push(HostEndpoint::LanMdns {
                    service: LAN_SERVICE.into(),
                });
            }
            if network.listeners.direct.is_some() {
                endpoints.extend(
                    config
                        .direct_endpoints
                        .iter()
                        .cloned()
                        .map(|uri| HostEndpoint::DirectTls { uri }),
                );
            }
            if let Some(uri) = &config.relay_url
                && self.relay.as_ref().is_some_and(|relay| relay.matches(uri))
            {
                endpoints.push(HostEndpoint::Relay { uri: uri.clone() });
            }
        }
        endpoints
    }

    fn status(&self, network: &Network) -> Result<Value> {
        let state = self.store.read()?;
        let sessions = self.sessions.lock().map_err(|_| Error::Offline)?;
        let pending = sessions.confirmations();
        Ok(json!({
            "ok": true, "enabled": state.config.enabled, "revision": state.revision,
            "lanDiscoveryEnabled": state.config.lan_discovery_enabled,
            "lanAdvertising": network.listeners.discovery.is_some(),
            "relayUrl": state.config.relay_url,
            "relayRoutesReady": network.routes.values().filter(|route| !route.task.is_finished()).count(),
            "relayCleanupPending": state.routes.iter().filter(|route| route.retired).count(),
            "directEndpoints": state.config.direct_endpoints,
            "directBindAddress": state.config.direct_bind_address,
            "lanListener": network.listeners.lan.as_ref().map(|listener| listener.addr),
            "directListener": network.listeners.direct.as_ref().map(|listener| listener.addr),
            "candidateEndpoints": self.candidate_endpoints(&state.config, network),
            "hostId": self.host_id, "hostDisplayName": self.display_name,
            "hostEd25519PubKey": self.public_key, "deviceCount": state.devices.len(),
            "activeConnections": sessions.active.values().collect::<Vec<_>>(),
            "pendingConfirmations": pending,
        }))
    }

    async fn set_config(
        self: &Arc<Self>,
        network: &mut Network,
        patch: ConfigPatch,
    ) -> Result<Value> {
        let mut config = self.config()?;
        if let Some(enabled) = patch.enabled {
            config.enabled = enabled;
        }
        if let Some(enabled) = patch.lan_discovery_enabled {
            config.lan_discovery_enabled = enabled;
        }
        if let Some(url) = patch.relay_url {
            config.relay_url = url;
        }
        if let Some(endpoints) = patch.direct_endpoints {
            config.direct_endpoints = endpoints;
        }
        if let Some(addr) = patch.direct_bind_address {
            config.direct_bind_address = addr;
        }
        config.validate()?;
        let changed = {
            let mut admission = self.admission.lock().map_err(|_| Error::Offline)?;
            let state = self.store.read()?;
            if state.revision != patch.expected_revision {
                return Err(Error::Conflict);
            }
            let changed = state.config != config;
            drop(state);
            if changed {
                self.store.update(|state| {
                    state.revision = state.revision.checked_add(1).ok_or(Error::Conflict)?;
                    for route in &mut state.routes {
                        if !config.enabled
                            || route.expires_at_ms.is_some()
                            || Some(&route.url) != config.relay_url.as_ref()
                        {
                            route.retired = true;
                        }
                    }
                    state.config = config.clone();
                    Ok(())
                })?;
                admission.cancel();
                *admission = self.shutdown.child_token();
                self.registry.discard_offers();
            }
            changed
        };
        if changed {
            std::mem::take(&mut network.listeners).close().await;
            network.routes.clear();
            self.retire_routes(|_| true).await?;
        }
        self.listen(&config, &mut network.listeners).await;
        self.wake.notify_one();
        self.status(network)
    }

    async fn create_pairing(self: &Arc<Self>, network: &mut Network) -> Result<Value> {
        let config = self.config()?;
        if !config.enabled {
            return Err(Error::Revoked);
        }
        let mut endpoints = self.candidate_endpoints(&config, network);
        if endpoints.is_empty() {
            return Err(Error::Offline);
        }
        let now = self.now();
        // Use the signed candidate set only if each offered relay bootstrap
        // was installed. Local channels remain usable if the relay is down.
        loop {
            let offer =
                self.registry
                    .issue_offer(self.display_name.clone(), endpoints.clone(), now)?;
            if let Some(uri) = &config.relay_url
                && endpoints
                    .iter()
                    .any(|point| matches!(point, HostEndpoint::Relay { .. }))
            {
                let access = offer.relay_access()?;
                let route =
                    self.save_route(&access, uri, Some((offer.pairing_id, offer.expires_at_ms)))?;
                if self.start_route(network, &route, access).await.is_err() {
                    self.registry.discard_offer(offer.pairing_id);
                    self.mark_retired(&route)?;
                    self.wake.notify_one();
                    endpoints.retain(|point| !matches!(point, HostEndpoint::Relay { .. }));
                    if endpoints.is_empty() {
                        return Err(Error::Offline);
                    }
                    continue;
                }
            }
            let uri = offer.to_uri()?;
            return Ok(json!({
                "ok": true, "pairingId": offer.pairing_id, "expiresAtMs": offer.expires_at_ms,
                "ttlMs": PAIRING_TTL_MS, "candidateEndpoints": offer.candidate_endpoints,
                "uri": uri.as_str(), "qr": uri.as_str(),
            }));
        }
    }

    fn confirm(&self, input: ConfirmPairing) -> Result<Value> {
        let _admission = self.admission.lock().map_err(|_| Error::Offline)?;
        if !self.config()?.enabled {
            return Err(Error::Revoked);
        }
        let mut sessions = self.sessions.lock().map_err(|_| Error::Offline)?;
        let pending = sessions
            .pending
            .get_mut(&input.confirmation_id)
            .ok_or(Error::PairingUnavailable)?;
        if input.pairing_id.is_some_and(|id| id != pending.pairing_id)
            || input.fingerprint != pending.fingerprint
        {
            return Err(Error::Authentication);
        }
        if input.approve == Some(false) {
            pending.confirm.take().ok_or(Error::PairingUnavailable)?;
            return Ok(json!({"ok":true,"confirmationId":input.confirmation_id,"approved":false}));
        }
        pending
            .confirm
            .take()
            .ok_or(Error::PairingUnavailable)?
            .send(())
            .map_err(|_| Error::PairingUnavailable)?;
        Ok(json!({ "ok": true, "confirmationId": input.confirmation_id }))
    }

    fn devices(&self) -> Result<Value> {
        let state = self.store.read()?;
        let sessions = self.sessions.lock().map_err(|_| Error::Offline)?;
        let devices: Vec<_> = state.devices.iter().map(|device| {
            let id = device.grant.device_id();
            json!({
                "deviceId": id, "deviceName": device.grant.device_name(), "pairedAtMs": device.paired_at_ms,
                "lastActiveAtMs": device.last_active_at_ms, "channel": device.channel,
                "activeConnections": sessions.active.values().filter(|connection| connection.device_id == id).count(),
            })
        }).collect();
        Ok(
            json!({ "ok": true, "revision": state.revision, "hostId": self.host_id, "devices": devices }),
        )
    }

    fn revoke_local(&self, input: &RevokeDevice) -> Result<bool> {
        if input.device_id.is_empty()
            || input.device_id.len() > 128
            || !input
                .device_id
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b"._-".contains(&byte))
        {
            return Err(Error::Invalid);
        }
        self.registry.revoke_device(&input.device_id)
    }

    fn revoke_receipt(&self, input: &RevokeDevice, changed: bool) -> Result<Value> {
        let pending = self
            .store
            .read()?
            .routes
            .iter()
            .any(|route| route.retired && route_belongs_to(route, &input.device_id));
        Ok(json!({
            "ok":true, "deviceId":input.device_id, "revoked":changed, "relayCleanupPending":pending,
        }))
    }

    async fn revoke(&self, input: RevokeDevice) -> Result<Value> {
        // Publish the durable device fence before contacting the relay.
        let changed = self.revoke_local(&input)?;
        self.wake.notify_one();
        self.retire_routes(|route| route_belongs_to(route, &input.device_id))
            .await?;
        self.revoke_receipt(&input, changed)
    }

    pub(crate) async fn request(
        self: &Arc<Self>,
        method: &str,
        params: Value,
    ) -> std::result::Result<Value, RpcError> {
        if self.shutdown.is_cancelled() {
            return Err(RpcError::shutting_down());
        }
        if method == "pendingConfirmations" {
            let sessions = self
                .sessions
                .lock()
                .map_err(|_| rpc_error(Error::Offline))?;
            return Ok(json!({"pendingConfirmations":sessions.confirmations()}));
        }
        if method == "confirmPairing" {
            return self.confirm(decode(params)?).map_err(rpc_error);
        }
        if method == "revokeDevice" {
            return self.revoke(decode(params)?).await.map_err(rpc_error);
        }
        let mut network = self.network.lock().await;
        match method {
            "status" => self.status(&network),
            "setConfig" => self.set_config(&mut network, decode(params)?).await,
            "createPairing" => {
                if !self.config().map_err(rpc_error)?.enabled {
                    return Err(failure(
                        "REMOTE_ACCESS_DISABLED",
                        "Enable remote access before creating a pairing.",
                    ));
                }
                self.create_pairing(&mut network).await
            }
            "listDevices" => self.devices(),
            _ => return Err(RpcError::method_not_found("remote access method")),
        }
        .map_err(rpc_error)
    }
}

fn route_belongs_to(route: &RouteRecord, device_id: &str) -> bool {
    route.id == device_id || route.paired_device_id.as_deref() == Some(device_id)
}

fn decode<T: DeserializeOwned>(params: Value) -> std::result::Result<T, RpcError> {
    serde_json::from_value(params)
        .map_err(|_| RpcError::invalid_params("Invalid remote access parameters"))
}

fn rpc_error(error: Error) -> RpcError {
    match error {
        Error::Invalid => RpcError::invalid_params("Invalid remote access parameters"),
        Error::Conflict => failure(
            "REMOTE_ACCESS_CONFLICT",
            "Remote access state changed or reached its capacity.",
        ),
        Error::Authentication | Error::PairingUnavailable | Error::Expired => failure(
            "REMOTE_PAIRING_REJECTED",
            "Pairing confirmation was rejected or expired.",
        ),
        Error::Revoked => failure(
            "REMOTE_ACCESS_DENIED",
            "Remote access is disabled or the device is revoked.",
        ),
        _ => failure(
            "REMOTE_ACCESS_UNAVAILABLE",
            "Remote access could not complete the request.",
        ),
    }
}

fn failure(code: &str, message: &str) -> RpcError {
    RpcError::host_call_failed(message, Some(json!({ "code": code, "message": message })))
}
